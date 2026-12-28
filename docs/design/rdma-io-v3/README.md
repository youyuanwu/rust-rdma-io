# rdma-io v3: completion-based async operations

**Status: in progress.** [`rdma_io::v3`](../../../rdma-io/src/v3/mod.rs)
provides [registered buffers](registered-buffers.md#fixed-buffers),
[SEND, RECV, READ, WRITE, CAS and FAA descriptors](../../../rdma-io/src/v3/op.rs) and
[typed completion tickets](../../../rdma-io/src/v3/submitted.rs) without
requiring any Cargo features. Build without Tokio using
`cargo build -p rdma-io --no-default-features`.
The internal [direct posting path](../../../rdma-io/src/v3/post.rs) supports
all six operations with [waiting and immediate admission](resources.md#backpressure).
The internal [completion driver](../../../rdma-io/src/v3/completion.rs)
polls a CQ pair in bounded sweeps and routes batches to per-QP registries.
The [FD backend](../../../rdma-io/src/v3/completion/fd.rs) can park on a
completion channel using the [reactor interface](../../../rdma-io/src/v3/reactor.rs).
The [progress task](../../../rdma-io/src/v3/driver.rs) supports dedicated FD
(default), [shared FD](completion-modes.md#sizing-shared-fd-queues) and
busy-poll modes, [device events](execution.md#device-event-handling),
shutdown and abort. Only the Tokio adapter requires the `tokio` feature.
[CM setup](../../../rdma-io/src/v3/cm.rs) and the public
[QP API](../../../rdma-io/src/v3/qp.rs) support standalone RC SEND and
explicit RECV (`recv_into`) or [managed receive pools](registered-buffers.md#provided-receive-buffers)
with `recv()` and `receives()`. `qp.export(bytes, access)?.publish()?` creates a
[managed remote registration](teardown.md#remote-access). Dropping an
unpublished export frees it normally. `qp.read` and
`qp.write` use a peer's `RemoteRegion` and a byte offset, without consuming
a peer receive. On InfiniBand/RoCE, `qp.send_with_imm` and
`qp.write_with_imm` deliver [immediate data](operations.md#immediate-data)
through a peer receive. The first [concrete byte stream](transport-migration.md#sendrecv-stream),
`rdma_io::v3::stream::SendRecvStream`, uses only this public API.
The [ring module](../../../rdma-io/src/v3/stream/ring/mod.rs) provides
wire codecs and flow-control state. The Linux
[credit-ring stream](transport-migration.md#credit-ring-stream) uses
library-owned heap storage and caller-driven protocol progress.
It requires immediate data and assumes [coherent external writes](ring-streams.md#receive-copy-boundary).
Both rings publish a separate [control region](transport-migration.md#wire-contract).
The credit-ring connector and both [read-ring](transport-migration.md#read-ring-stream)
endpoints require outbound READ capacity. Only the read ring samples the
head and repost count during data transfer and assumes untorn aligned words within an eight-byte READ.

The experimental [rrsocket (Rust rsocket) stream](rrsocket.md) targets
librdmacm interoperability over InfiniBand/RoCE. `RrsocketStream` supports
futures I/O and optional Tokio I/O. Drive its `RrsocketDriver` independently
of application I/O and the core driver. The [C-backed rsocket adapter](../rsocket/README.md)
remains the reference peer. [Azure MANA loopback](rrsocket.md#live-validation-status)
passed mixed-peer exchanges and full-duplex credit rollover.

## Library boundary

**`rdma_io::v3` is a general-purpose async RDMA library.** Applications can
use it directly or through a transport library built on its public API.
The first three protocols exercise the API; they do not define its limits.

**Public v3 APIs must be safe Rust.** This includes connection setup,
stream I/O, remote memory and teardown. The implementation must enforce
memory safety even if a peer violates the protocol. Keep `unsafe` inside
the library. [Grant reclamation](teardown.md#safe-public-reclamation) requires
connection retirement and successful deregistration, not a peer promise.
The current Linux implementation relies on provider DMA guarantees;
concurrent heap copy-out is not a portable Rust memory-model guarantee.

```text
Application using a transport          Application using RDMA directly
             |                                        |
Transport library (Send/Recv, credit ring, read ring)  |
             |                                        |
             +----------- public v3 API --------------+
                                 |
                 RDMA driver, buffers and verbs
```

The core manages connections, registered memory, operation submission and
completion. The transport library owns framing, wire formats, peer flow
control and protocol progress. It gets no private access to the driver or
hardware queues. If a protocol needs a missing primitive, express it as a
general RDMA operation and test it independently of that protocol.

## Using the core directly

**Multithreaded, direct submission.** Application tasks can share a queue
pair (QP) across threads. The submitting task posts directly to the QP.
`submit` waits asynchronously for capacity; `try_submit` returns the
unposted operation immediately if capacity is unavailable. Choosing fd or
busy-poll changes how the driver discovers completions, not how tasks submit.

**The application supplies the runtime and explicitly spawns one progress
task per driver.** `build()` returns an application handle and a driver.
It starts no tasks or threads. The driver must run independently of the
operation futures so it can reclaim buffers even after a caller cancels.

For connections, select the **exact librdmacm context** for the routed
device. A separate `Device::open()` of the same device will not match.
If you know a peer or concrete local address rather than a device name,
use `rdma_io::v3::resolve_context(&TokioReactor, addr).await?` before
building the driver. It resolves the address without connecting and
returns an anchored context that outlives the temporary CM ID.
Given a kernel device name, peer `SocketAddr` and a Tokio runtime:

```rust
use rdma_io::cm::RdmaCmDeviceList;
use rdma_io::v3::{CompletionMode, RdmaDriver, RegisteredBuf, TokioReactor};

let ctx = RdmaCmDeviceList::new()?.context_by_name(device_name)?;
let (handle, driver) = RdmaDriver::builder()
    .reactor(TokioReactor)
    .completion_mode(CompletionMode::Fd)
    .build(ctx)?;
let progress = tokio::spawn(driver.run());
let qp = handle.connect(addr).await?;
let msg = RegisteredBuf::register(qp.pd(), b"ping".to_vec())?;
let (sent, msg) = qp.send(msg).await;
sent?;
qp.close().await?;
handle.shutdown();
progress.await??;
```

Server-side, `handle.listen(addr).await?` returns a listener with
`local_addr()` and `accept().await?`. Each connection gets a separate
protection domain. For custom queue depths or managed receives, pass
`ConnectionOptions` to `handle.connect_with(addr, options)` or
`listener.accept_with(options)`. A configured receive pool is preposted
before the handshake and replenished by the driver. See the
[zero-copy echo](registered-buffers.md#provided-receive-buffers).

For explicit preposting before the handshake, particularly on iWARP,
use `handle.prepare_connect(addr, depths)` or `listener.prepare_accept(depths)`:

```rust
use rdma_io::v3::{QueueDepths, op::Recv};

let prepared = listener.prepare_accept(QueueDepths::default()).await?;
let buf = RegisteredBuf::register(prepared.pd(), vec![0; 4096])?;
let request = prepared.try_submit(Recv::new(buf))?;
let qp = prepared.establish().await?; // Accept this incoming request.
let (received, buf) = request.await;
received?;
let (sent, _) = qp.send(buf).await;
sent?;
```

For protocols that exchange CM private data, inspect `prepared.request()`
before accepting and use `prepared.establish_with_handshake(local).await?`
to send a `CmHandshake` and receive `(qp, peer)`. A connector gets the
response; an acceptor gets the original request. Validate the protocol
prefix, allowing for transport padding. `prepared.publish_shared(memory)?`
attaches a remote-write grant to the QP before its descriptor leaves in
the handshake. Keep the receipt for copy-out and subsequent reclamation.

The snippets show the successful path. Supervise the driver and QP
independently in applications. In this example `remote` is a readable
descriptor for at least 8192 bytes, obtained from the peer for this session:

```rust
let (handle, driver) = RdmaDriver::builder()
    .reactor(TokioReactor)
    .completion_mode(CompletionMode::Fd)
    .build(ctx)?;
let mut progress = tokio::spawn(driver.run());
let grace = std::time::Duration::from_secs(5);

let work = async {
    let qp = handle.connect(addr).await?;
    let a = RegisteredBuf::register(qp.pd(), vec![0; 4096])?;
    let b = RegisteredBuf::register(qp.pd(), vec![0; 4096])?;
    // Concurrent callers; admission respects the QP's READ credit.
    let reads = async {
        tokio::join!(
            qp.read(a, remote, 0),
            qp.read(b, remote, 4096),
        )
    };
    let ((first, a), (second, b)) = tokio::select! {
        result = reads => result,
        reason = qp.closed() => return Err(format!("QP closed: {reason:?}").into()),
    };
    first?;
    second?;

    // Close before dropping the last application QP handle.
    match tokio::time::timeout(grace, qp.close()).await {
        Ok(closed) => closed?,
        Err(elapsed) => {
            qp.abort();
            return Err(elapsed.into());
        }
    }
    Ok::<_, Box<dyn std::error::Error>>((a, b))
};

let result = tokio::select! {
    result = work => result,
    exit = &mut progress => {
        exit??; // Propagate a task or driver failure.
        return Err("RDMA driver exited before shutdown".into());
    }
};

// Drain and join even when connection setup or an operation failed.
handle.shutdown();
match tokio::time::timeout(grace, &mut progress).await {
    Ok(exit) => exit??,
    Err(_) => {
        handle.abort();
        progress.await??;
    }
}
result
```

Buffer operations return `(Result<T>, B)`. If the driver cannot safely
return `B`, the operation may stay pending. The inner `select!` observes
[QP closure](execution.md#connection-termination) even if other QPs keep
running. The outer one [supervises the driver](execution.md#driver-supervision).
The application chooses the [graceful shutdown deadline](teardown.md#shutdown-api).
It bounds the graceful wait, not the time required for safe reclamation.
For busy-poll, the driver can run on a dedicated core.

Use `QueuePair::send`,
`recv_into`, `read`, `write`, [compare-and-swap and fetch-and-add](operations.md#remote-atomics),
or submit a typed operation. Only the v3 driver drains its completion queues
(CQs). Each future waits for its own result, not for the next CQ entry.

```text
Application          QP futures + registered buffer leases
                                   |
Operation engine     admission, WR IDs, buffers, results, wakers
                       |                         ^
                       v                         |
Verbs                post work           dispatch completions
                       |                         ^
                       v                         |
                      NIC --> CQ --> fd or busy-poll backend
```

## Design guide

| Document | Design question |
|---|---|
| [Operations](operations.md) | How do concurrent requests complete, fail or outlive their futures? |
| [Typed submission](operations.md#typed-submission) | How can a caller post now and await the result later? |
| [Operation ownership](operation-ownership.md) | How do the ticket and driver share an `Arc`-backed operation cell? |
| [Shutdown and DMA reclamation](teardown.md#shutdown-api) | How do close, abort and last-handle drop affect in-flight work? |
| [Stream shutdown](stream-shutdown.md) | How can a writer send EOF without interrupting the peer's final response or credit returns? |
| [Managed streams](managed-streams.md) | How do the stream, connection driver and shared RDMA driver divide I/O and shutdown work? |
| [Transport comparison](../rdma-transport-comparison.md) | Which native stream or rsocket peer fits my application? |
| [Stream API and protocols](transport-migration.md) | How do the three concrete streams implement standard I/O traits and preserve their wire formats? |
| [Ring streams](ring-streams.md) | When may the peer reuse bytes, how do controls progress and what permits reclaiming a grant? |
| [Registered buffers](registered-buffers.md) | How can applications encode, receive and forward data without staging copies? |
| [Resource limits and failures](resources.md) | Which limits apply, when is capacity returned, and who sees an error? |
| [Completion modes](completion-modes.md) | How do dedicated FD, shared FD and busy polling differ? |
| [Performance roadmap](performance.md) | What shipped, which experiments helped and what should we measure next? |
| [Execution](execution.md) | How does the application spawn, supervise and shut down the driver? |
| [Connection termination](execution.md#connection-termination) | How can callers observe a QP failure while the driver keeps running? |
| [FD readiness](execution.md#fd-readiness-and-runtime-adapters) | Which descriptors need a reactor, and what is runtime-specific? |
| [Correctness review](open-questions.md#correctness-review) | Which failure cases need design changes or validation before release? |

## Implementation scope

1. **Standalone RDMA library.** Support reliable-connected (RC) QPs,
   registered pools, SEND/RECV and RDMA READ/WRITE in all completion modes.
   A direct caller must be able to connect, exchange data and shut down
   without constructing a transport. Resolve safety and progress for each
   operation before exposing it, not every [open question](open-questions.md)
   before starting the core.
2. **Transport library.** SEND/RECV, credit ring and read ring use the public
   operation API. Changes must meet the [ring accounting and safety gates](ring-streams.md#safety-and-release-gates).
   Preserve the [wire contract](transport-migration.md#wire-contract)
   and the [read-ring fast path](ring-streams.md#read-ring-fast-path).
3. **Further RDMA capabilities.** Evaluate explicit invalidation,
   other QP types and performance extensions on their own merits. They need
   not be used by a transport to belong in the core.

## Validation

`cargo test -p rdma-io --lib v3::` runs all v3 unit tests by default.
The cell and routing tests inject completions without posting work. Tokio
readiness tests use Unix socket pairs. Registration, empty CQ polling,
FD arming and recording-backend tests use a local RDMA device. The live
loopback tests use RXE to post SEND and RECV, both with direct sweeps and
with an externally spawned task in all modes. The latter also verifies that
shutdown flushes an unmatched receive before the task exits.
The SEND/RECV deferred-repost test uses SIW or RXE by default. It runs
independent drivers, forces a repost to block on each role in turn, and
requires the peer's last control SEND to complete before resuming the reader.
`cargo test -p rdma-io-tests --test safe_api_tests safe_v3_`
exercises the public CM handshake, preposted receives, echo, disconnect
isolation and abort in all modes on SIW or RXE by default. Set
`RDMA_V3_TEST_DEVICE` to select an exact CM device for all `safe_v3_` tests
and a local device for v3 unit tests that do not specifically require RXE.
An unknown name fails the test. Tests requiring InfiniBand or RoCE check
only the selected device's transport. The managed echo test
also checks cancellation, FIFO delivery and reuse of a single receive slot
after forwarding. The export test checks registration lifetime across driver
shutdown and recovery of the original allocation when no peer used the key.
The one-sided test writes a bounded payload, reads it back through a slice,
and waits for a second READ before collecting the first ticket.
Atomic tests check the selected device's capabilities, CAS match and mismatch,
concurrent adds, shared READ credits, detached tickets and reclamation.
The immediate-data test checks messages, doorbells and zero-byte operations
on RXE. On SIW it checks pre-post rejection and continued ordinary I/O.
The [revocation tests](teardown.md#verification-before-enabling-safe-reclamation)
cover a stale READ, interrupted peer acknowledgement and failed deregistration.
Device-dependent tests
log `SKIPPED` and return when the required device is absent; failures on
a selected device fail the test.

Run the same direct operation and buffer tests in all modes: concurrent requests
on one QP, mixed completion batches, queue and pool exhaustion, posting and
completion errors, dropped futures, echo without early reposting, and shutdown
with pending receives. Verify that shutdown wakes an idle driver and that
detached operations drain with no active waiters. Separately test the fd
arm/park race, queued CM events in all modes, and shared CQ routing,
fairness and teardown across QPs sharing a CQ. Validate the transport library
separately against its [protocol acceptance criteria](transport-migration.md#acceptance-criteria).

The [device event tests](../../../rdma-io/src/v3/events.rs) inject faults
without a CQ or CM wakeup. They check acknowledgement before wakeup, scope,
event budgets and transfer of reader ownership between drivers. Synthetic
events do not replace provider-level device removal and CQ failure tests.
