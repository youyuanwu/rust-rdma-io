# rdma-io-rsocket

Experimental blocking and Tokio byte streams over the Linux `librdmacm`
rsocket API. Use these with another rsocket peer or the independent Rust
[rrsocket implementation](../docs/design/rdma-io-v3/rrsocket.md) on
InfiniBand/RoCE. Plain TCP, native SEND/RECV and read-ring use different
wire protocols.

## Build

Install the [rdma-core and bindgen prerequisites](../README.md#prerequisites).
From the workspace root:

```sh
cargo build --locked -p rdma-io-rsocket
cargo build --locked -p rdma-io-rsocket --no-default-features
```

The default `tokio` feature adds async streams and a shared polling driver.
Disable it for the blocking API alone. Running either API requires a working
RDMA route and a compatible peer.

## Blocking echo client

Replace the example address with the RDMA address of an rsocket echo server.

```rust
use rdma_io_rsocket::RSocketStream;
use std::io::{Read, Write};
use std::net::Shutdown;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut stream = RSocketStream::connect("192.0.2.1:8080".parse()?)?;
    stream.write_all(b"hello")?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = [0; 5];
    stream.read_exact(&mut reply)?;
    assert_eq!(&reply, b"hello");
    Ok(())
}
```

## Tokio

Create a handle and driver with `RSocketDriver::new()`. Spawn `driver.run()`
before calling `handle.bind()` or `handle.connect()`. After releasing the
listeners and streams, call `handle.shutdown()` and await the driver's result.
The default driver occupies a blocking-pool thread; `RSocketDriverMode::BusyPoll`
instead polls cooperatively on a runtime worker.

Use a recent librdmacm for multiple connections. Stop new connection attempts
before dropping a listener. Shutdown and close can block even for nonblocking
sockets. See the [driver example](src/driver.rs) and
[interoperability tests](../rdma-io-tests/tests/rsocket_async_tests.rs).
