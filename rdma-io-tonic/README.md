# rdma-io-tonic

Part of [rdma-io](../README.md) — safe Rust bindings for RDMA programming.

[tonic](https://github.com/hyperium/tonic) gRPC transport over RDMA.

Use `RdmaIncoming` for servers and `RdmaConnector` for clients. Both take
factories returning concrete `rdma_io::v3` streams. They support unary,
server/client/bidirectional streaming and optional mTLS via OpenSSL.

## Usage

Run a driver on each endpoint. Use the local RDMA address on the server and
the destination address on the client. Keep the driver running while tonic
uses the connection. For graceful teardown, supervise the
[connection driver](#supervised-shutdown) for every stream
and join its result before calling `handle.shutdown()` and awaiting `progress.await??`.

```rust
use rdma_io::v3::{RdmaDriver, TokioReactor, resolve_context};
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};

let addr = "10.0.0.1:50051".parse()?;
let ctx = resolve_context(&TokioReactor, addr).await?;
let (handle, driver) = RdmaDriver::builder().reactor(TokioReactor).build(ctx)?;
let progress = tokio::spawn(driver.run());
let config = SendRecvConfig::default();
let tasks = std::sync::Arc::new(std::sync::Mutex::new(tokio::task::JoinSet::new()));
```

### Server

```rust
use std::sync::Arc;
use rdma_io_tonic::RdmaIncoming;
use tonic::transport::Server;

let listener = Arc::new(handle.listen(addr).await?);
let server_tasks = tasks.clone();
let incoming = RdmaIncoming::new(move || {
    let listener = listener.clone();
    let tasks = server_tasks.clone();
    async move {
        let (stream, connection) = SendRecvStream::accept(&listener, config).await?;
        tasks.lock().unwrap().spawn(connection);
        Ok(stream)
    }
});
Server::builder()
    .add_service(my_service)
    .serve_with_incoming(incoming)
    .await?;
```

The factory accepts one connection at a time. `RdmaIncoming::new` reports a
failed peer as `io::ErrorKind::ConnectionAborted` and calls the factory again
on the next poll. This also lets `tonic-tls` continue accepting. A closed
listener or stopped driver ends the stream after reporting the error.
Use `RdmaIncoming::fail_fast` to end after any error, as the benchmarks do.
Tonic can return success at EOF, so inspect incoming errors separately
when they must fail the server.

### Client

```rust
use rdma_io_tonic::RdmaConnector;
use tonic::transport::Endpoint;

let driver = handle.clone();
let client_tasks = tasks.clone();
let connector = RdmaConnector::new(move |addr| {
    let driver = driver.clone();
    let tasks = client_tasks.clone();
    async move {
        let (stream, connection) = SendRecvStream::connect(&driver, addr, config).await?;
        tasks.lock().unwrap().spawn(connection);
        Ok(stream)
    }
});
let channel = Endpoint::from_static("http://10.0.0.1:50051")
    .connect_with_connector(connector)
    .await?;
let client = MyServiceClient::new(channel);
```

### Supervised shutdown

Start a connection driver in each factory, including reconnects. Normal
adapter drop releases the reader and requests graceful shutdown. Collect
results as connections finish. After stopping admission and releasing all
channels, join the remaining tasks under a caller-owned deadline:

```rust
let mut pending = std::mem::take(&mut *tasks.lock().unwrap());
while let Some(result) = pending.join_next().await {
    result??;
}
handle.shutdown();
progress.await??;
```

For timeout handling, keep `let abort = stream.abort_handle()` before
returning the stream. On timeout, call `abort.abort()` even
if the adapter is still held by HTTP/TLS. It cannot submit work or keep a
QP alive. A failed upgrade does not establish success: check the task's
join and transport results. Obtain `connection.released()` before spawning
to [bound the wait after release](../docs/design/rdma-io-v3/managed-streams.md#bound-shutdown-without-limiting-connection-lifetime).
For driver-wide escalation see the
[shutdown contract](../docs/design/rdma-io-v3/stream-shutdown.md#deadlines-and-escalation).

### Read-ring transport

`ReadRingStream` returns a `(stream, connection_driver)` pair.
Pass the stream directly to tonic. Drive the connection
future independently on both endpoints, including reconnects.
For example, with an application-owned `Arc<Mutex<JoinSet<rdma_io::Result<()>>>>`
named `tasks`:

```rust
use rdma_io::v3::stream::{ReadRingConfig, ReadRingStream};

let driver = handle.clone();
let protocols = tasks.clone();
let connector = RdmaConnector::new(move |addr| {
    let driver = driver.clone();
    let protocols = protocols.clone();
    async move {
        let (stream, connection_driver) =
            ReadRingStream::connect(&driver, addr, ReadRingConfig::default()).await?;
        protocols.lock().unwrap().spawn(connection_driver);
        Ok(stream)
    }
});
```

Do the same for `ReadRingStream::accept`. Normal adapter drop wakes the
connection driver to shut down writes and discard abandoned input through
peer FIN. Its result establishes local transport retirement, not HTTP or
TLS success.
Bound the entire wait, including adapter release. Join the tasks before
driver shutdown, checking both join and protocol results; dropping a live
protocol future aborts its connection. See the [benchmark supervisor](https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/streams.rs)
for error propagation and bounded setup and shutdown.

### Rust rsocket

Use `RrsocketStream` and `RrsocketConfig` with the same factories and
connection supervision. The [native rsocket protocol](../docs/design/rdma-io-v3/rrsocket.md)
uses SHUTDOWN for a write half-close and by default requests DISCONNECT
on adapter drop, rather than the ring FIN exchange. For gRPC, spawn
`connection_driver.drain_on_release(true)` on both endpoints so adapter
drop after SHUTDOWN waits for peer EOF without posting a second close.
Keep the [shutdown deadline and abort handle](#supervised-shutdown):
the peer may never close.

### TLS (mTLS with OpenSSL)

Enable the `tls` feature for TLS support via [`tonic-tls`](https://crates.io/crates/tonic-tls)
and OpenSSL. Each side must trust the certificate authority (CA) that issued
the peer's certificate. Use `client_ca_cert` on the server and `server_ca_cert`
on the client. The client's verification name must match the server certificate.

Use `incoming` and `connector` from above before passing them to tonic.
The adapter exposes socket-style flush for already-posted writes because
OpenSSL cannot wait for a pending BIO flush. Shutdown still waits for local
writes and sends a directional FIN; it does not disconnect the QP (see
[#99](https://github.com/youyuanwu/rust-rdma-io/issues/99)).

**Server:**

```rust
use openssl::ssl::{AlpnError, SslAcceptor, SslMethod, SslVerifyMode, select_next_proto};

let mut builder = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
builder.set_certificate(&server_cert)?;
builder.set_private_key(&server_key)?;
builder.cert_store_mut().add_cert(client_ca_cert)?;
builder.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
builder.set_alpn_select_callback(|_, offered| {
    select_next_proto(b"\x02h2", offered).ok_or(AlpnError::ALERT_FATAL)
});
let acceptor = builder.build();

let tls_incoming = tonic_tls::openssl::TlsIncoming::new(incoming, acceptor);
Server::builder()
    .add_service(my_service)
    .serve_with_incoming(tls_incoming)
    .await?;
```

**Client:**

```rust
use openssl::ssl::{SslConnector, SslMethod};

let mut builder = SslConnector::builder(SslMethod::tls_client())?;
builder.cert_store_mut().add_cert(server_ca_cert)?;
builder.set_certificate(&client_cert)?;
builder.set_private_key(&client_key)?;
builder.set_alpn_protos(b"\x02h2")?;
let ssl_connector = builder.build();

let tls_connector = tonic_tls::openssl::TlsConnector::new(
    connector,
    ssl_connector,
    "server.example.com".to_string(),
);
let channel = Endpoint::from_shared(uri)?
    .connect_with_connector(tls_connector)
    .await?;
```

The client advertises HTTP/2 and the server selects it from the offered
protocols. Both protocol lists use ALPN wire format (`b"\x02h2"`).

## Exports

| Type | Role |
|---|---|
| `RdmaConnector<F>` | Client `Service<Uri>` and, with `tls`, `tonic_tls::Transport` |
| `RdmaIncoming<S>` | Server `Stream` and, with `tls`, `tonic_tls::Incoming` |
| `TokioRdmaStream<S>` | Tonic `Connected` and socket-style flush for concrete v3 streams |
| `RdmaConnectInfo` | Connection metadata (remote address), accessible via `Request::extensions()` |

## Features

| Feature | Default | Description |
|---|---|---|
| `tls` | No | Enables mTLS support via `tonic-tls` + OpenSSL |

## Requirements

- Linux with RDMA support (hardware InfiniBand/RoCE, or software providers siw/rxe)
- `libibverbs-dev` and `librdmacm-dev` system packages
- For TLS: OpenSSL development headers (`libssl-dev`)

## License

MIT
