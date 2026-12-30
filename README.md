# rdma-io

Safe Rust bindings for RDMA programming over [libibverbs](https://github.com/linux-rdma/rdma-core) and [librdmacm](https://github.com/linux-rdma/rdma-core), with async support and [tonic](https://github.com/hyperium/tonic) gRPC integration.

> [!WARNING]
> **⚠️ Experimental** — This library is under active development and is not ready for production use.
> APIs and behavior may change without notice.

> **Primary target:** Azure Guest RDMA over MANA NICs using **Guest RDMA for Azure Boost** (preview). See the [Azure Boost announcement](https://techcommunity.microsoft.com/blog/azurecompute/announcing-public-preview-of-guest-rdma-for-azure-boost/4573027) and the [Azure MANA RoCEv2 benchmarks](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/azure-mana-rocev2-small/README.md) for the tested environment and results.

In the [net-bench](https://github.com/youyuanwu/net-bench) 64-byte echo test on Azure MANA,
`rdma-read-fd` reached [2,218,786 echoes/s](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/azure-mana-f2als-v7/current/peak-throughput.md#best-confirmed-loads),
**6.07x** the independently tuned kernel TCP peak.

## Architecture

```text
+---------------------------------------+-------------------------+
| Native Rust applications              | rsocket applications    |
| gRPC via rdma-io-tonic (optional)     |                         |
+---------------------------------------+-------------------------+
| rdma-io v3 streams                    | rdma-io-rsocket         |
| SEND/RECV, read-ring, Rust rrsocket   | Sync or Tokio adapter   |
|                  |                    |             |           |
|                  v                    |             |           |
| rdma-io v3 operations                 |             |           |
| Queue pairs, buffers, completions     |             |           |
+---------------------------------------+-------------------------+
                   |                                  |
                   v                                  v
+-----------------------------------------------------------------+
| rdma-io-sys: bindings to libibverbs and librdmacm               |
+-----------------------------------------------------------------+
                                 |
                                 v
+-----------------------------------------------------------------+
| RDMA provider: hardware NIC or software RDMA (RXE)              |
+-----------------------------------------------------------------+
```

Applications can use [v3 operations](docs/design/rdma-io-v3/README.md#using-the-core-directly)
without a byte stream. [Rust rrsocket](docs/design/rdma-io-v3/rrsocket.md)
implements the protocol on v3; [rdma-io-rsocket](docs/design/rsocket/README.md)
calls librdmacm's rsocket API directly.

## Features

- **Async RDMA networking** — Build full-duplex Rust services over Azure Guest RDMA and other libibverbs/librdmacm providers.
- **Application streams** — Use SEND/RECV, read-ring or experimental rrsocket streams without managing verbs directly.
- **gRPC integration** — Run tonic over RDMA with optional mutual TLS.
- **Low-level control when needed** — Access safe resource wrappers and asynchronous RDMA verbs for custom protocols.

Use [rdma_io::v3](docs/design/rdma-io-v3/README.md) for async RDMA.
Queue pairs, typed operation tickets and concrete streams replace the v1
async API, including [compare-and-swap and fetch-and-add](docs/design/rdma-io-v3/operations.md#remote-atomics).
The v1 `async` feature and experimental v2 API are retired. The core works
without default features; enable `tokio` for Tokio integration.

## Workspace Crates

| Crate | Description |
|---|---|
| [`rdma-io-sys`](rdma-io-sys/README.md) | Raw FFI bindings for libibverbs and librdmacm |
| `rdma-io` | Core RDMA networking and transport APIs |
| [`rdma-io-rsocket`](docs/design/rsocket/README.md) | Experimental synchronous and Tokio byte streams for librdmacm rsocket peers, independent of v3 |
| [`rdma-io-tonic`](rdma-io-tonic/README.md) | tonic gRPC over RDMA |
| [`rdma-io-tests`](rdma-io-tests/) | Integration tests and cross-host examples |

## Quick Start

### v3 SEND/RECV client (Tokio)

```rust
use rdma_io::v3::{RdmaDriver, TokioReactor, resolve_context};
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};
use tokio::io::AsyncWriteExt;

let addr = "10.0.0.1:9999".parse()?;
let ctx = resolve_context(&TokioReactor, addr).await?;
let (handle, driver) = RdmaDriver::builder().reactor(TokioReactor).build(ctx)?;
let progress = tokio::spawn(driver.run());
let (mut client, connection) = SendRecvStream::connect(&handle, addr, SendRecvConfig::default()).await?;
let transport = tokio::spawn(connection);
client.write_all(b"hello async rdma").await?;
client.shutdown().await?;
drop(client); // Discard any unread reply.
transport.await??; // Check local retirement before stopping the RDMA driver.
handle.shutdown();
progress.await??;
```

In production, [bound the wait for peer shutdown](docs/design/rdma-io-v3/managed-streams.md#bound-shutdown-without-limiting-connection-lifetime).
See the [stream examples](docs/design/rdma-io-v3/transport-migration.md)
for server setup and ring protocols. Experimental Quinn and HTTP/3 support
has been removed. We plan to revisit it when QMUX is available.

### tonic gRPC over RDMA

```rust
use std::sync::{Arc, Mutex};
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};
use rdma_io_tonic::{RdmaConnector, RdmaIncoming};

// Server: run a driver as above on each endpoint.
let tasks = Arc::new(Mutex::new(tokio::task::JoinSet::new()));
let server_tasks = tasks.clone();
let listener = Arc::new(handle.listen("10.0.0.1:50051".parse()?).await?);
let incoming = RdmaIncoming::new(move || {
    let listener = listener.clone();
    let tasks = server_tasks.clone();
    async move {
        let (stream, connection) = SendRecvStream::accept(&listener, SendRecvConfig::default()).await?;
        tasks.lock().unwrap().spawn(connection);
        Ok(stream)
    }
});
Server::builder()
    .add_service(my_service)
    .serve_with_incoming(incoming).await?;

// Client
let client_tasks = tasks.clone();
let connector = RdmaConnector::new(move |addr| {
    let driver = handle.clone();
    let tasks = client_tasks.clone();
    async move {
        let (stream, connection) = SendRecvStream::connect(&driver, addr, SendRecvConfig::default()).await?;
        tasks.lock().unwrap().spawn(connection);
        Ok(stream)
    }
});
let channel = Endpoint::from_static("http://10.0.0.1:50051")
    .connect_with_connector(connector).await?;
```

Supervise and join the connection tasks before stopping the RDMA driver.
See [rdma-io-tonic](rdma-io-tonic/README.md) for shutdown, rings and mTLS.

## Prerequisites

```sh
# Ubuntu/Debian
sudo apt install build-essential libclang-dev libibverbs-dev librdmacm-dev rdma-core

# For protobuf compilation (tonic tests)
sudo apt install protobuf-compiler
```

`rdma-io-sys` runs bindgen during each build to match the installed RDMA
headers and target architecture. Set `LIBCLANG_PATH` if libclang is installed
outside the default search paths.

## Software RDMA Providers

For development without RDMA hardware, choose a provider supported by your
Linux kernel and the operations you need:

| Provider | Type | Script | Notes |
|---|---|---|---|
| **[siw](https://github.com/torvalds/linux/tree/master/drivers/infiniband/sw/siw)** (Soft-iWARP) | iWARP | `sudo ./scripts/setup-siw.sh` | Requires the `siw` kernel module. Suitable for SEND/RECV, but not read-ring or Rust rsocket, which require WRITE with immediate data. |
| **[rxe](https://github.com/torvalds/linux/tree/master/drivers/infiniband/sw/rxe)** (Soft-RoCE) | InfiniBand/RoCE | `sudo ./scripts/setup-rxe.sh` | Supports atomics and Write+Imm; can build from source via `just build-rxe` |

Both scripts check for kernel modules, load them, create a device, and verify with `ibv_devices`.

If the machine also exposes a hardware RDMA device on the same network interface (e.g. a Mellanox VF or an Azure MANA RDMA function on a cloud VM), `rdma_cm` may bind connections to that device instead of the software one, which breaks same-host tests. On a disposable machine, `sudo ./scripts/unload-hw-rdma.sh` unloads those hardware RDMA drivers (netdev drivers are left alone) so only siw/rxe remain.

## Build

```sh
cargo build                    # default (includes tokio async support)
cargo build -p rdma-io --no-default-features  # v3 with futures I/O, no Tokio
```

To build the rxe kernel module from source (optional):

```sh
just build-rxe
```

Install `linux-headers-$(uname -r)` first. On Ubuntu kernels (including Azure,
AWS, and generic), the recipe uses the installed headers' source package and
version to fetch the exact Ubuntu release tag, including Ubuntu's kernel API
patches. Other distributions use the upstream `vX.Y` tag. Only the RXE source
directory is checked out. Ubuntu HWE packages use their base kernel repository
(for example, `linux-azure-7.0` uses `linux-azure`) while retaining the full HWE
package name in the release tag.

## Test

Tests require a software RDMA provider (siw or rxe) and must run single-threaded due to kernel resource contention:

```sh
# Set up a provider first
sudo ./scripts/setup-siw.sh

# Run tests
RUST_TEST_THREADS=1 cargo test -p rdma-io-tests -- --nocapture
```

## Documentation

### Current APIs and performance

| Document | Description |
|---|---|
| [V3 stream wire protocols](docs/protocol/README.md) | [SEND/RECV](docs/protocol/send-recv.md) and [read ring (tag 8)](docs/protocol/read-ring.md): wire examples, flow control and shutdown |
| [Transport comparison](docs/design/rdma-transport-comparison.md) | Choose SEND/RECV, read-ring or experimental rsocket |
| [rdma-io-v3](docs/design/rdma-io-v3/README.md) | Completion-based operations, drivers and byte streams |
| [Ring streams](docs/design/rdma-io-v3/ring-streams.md) | Flow control, coalescing, copy-out and memory safety |
| [Completion modes](docs/design/rdma-io-v3/completion-modes.md) | Dedicated FD, shared CQ sizing and busy polling |
| [Performance roadmap](docs/design/rdma-io-v3/performance.md) | Shipped optimizations, measured trade-offs and next experiments |
| [Benchmark results](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/README.md) | Local RXE and Azure MANA measurements |
| [Run benchmarks](https://github.com/youyuanwu/net-bench) | Standalone collection and reporting; [cross-VM stream tests](tests/e2e/README.md#cross-vm-stream-tests) remain here |
| [Validation](docs/design/rdma-io-v3/README.md#validation) | Unit and provider-dependent integration tests |

### Background and archive

| Document | Description |
|---|---|
| [RDMA mechanisms](docs/background/RdmaMechanisms.md) | SEND, WRITE, immediate data, READ and completions |
| [Bindings.md](docs/design/Bindings.md) | Build-time FFI binding generation with bindgen |
| [siw-vs-rxe.md](docs/background/siw-vs-rxe.md) | Software provider comparison |
| [msquic-rdma.md](docs/background/msquic-rdma.md) | msquic RDMA transport architecture analysis |
| [V1 archive](docs/archive/v1/README.md) | Retired APIs, designs, benchmarks, failure analyses and proposals |

## CI

CI runs on GitHub Actions with two jobs:

- **build-and-test** — builds on siw, runs clippy, tests (×5 for flakiness), doc tests
- **build-rxe** — builds rxe kernel module from source, tests on Soft-RoCE

## License

MIT
