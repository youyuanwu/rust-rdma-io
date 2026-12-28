# Managed streams: per-connection protocol drivers

[v3 overview](README.md) | [Stream shutdown](stream-shutdown.md) | [QP teardown](teardown.md)

**Status: implemented for all three protocols.**
[`SendRecvDriver`](../../../rdma-io/src/v3/stream/send_recv.rs),
[`ReadRingDriver`](../../../rdma-io/src/v3/stream/read/driver.rs) and
[`CreditRingDriver`](../../../rdma-io/src/v3/stream/credit/driver.rs) use the
[lifecycle state](../../../rdma-io/src/v3/stream/lifecycle.rs) to drain
released streams without copying payloads. SEND/RECV recycles registered
buffers; rings advance their [receive ledger](../../../rdma-io/src/v3/stream/ring/receive.rs).

The stream owns application access;
the connection driver owns protocol progress and transport lifetime from setup
through retirement. `connect` and `accept` always return both for all
three protocols. Dropping the stream signals release, not a transfer of
ownership to another task. There is no separate unmanaged stream API.
This changes the Rust API, not the wire protocols or the RDMA driver.

**SEND/RECV uses hybrid receive collection.** The application polls
receive tickets while writes are open. The connection driver takes over
at write shutdown, application release or failure. Both rings keep
driver-driven notification processing throughout the connection.

## Why a connection driver

A framework that takes an `AsyncRead + AsyncWrite` value can shut down
writes, keep reading a final reply, then drop the value. It can also drop
it without polling shutdown at all. Neither path calls the RDMA-specific
`finish()` that the original direct streams required to observe local retirement.

Making `poll_shutdown` wait for peer EOF would break half-close: a client
waiting for shutdown before reading its reply could block the server trying
to write it. Reading and discarding that reply during shutdown would lose
application data. `Drop` cannot wait for asynchronous work either.

The former tonic handoff transferred the entire stream on drop, then
split it to drain reads and shut down writes concurrently. The connection driver
already owns the outstanding work when the application goes away. It can
continue the protocol without a handoff channel, a reconstructed reader
or a copy into a sink.

```text
 Application / Hyper / TLS             Connection driver (one stream)
           |                                         |
   Concrete stream handle                  Protocol state and tickets
           |                                         |
           +------- Shared state and wakers ---------+
                               |
                     Public QP operations
                               |
                     RdmaDriver (many QPs)
```

The two drivers operate at different layers:

| Driver | Scope | Responsibilities |
|---|---|---|
| [`RdmaDriver`](execution.md) | Many QPs, including raw RDMA | Poll CQs, dispatch completions to tickets, process CM events and retire QPs |
| Connection driver in `rdma_io::v3::stream` | One stream connection | Collect send completions, drive protocol-specific receive progress, maintain flow control, complete the shutdown barrier and observe QP retirement |

Raw QP users do not need a connection driver. Stream users need both:
polling a connection driver does not poll the hardware CQs.

### What changes from the current shutdown contract

This design supersedes the original **ownership** rules for
[stream shutdown](stream-shutdown.md), not its wire protocol:

| Original direct streams | Connection driver contract |
|---|---|
| The application observes EOF before calling `finish()` | The connection driver completes the barrier and reports retirement without waiting for application EOF |
| SEND/RECV has no progress future; the stream alone posts receives | The reader collects receives inline until [driver takeover](#sendrecv-hybrid-receive-ownership); both paths share one repost state |
| Dropping an unfinished direct stream aborts | Ordinary drop releases application access; explicit abort remains available |
| Framework adapters transfer the stream to a drain future | The connection driver already owns progress and observes release |
| The adapter hands off the stream together with its abort target | Both halves retain the same [connection-owned abort target](#abort-handle-lifetime) independently |

Keep the existing marker order, role-specific barriers, receive capacity
calculations, DMA holds and [local success criteria](stream-shutdown.md#what-counts-as-success).
Observing peer FIN in the receive FIFO is distinct from delivering EOF
to the application.

## Connection driver API

All constructors return `(stream, connection_driver)` on success:

| Protocol | Application stream | Connection driver |
|---|---|---|
| SEND/RECV | `SendRecvStream` | `SendRecvDriver` |
| Read ring | `ReadRingStream` | `ReadRingDriver` |
| Credit ring | `CreditRingStream` | `CreditRingDriver` |

```rust
// Connector: driver_handle is the DriverHandle for the running RdmaDriver.
let (stream, connection_driver) =
    ReadRingStream::connect(&driver_handle, addr, config).await?;

// Acceptor, on the other endpoint
let (stream, connection_driver) = ReadRingStream::accept(&listener, config).await?;
```

The first value is the concrete application stream, not a generic
`ManagedStream<S>` wrapper. It implements futures I/O and, with `tokio`,
Tokio I/O, including vectored writes. Keep `peer_addr()` for adapters and
`abort_handle()` for the owner. No public transport trait or stream cloning.

The connection driver is itself a `#[must_use]` future implementing
`Future<Output = rdma_io::Result<()>> + Send + 'static`. **Drive it from
establishment, not just at shutdown.** It replaces ring progress rather
than wrapping it in another task. SEND/RECV gains one future, not an
implicitly spawned worker. Unlike `RdmaDriver::run()`, it needs no `run()`
call. Poll it alongside application I/O in one task, use
`tokio::spawn(connection_driver)` or poll many such futures with
`FuturesUnordered`.

### Abort handle lifetime

The stream and connection driver each hold a strong reference to the
same per-connection control state. Keep the driver's reference from
construction through completion or cancellation, including before the
first poll and after application release. Retaining only the QP is not
enough: a supervisor must still be able to interrupt a driver waiting for
peer FIN after the framework has dropped the stream.

[`StreamAbort`](../../../rdma-io/src/v3/stream/mod.rs) holds only a weak
reference to that state. `abort()` returns `true` if the target could be
reached, even if already aborted or successfully retired. `false` means
the target is gone. Neither value establishes that an abort was necessary,
that it won a race, or that DMA stopped. Check the driver result separately.

### Explicit shutdown with the same API

Applications that need every response byte can still half-close, read
through EOF and check local retirement. The connection driver's result replaces
the public `stream.finish()` call. This example runs under a caller-owned
deadline with `RdmaDriver` running independently:

```rust
let (mut stream, connection_driver) =
    ReadRingStream::connect(&driver_handle, addr, config).await?;
let exchange = async move {
    let mut reply = Vec::new();
    stream.write_all(request).await?;
    stream.shutdown().await?;
    stream.read_to_end(&mut reply).await?;
    drop(stream);
    Ok::<_, std::io::Error>(reply)
};
let (response, transport) = tokio::join!(exchange, connection_driver);
let reply = response?;
transport?;
```

Dropping the stream earlier abandons unread data; it is not an
acknowledgement of delivery. Use the abort handle for forced teardown.
Applications that need to own individual work requests or implement a
different protocol can use the [public QP API](../../../rdma-io/src/v3/qp.rs)
directly. Neither API transfers responsibility for
[DMA lifetime and reclamation](teardown.md) to the caller.

## How the two halves cooperate

In this section, a ticket means either a generic `Submitted` or an ordered
[lane key](operation-ownership.md#ordered-completion-lanes) for a ring
WRITE or notification RECV. Only the generic ticket has its own future.

Use the existing [ring I/O](../../../rdma-io/src/v3/stream/ring_io.rs)
pattern: shared per-connection state with separate reader, writer and
progress wakers. The state holds the QP, bounded receive storage and cursor,
send capacity, outstanding data tickets, shutdown flags and terminal result.
The connection driver exclusively polls send tickets and owns shutdown
controls. Receive ticket ownership depends on the protocol and phase.
Keep the protocol-specific ledgers; sharing this pattern does not require
a generic transport engine.

### Writes and flush

1. The stream checks admission and reserves a send
   buffer or ring range. It gathers the accepted prefix into registered
   memory and posts directly to the QP. **No software submission queue or
   task hop through the connection driver before posting.**
2. Publish the accepted ticket before returning the byte count. Wake progress
   when the ticket FIFO changes from empty to nonempty, when a blocked
   driver needs the posting state back, or when new control work is due.
   Otherwise the driver can rely on the oldest ticket's registered waker.
   Account for an in-progress post until its outcome is known: an empty
   ticket list alone does not authorize FIN. Never hold the shared state
   lock across verbs or an await.
   For SEND/RECV, register a capacity waiter only on a blocked write, under
   the lock that excludes collection. Recheck abort after registering.
   Otherwise the completion of an accepted write can wake a task that
   has already moved on to reading its reply.
3. `RdmaDriver` dispatches the CQE. The connection driver collects the result,
   releases capacity and wakes blocked writers. `flush()` waits for local
   data and padding completions, not peer consumption. Report failures
   even if the application never writes again.

**Keep SEND collection driver-only.** Hybrid ownership applies to receives,
not sends. A completed but uncollected SEND still holds its buffer and
operation budget. When the pool is full, the writer waits for the driver
to collect a result, even if the CQE has arrived. Do not poll the ticket
from the writer: a pending [submission](../../../rdma-io/src/v3/submitted.rs)
stores only the latest waker. Cancelling such a write could strand the
driver. Keep the default one send slot and the two slots from `for_depth(1)`;
the [send-path probes](#send-collection-cost) do not justify another
collector or a larger default pool.

Keep the [read-ring fast path](ring-streams.md#read-ring-fast-path):
pipelined WRITE_WITH_IMM, one overlapping eight-byte feedback READ, proactive
refresh and doorbell-blocked heartbeat. Submission can still initiate a
refresh inline; the connection driver collects it and drives retries.

### Reads and flow control

Exactly one collector processes receive tickets in posting order and
validates each event. The stream registers the reader before testing
state and consumes only the requested prefix. A peer FIN does not hide
earlier bytes. A zero-length destination does not observe EOF.

**Rings:** the driver always collects notifications, publishes record
metadata, reposts notifications early and wakes the reader. The
stream [copies directly](ring-streams.md#receive-copy-boundary) into the
caller's private destination. Only an ordered prefix both consumed and
successfully reposted restores capacity. Keep consumed-head publication
inline and wake credit-ring progress to return credits.

Use bounded progress turns. Register before checking for work, wake after
publishing changes and retry transient posting contention even when no
completion is outstanding. A cancelled application wait must not strand
the only waker for a protocol operation.

### SEND/RECV: hybrid receive ownership

Separate **collecting** a completed receive from **consuming** its bytes.
The reader can collect and consume directly on the normal path. Once
writes are sealed, the driver must be able to discover peer FIN and
trailing controls even if the application pauses halfway through a reply.
Waiting for stream drop to switch collectors is too late.

| Condition | Who polls the receive FIFO? | Who consumes the bytes? |
|---|---|---|
| Open | Application in `poll_read` | Application |
| Write side sealed, reader live | Connection driver | Application, from buffered records |
| Application released, including without shutdown | Connection driver | Driver discards abandoned bytes |
| Outbound failure | Driver [drains posted tickets](#outbound-failure-and-receive-draining) without reposting | Live reader retains preceding successful data; released input can be discarded |

**Open path.** Keep the [direct read path](../../../rdma-io/src/v3/stream/send_recv.rs):
poll the oldest ticket, copy the requested prefix into the caller's
destination and repost a fully consumed buffer inline. No per-message
driver wake or intermediate publication queue is required. The driver
still collects sends, retries deferred reposts and monitors connection
failure. If the reader observes peer FIN, record it, stop data reposts and
wake the driver. Peer FIN alone does not seal local writes.

**One-way switch.** The first shutdown poll closes write admission and
requests takeover **before local FIN submission**. Release and failure
also request takeover, even if shutdown was never polled. No cancellation
or later read can switch collection back to the application.

1. Keep the ordered ticket FIFO, partial buffer and offset, repost state
   and peer FIN flag in connection-owned storage from establishment.
   Under the same synchronization, grant at most one collection claim and
   exclude new reader claims once takeover is requested. A claim cannot
   span an await or survive a return of `Pending`.
2. Let an in-flight read finish its synchronous step. Publish its cursor,
   ticket and repost outcome before releasing the claim and waking the
   driver. The driver waits for this publication, not for another reader
   poll. Neither shutdown nor drop waits synchronously for the claim.
3. The driver takes the existing FIFO in place. Preserve the unread suffix
   of a partial buffer ahead of newly collected data. Re-poll the oldest
   pending ticket with the driver's waker: it may still hold the waker of
   a cancelled read. Wake the live reader for buffered data, EOF or failure.
4. Collect ready tickets in bounded batches. Before posting local FIN,
   inspect the already-ready ordered prefix for peer FIN and an observable
   [premature DRAINED](stream-shutdown.md#sendrecv-receive-barrier).
   Resume across budget boundaries; do not wait for a future peer message
   or for application consumption. An unresolved repost or admission must
   not be mistaken for an empty queue.

**After takeover.** Publish registered buffers, not payload copies, to a
preallocated readable FIFO. Wake on transition to readable, not once per
record. Keep the front cursor across partial reads. A live reader can
still repost fully consumed slots inline until peer FIN. Only release
permits the driver to discard unread bytes. On failure drain successful
receives in order without waiting for the reader to free storage. Keep
unread buffers valid even if the connection driver has already completed.

**One repost state in both phases.** The [single spare slot](stream-shutdown.md#capacity)
bounds consumed buffers awaiting repost, not readable buffers.

- Serialize inline repost, driver retry and post-release recycling through
  idle, posting, deferred and stopped states. Claim the slot under the
  state lock, call `try_submit` outside it and append an accepted ticket
  to the RQ tail before clearing the claim. Do not process FIN concurrently
  with posting. Wake progress if it was waiting on the claim or an empty RQ.
- On definite `WouldBlock`, return any bytes already copied, retain the
  slot and wake the driver to retry even if the read is cancelled. Do not
  advance to the next record until the repost succeeds or reposting stops.
  Wake a blocked reader on resolution. An ambiguous post fails the
  connection; never reuse a possibly DMA-owned slot.
- Stop data reposts on peer FIN or failure, including for earlier records
  consumed later. If FIN consumes the connector's last receive, reuse its
  completed buffer for [one DRAINED receive](stream-shutdown.md#sendrecv-receive-barrier)
  through the same posting claim. Resolve it before posting local FIN.
  Never reuse a partial buffer or repost DRAINED. Continue checking
  trailing controls through retirement.

Use only the existing receive allocation. Size the readable FIFO for the
physical receive count, not just the configured data depth: the extra
entries are not reserved control lanes. Collection alone does not restore
RQ capacity. A stalled reader can still exhaust every receive and delay FIN.

## Shutdown, release and cancellation

**Write shutdown and reader release are independent.** Keep both signals
in the connection state rather than inferring either from reference counts.

| Event | Stream action | Connection driver action |
|---|---|---|
| First `shutdown()` / `close()` poll | Seal writes, request SEND/RECV takeover, wake progress, wait for local FIN completion | Complete any takeover, drain admitted posts and required tickets, send FIN once, wake writer |
| Peer FIN | Deliver preceding bytes, then sticky EOF | Continue legal reverse traffic and the role-specific barrier |
| Last application handle dropped normally | Publish release time and wake progress and the release observer | Seal if needed, discard abandoned input and continue shutdown |
| Stream dropped during panic unwinding | Latch abort before publishing release and wake waiters | Fail unfinished transport; do not initiate graceful shutdown |
| Explicit abort | Request failure through the weak [abort handle](../../../rdma-io/src/v3/stream/mod.rs) | Stop admission, wake waiters and request QP abort |

Dropping just one split half does not release the underlying stream.
Cancelling a shutdown wait does not reopen writes or replay FIN.

**Release signaling is not final destruction.** Publishing the release
time and notifying progress must not wait for a lock, allocate, spawn a
task or transfer the stream. Keep outstanding work alive independently
of the application handle. If the driver has already exited, dropping the
stream may also destroy the last QP reference. That [cleanup path](../../../rdma-io/src/v3/driver.rs)
can contend on registry locks even after a prior abort, and may allocate
a driver wake message. There is no nonblocking or allocation-free guarantee
for the entire destructor. Never wait for asynchronous retirement in `Drop`.

After release, advance abandoned partial and subsequent records without
copying payloads. Recycle SEND/RECV slots and advance ring bookkeeping
under the same flow-control rules as application reads. Drive this drain
and write shutdown concurrently: waiting for local FIN first can block
both peers on exhausted receives or credits. Continue validating control
messages and trailing completions; release never implies peer EOF.

The connection driver completes the existing [wire barriers](stream-shutdown.md)
without waiting for drop when both directions have already ended.
Require [local transport success](stream-shutdown.md#what-counts-as-success),
including the expected CM reason and successful retirement. If transport
retirement precedes the last application read, retain buffered data, EOF
and the required storage holds for the live reader. Transport success
does not establish application consumption or peer success.

### Outbound failure and receive draining

All three drivers follow the [ring failure-drain pattern](../../../rdma-io/src/v3/stream/ring_io.rs).
An outbound error can be dispatched before a successful inbound reply
and FIN. Failing the writer and completing the driver are separate steps:

1. Latch the original error, stop new writes and receive reposts, fail
   pending writes, flush and shutdown, and request QP abort to flush
   outstanding work. This internal QP abort is **not** an application
   request to abandon the receive drain. For SEND/RECV, trigger takeover
   even if the reader is idle or has never polled.
2. Resolve any in-flight posting claim. Include accepted tickets in the
   drain; do not retry definitely unposted slots. Keep polling the posted
   receive FIFO in order, including deferred events. Skip unused flushed
   receives, validate successful completions and preserve the readable
   prefix. Neither a CM event nor one flushed receive proves the FIFO is
   drained. Do not wait for application consumption.
3. While a successful receive could still arrive, the driver stays
   `Pending`. Before returning `Err`, publish a terminal reader state and
   wake the reader. Deliver buffered bytes first, then sticky EOF if a
   valid peer FIN was observed, otherwise a read error. Never leave a
   reader waiting for a completed driver. A valid FIN does not clear the
   original driver error.

Observe QP retirement concurrently with the drain. Failed retirement can
leave quarantined tickets permanently pending. In that case, collect the
ready ordered prefix across batch boundaries, then detach at the first
unresolved ticket and report the original failure. A close notification
alone is not enough to stop the drain. Detaching a ticket does not reclaim
its DMA storage.

Explicit stream abort, a deadline enforced by abort, or dropping an
unfinished driver can interrupt a stalled drain. Latch failure and wake
all waiters; do not synthesize EOF or promise delivery of still-pending
receives. An abort wins over release or pending success. Dropping the
driver before its first poll also requests abort; dropping a wait that
borrows the driver does not.

`Ok(())` requires successful retirement. `Err` may precede retirement,
**not** the required receive drain unless interrupted as above. Neither
abort nor timeout proves [DMA retirement](teardown.md). The RDMA driver
retains responsibility for outstanding DMA and grants.

### Application failure is not transport failure

If `std::thread::panicking()` is true when the stream itself is dropped,
use a nonblocking failure latch and wake the driver to request QP abort.
Do not run potentially blocking QP cleanup in the destructor. A panic
cannot retract an already sent FIN or overturn committed transport success.

This is a narrow safeguard, not an application success detector. Task
cancellation, a returned error or a panic caught before the stream is
dropped can all look like normal release. When a partial response must
not end gracefully, the application owner must request abort **before**
releasing the stream on error or cancellation. For example, an owner
that retains the stream can arm an abort guard while lending it to a
handler and disarm the guard only on success. Observing a failed task
after it has dropped its stream may be too late.

For frameworks that hide the owner, report application and transport
results separately. Where truncation must be detectable by the peer, use
application framing such as an expected length or explicit end record;
transport EOF alone cannot certify a complete response.

## Caller responsibilities

### Bound shutdown without limiting connection lifetime

Each connection driver exposes `released()`, returning a
`Future<Output = std::time::Instant> + Send + 'static` that does not
borrow the driver. It observes the first release of the underlying stream,
not local write shutdown or a split half being dropped. Store the timestamp
once before waking observers. A late observer gets the same time. The
notification retains only release state, not a QP, buffers or permission to
read. Cancelling the wait does not cancel progress. Race it against the
driver result: the transport can finish before release.

The owner chooses the post-release grace period. A pooled connection can
stay active indefinitely, but a silent peer must not retain its QP and CQ
reservation indefinitely after release. Start the budget at **release**,
not when the supervisor next runs. Never extend an earlier application or
server shutdown deadline. Separately bound owners that never release their
stream; the CM disconnect timer does not cover a missing peer FIN.

This Tokio example shows the post-release limit for a long-lived server.
The framework owns `stream` in another task. The factory obtained `abort`
from `stream.abort_handle()` before passing it on. The caller independently
monitors the framework, the RDMA driver and any earlier stop signal.

```rust
use rdma_io::v3::stream::{ReadRingDriver, StreamAbort};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

async fn supervise(
    connection_driver: ReadRingDriver,
    abort: StreamAbort,
    grace: Duration,
    cleanup: Duration,
) -> rdma_io::Result<()> {
    let released = connection_driver.released();
    tokio::pin!(connection_driver);
    let at = tokio::select! {
        biased;
        at = released => Instant::from_std(at),
        result = &mut connection_driver => return result,
    };
    let deadline = at + grace;
    match timeout_at(deadline, &mut connection_driver).await {
        Ok(Err(error)) => return Err(error),
        Ok(Ok(())) if Instant::now() < deadline => return Ok(()),
        Ok(Ok(())) => {} // Late success: the future is already complete.
        Err(_) => {
            if !abort.abort() {
                tracing::warn!("stream abort target gone before cleanup");
            }
            match timeout_at(Instant::now() + cleanup, &mut connection_driver).await {
                Ok(Ok(())) => {} // Cleanup cannot clear the timeout.
                Ok(Err(error)) => tracing::warn!(%error, "connection cleanup failed"),
                Err(_) => tracing::warn!("connection cleanup timed out"),
            }
        }
    }
    Err(rdma_io::Error::Timeout("stream shutdown"))
}
```

Pass a **borrow** of the pinned driver to the timer. Timing out an owned
future drops it before the error branch; a weak abort handle may already
be dead. On timeout, preserve failure, signal abort while the driver is
live and keep polling it within a separate cleanup budget. Never poll a
completed future again. Report timeout or failed cleanup to the RDMA
driver owner for [escalation](stream-shutdown.md#deadlines-and-escalation).
A per-QP abort starts no forced-drain timer.

### Supervising multiple connections

Do not wait for the application to exit before polling the connection
driver, or hold an open stream while waiting for that driver to close it.
For multiple connections, register each future before exposing its stream,
including on reconnect. Bound admission, monitor failures promptly and
collect results. Keep the weak abort handle so a deadline can interrupt a
connection still held by a framework.

Stop admission, release application owners and collect both sets of
results while continuing to drive the transport. Only the `RdmaDriver`
owner decides when to shut it down or escalate to driver-wide abort and
join it. A failed connection must not automatically abort unrelated QPs.
The [benchmark's deadline and failure policy](https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/streams.rs)
is one example, not a library default.

## Migration and integration boundaries

- SEND/RECV callers must now poll `SendRecvDriver` alongside I/O.
  Ring callers replace `ReadRingProgress` and `CreditRingProgress` with
  `ReadRingDriver` and `CreditRingDriver`, not an additional task. Replace
  `finish()` with a check of the connection driver's result after the exchange.
  Callers relying on abortive stream drop must request abort explicitly.
- Tonic uses the same stream and driver pair.
  Register the connection driver in the factory before returning the stream. Keep
  `Connected`, connection factories and OpenSSL's posted-write flush
  behavior in the [tonic adapter](../../../rdma-io-tonic/src/stream.rs).
  Do not weaken the generic stream's flush contract.
- Keep [terminal gRPC accept errors](https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/grpc.rs)
  and TLS, RPC and application outcomes separate from transport results.
  A successful drain cannot synthesize TLS `close_notify` or prove that a
  framework completed successfully.
- The [HTTP/2 and TLS pre-handoff deadlock](../../bugs/credit-ring-tls-pre-handoff-deadlock.md)
  remains separate. Progress cannot discard data while both applications
  still own their readers and are blocked writing. This design adds no
  read-ahead or flow-control changes.

## Prototype and validation before migration

Isolated RXE probes informed these requirements. They tested the existing
handoff and receive-path prototypes, not complete connection drivers:

| Probe | Observation |
|---|---|
| 32 already-dispatched 64-byte messages, median of 24 bursts per case | Dedicated FD: direct 10.24 us, one-slot task 18.03 us, batch 11.60 us. Shared FD: 9.34, 17.60 and 11.80 us respectively. Continuous transfers did not show a consistent penalty. |
| Peer withheld FIN after release | QP still open after 5.3 s. With 128 shared receive entries, a second 67-entry reservation failed until the first connection aborted and retired. |
| Owned versus borrowed timeout | In all three completion modes only the borrowed wait preserved the explicit abort target. The failure result preceded retirement. |
| Abort after release, nine trials per case | Retaining the QP alone reached the weak target 0/9 times; retaining shared control state reached it 9/9 times, even after retirement. |
| Registry lock held for 20 ms, nine trials per case | Release with shared state retained took a median 7 us and allocated nothing. Last active QP drop took about 20 ms and allocated once. Prior abort removed the allocation, not the lock wait. |
| Successful `last` and FIN dispatched after a failed SEND (WC 5) | Immediate driver exit preserved the reply 0/9 times; draining preserved it and FIN 9/9 times. The current direct SEND/RECV path also hid the reply when flush failed before the read, even without delaying CQ dispatch. |
| Partial response, three transports by three completion modes | All nine panics produced clean EOF without a guard. A panic guard prevented that in all nine, but not on cancellation or returned error. Explicit abort failed all nine transports. |

### Why switch at write shutdown

A follow-up RXE prototype compared four receive policies using the same
shared-state harness. The table shows median time to consume 32 ready
64-byte messages (24 trials per mode), retirement while the reader held
a partial message (both roles, three completion modes), and rejection of
an already-dispatched premature DRAINED behind 0, 1, 15, 16 or 32 records.

| Receive policy | FD | Shared FD | Both retired before reader resumed | Premature DRAINED rejected |
|---|---:|---:|---:|---:|
| Driver, one buffer | 19.1 us | 19.1 us | 0/6 | 3/15 |
| Driver, batches | 15.8 us | 15.7 us | 6/6 | 15/15 |
| Reader until release | 13.1 us | 13.1 us | 0/6 | 0/15 |
| Reader until seal, then driver | 13.0 us | 13.0 us | 6/6 | 15/15 |

All four preserved the remaining 249 bytes. Hybrid retained the direct
open path and matched batched shutdown behavior. Continuous transfers
and 64-byte echo did not establish a consistent throughput advantage.
With two configured data slots, filling all five connector receives
before FIN caused one RNR retry in every policy on both FD modes.
These trials used one pinned worker per endpoint; they did not exercise
simultaneous reader and driver execution on different workers.

### Send collection cost

Pausing the collector with every slot occupied blocked the next write
even after all SEND completions were dispatched. A ready-only inline
collector could reclaim a slot, but polling a pending ticket with the
writer's waker redirected the wake away from the driver in all three modes.

Under normal scheduling, 324 matched RXE trials compared direct,
driver-only and ready-only assisted collection with one or two send slots.
In 36,864 single-slot, single-SEND ping-pongs with driver-only collection,
the next write never stalled for capacity. Back-to-back sends did block
with one slot, but the oldest completion was not yet ready. The inline
helper collected no tickets in the normal workload matrix. This is not
evidence that a delayed driver is free under other scheduling conditions.

### Implementation checks

The [matched RXE comparison](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/local-rxe-streams.md#managed-connection-drivers)
uses the previous direct and handoff paths as baselines. It separates
production throughput, CPU and latency from instrumented driver wakeups
and slot recycling. The [shutdown tests](stream-shutdown.md#implemented-streams)
exercise receive ordering and failure on RXE and SIW, including the
[last-slot FIN and failed-retirement regressions](stream-shutdown.md#sendrecv-review-fixes).

- Exercise all three protocols with independent `RdmaDriver` instances, plain
  futures I/O without Tokio and Tokio I/O without tonic. Verify half-close
  preserves a final reply and dropping only one split half does not drain it.
- Release without shutdown, after cancelling shutdown and with a partial
  receive. Send more than one receive window in both directions. Require
  one FIN per direction and successful local retirement on both endpoints.
- Check explicit half-close and read-through-EOF against a peer that
  releases its stream after writing. Verify both connection driver results and
  distinguish graceful stream release from explicit abort.
- Withhold peer FIN after release. Check that the weak handle still
  reaches the driver, cannot overturn committed success and expires with
  the last strong owner. Measure release signaling separately from final
  QP destruction under registry contention.
- Compare default and `for_depth(1)` SEND/RECV with one- and two-SEND
  ping-pong requests and a continuous sender. Count capacity stalls with
  an already-ready oldest ticket, driver polls and wakeups. Pause and
  resume the collector and cancel a blocked writer; verify the driver
  reclaims all slots. Test worker contention separately from the baseline.
- With SEND/RECV open, drain ready tickets without scheduling the driver
  between records. Cancel a pending read, then seal, release or fail the
  stream. Confirm progress resumes without polling the cancelled reader.
- On separate workers race takeover with ticket collection, a partial copy,
  inline posting and deferred retry. Check exclusive polling, no lost wake,
  no duplicate or skipped bytes, at most one deferred slot and no data
  repost after peer FIN. Repeat with cancellation of the shutdown wait.
- Hold a partial reply across retirement in both roles. Test FIN and
  premature DRAINED across a batch boundary, with and without repost
  contention.
- Force a SEND or WRITE failure before and after dispatch of successful
  receive CQEs. Withhold the reply and FIN completions separately. Require
  the original driver error, ordered bytes and EOF only with valid FIN.
  Repeat without FIN, with a partial read and with explicit abort during
  a stalled drain. No reader may remain pending after driver exit.
- Hold a stream beyond the grace period, then release it with no peer FIN.
  Verify no early timeout, sticky release time, bounded abort and recovery
  of shared CQ capacity after retirement. Test a late observer and an
  earlier server deadline.
- Inject panic, cancellation and returned error after a partial response.
  Distinguish guarded abort from ordinary release and require upper-layer
  failure to remain visible even when transport shutdown succeeds.
- Hold unread data across retirement. Exercise early progress failure,
  a held stream at deadline, abort racing release and connection driver cancellation
  before first poll, during drain and during retirement. Check pending I/O
  wakes and no failed path reports success.
- Migrate the tonic factories and benchmarks, then rerun Hyper, TLS and
  gRPC tests including application failure with successful transport drain.
  Check both endpoint results and `RdmaDriver` joins.
