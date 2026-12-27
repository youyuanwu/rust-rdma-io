# Execution and thread placement

[v3 overview](README.md) | [Completion modes](completion-modes.md)

## Explicit progress task

The application provides an external async runtime, initially Tokio. v3
does not create an executor, start threads or spawn hidden tasks. As shown
in the [startup example](README.md), `build()` returns two parts:

- A cloneable **handle** for connection setup and requesting shutdown.
- A single **driver** consumed by `run()`. The application must spawn this
  future before awaiting connection setup or I/O and retain its join handle.

Spawn **one progress task per driver**, not per QP or operation. One driver
can service multiple QPs. Waiting on an operation alone does not drive the
CQs. The runtime must keep scheduling the driver even when all application
waiters have been cancelled.

The [progress task](../../../rdma-io/src/v3/driver.rs) processes up to 32
lifecycle requests per poll. Its `futures` channel carries internal QP setup,
last-endpoint release and control wakeups, **never** data operations.
The driver owns the routes; endpoints keep the control channel open without
keeping retired QPs alive. Closing the last factory handle cannot invalidate
active endpoints. Explicit shutdown and abort do not require dropping handles.

Each turn checks one shared CQ pair (`SharedFd`, `SharedFdSized` or `BusyPoll`) or each
dedicated pair (`Fd`). The task self-wakes and returns `Pending` when
more work is needed. An idle FD task relies on the notifier and control
wakers. There is no hidden executor, per-QP task or Tokio-specific yield.

Current progress covers completions, device events, CM setup, managed
receive replenishment and QP retirement.

| Work | Who runs it |
|---|---|
| Submission | Application tasks call verbs directly from `try_submit` or when polling `submit` with available capacity. No submission worker or software handoff queue. |
| Completions | The driver drains CQs, routes batches, completes operations, wakes waiters and releases capacity. |
| CM | The driver resolves addresses and routes, accepts requests and processes handshake and disconnect events. |
| Device events | The same driver consumes and acknowledges asynchronous device events and routes faults to affected QPs. |
| Maintenance | The same driver reposts returned receive leases, reclaims detached buffers and drains closing QPs. |

Per-QP dispatchers are state machines inside the driver, not separately
spawned tasks. In fd mode the driver waits on readiness across its QPs
**and** control notifications. New QPs, returned leases and shutdown must
wake it even when no CQ fires. In busy-poll mode each bounded turn checks
control work and yields to the runtime so application tasks can run.

## FD readiness and runtime adapters

Abstract **fd registration, readiness and timers**, not the
whole runtime. The application owns task spawning, grace periods and thread placement. The
reactor tells the driver when a descriptor may be readable; the RDMA code
owns event retrieval, acknowledgement and CQ arming.

Reactor selection is independent of [completion mode](completion-modes.md).
Busy-poll bypasses the reactor for data completions, not for connection
management (CM) or asynchronous device events.

| Event source | `Fd`, `SharedFd` and `SharedFdSized` | `BusyPoll` |
|---|---|---|
| Completion channel | Register fd and wait for CQ notifications | Poll CQs directly; no completion fd |
| CM event channel | Register fd for connect, accept and disconnect | Same as `Fd` |
| Device context (`ibv_context::async_fd`) | Register fd for asynchronous device, CQ and QP events | Same as `Fd` |

The [reactor contract](../../../rdma-io/src/v3/reactor.rs) requires no
runtime feature. `Reactor::register` takes a nonblocking `BorrowedFd` and
returns an `FdNotifier`. The channel retains its fd; the adapter owns its
registration and any duplicate descriptor, never the original.
`Reactor::sleep` supplies cancellable timers for [per-QP disconnect
reconciliation](teardown.md#disconnect-reconciliation) and driver-wide
abort. The abort timer is created only if forced draining still has work
after the first pass. Enable both I/O and time on a custom Tokio runtime.

`FdNotifier::poll_read` takes a task context and a nonblocking event-read
callback. A successful read leaves readiness intact for other queued events.
Only `Error::WouldBlock` or a would-block `Error::Verbs` clears the observed
readiness. The notifier then polls again to register the current waker or
observe a racing event. Other errors propagate to the driver.

With `tokio`, `TokioReactor` duplicates the borrowed descriptor and registers
it in [`TokioFdNotifier`](../../../rdma-io/src/v3/reactor.rs).
The adapter keeps Tokio's readiness guard through the read, so a newer
edge cannot be cleared by an earlier stale notification. FD completion
and both CM and device events use this contract.

`CompletionChannel::get_cq_event()` now returns a `CqEvent` guard instead
of a raw CQ pointer. Use `event.matches(&cq)` or `event.id()` to identify
the queue and `event.ack()` to acknowledge it immediately. Dropping the
guard also acknowledges it; do not call `ibv_ack_cq_events` separately.
Release the guard before destroying the queue, since destruction waits
for outstanding notifications.

## Connection management

The [CM backend](../../../rdma-io/src/v3/cm.rs) uses a private nonblocking
channel per listener and per connection. The CM wrapper checks the event's
ID, type and status and returns an owned `RcEvent`. It acknowledges each request before migrating its
child ID to a new channel, before `rdma_accept`. Concurrent handshakes never
read each other's events. A turn takes at most one request per listener
with a waiting accept and one event per prepared or established QP.

Use `RdmaCmDeviceList::context_by_name` to keep the CM-owned context
anchored. The resolved route or incoming ID must match the driver's raw
context before QP creation. Each QP has its own PD. `connect(addr)` and
`accept()` use default queue depths (16 entries per direction) and explicit
receives. `connect_with(addr, options)` and `accept_with(options)` take
reusable `ConnectionOptions` for custom depths and optional managed receives.

For explicit preposting, `prepare_connect(addr, depths)` and
`prepare_accept(depths)` take only `QueueDepths { send, recv }`, so managed
receives cannot compete with preposted buffers.
A prepared QP can only post receives; `establish()`
starts the appropriate active or passive handshake and waits for
`Established`. Cancelling a handshake drops the application endpoint and
requests forced retirement, including draining any preposted receives.

For [managed receives](registered-buffers.md#provided-receive-buffers), the
application registers a private pool during setup. The same driver posts
the first batch before starting the handshake. After sweeping the CQs it
collects the ready prefix of the posted receive tickets and refills the
queue. A pending pool acquisition wakes the driver when a slot returns,
even with no outstanding receive WRs. Graceful close keeps replenishing
while accepted sends drain. Once they drain, or on abort, the driver stops
reposting but retains managed tickets until retirement. A successful
receive behind another QP's batch still reaches the inbox; flushed slots
do not produce messages. Each turn finishes receive progress across all routes before
initiating [local disconnects](teardown.md#controlled-shutdown).

## Device event handling

**Device events run inside `driver.run()`.** The
[event coordinator](../../../rdma-io/src/v3/events.rs) groups drivers by
raw verbs context, even when different Rust wrappers refer to it. The first
driver polled becomes the reader, sets `async_fd` nonblocking and registers
it with its reactor. Other drivers register their task wakers before checking
ownership. When the reader exits, it deregisters its notifier and wakes the
others to elect a replacement. Do not consume this context's async events
outside v3 while its drivers run.

In fd mode, device readiness wakes the driver independently of CQ and CM
notifications. In busy-poll mode, check reactor readiness between bounded
CQ sweeps, even under continuous load. On readiness, drain the nonblocking
descriptor with `ibv_get_async_event` until `WouldBlock`. After 32 reads,
retain readiness and self-wake to resume on the next turn.

`Context::async_fd()` borrows the context's descriptor. The elected reader
uses `Context::get_async_event()` to obtain an `AsyncEventGuard` and
matches its typed `AsyncEvent` without reading native unions.
Capture the affected registration while the guard is live. Then
[acknowledge every retrieved event](https://man7.org/linux/man-pages/man3/ibv_get_async_event.3.html)
exactly once by consuming or dropping the guard before waking a task
that could destroy the object. Do not
route by a saved raw address after acknowledgement: it could already refer
to a new registration.

- QP fatal, request and access errors stop admission and initiate forced
  retirement for that QP while healthy CQs continue to drain.
- A dedicated CQ error removes only its FD route. A shared CQ error fails
  its driver. Neither path relies on missing flushes from an unusable CQ.
- Device fatal and unrecoverable event-read errors wake and fail all drivers
  on the context. Informational events are acknowledged without closing QPs.

Acknowledgement is not proof that DMA has stopped. Unresolved resources
follow the [quarantine policy](teardown.md#driver-loss-or-unusable-cq).

## Multithreaded execution

All modes use thread-safe shared state. Driver handles and QP handles are
`Send + Sync`. Operation futures, tickets and built-in buffer leases are
`Send` so a task can submit on one worker and resume on another. A ticket
still has one consumer. The Tokio driver future is `Send` and has exclusive
responsibility for draining its CQs; it does not need to be `Sync`.

Use the same [spawn and supervision pattern](README.md#using-the-core-directly)
for every mode. Only the completion mode changes:

```rust
let (handle, driver) = RdmaDriver::builder()
    .reactor(TokioReactor)
    .completion_mode(CompletionMode::BusyPoll)
    .build(ctx)?;
let mut progress = tokio::spawn(driver.run());
// Supervise `progress` alongside application work as in the startup example.
```

An fd driver parks when idle. A busy-poll driver remains runnable even when
idle, so the application may place it on a dedicated core instead. Pinning is
a scheduling choice, not a correctness requirement. V3 cannot rely on the
submitter, completion dispatcher and lease return running on the same worker.
Synchronize posting with shutdown and publish results before waking remote
tasks. Never hold a posting lock across `.await`.

## Connection termination

**Decision: use [Quinn-style closure notification](https://docs.rs/quinn/latest/quinn/struct.Connection.html#method.closed).**
The driver can keep serving healthy QPs after one connection fails. Monitor
each session independently rather than racing every operation against failure.

| API | Meaning |
|---|---|
| `qp.closed().await -> CloseReason` | Wait for the first confirmed terminal reason, or return it immediately if already known. |
| `qp.close_reason() -> Option<CloseReason>` | Inspect the same reason without waiting or consuming it. |
| `qp.retired().await -> Result<()>` | Wait for local WR retirement and any required responder drain. Does not collect results or reclaim grants. |
| `qp.cm_failed() -> bool` | Inspect CM failure independently of the first reason. Check after successful retirement for the final local outcome, including a failed reciprocal disconnect. |

None of these methods initiates shutdown. `request_close()` requests
graceful shutdown without waiting. Store the first terminal reason in shared
QP state and distinguish normal local close, local abort, peer disconnect,
QP failure, CQ failure, device failure and driver exit. A graceful close
request alone is not terminal. An operation error alone need not close the QP.
An unexplained flush on either CQ closes admission in both directions
before dispatch wakes the ticket holder. `close_reason()` can still be
`None` during the bounded wait for CM.
Conversely, an observed reason does not mean the receive inbox is empty.
Continue consuming `recv()` or `receives()` to drain successful messages.

On termination, stop admission and publish the reason before waking all
observers, without waiting for DMA reclamation. Each waiter registers and
rechecks the state to avoid missing a concurrent close. Dropping a waiter
does not cancel the QP or other waiters. This needs no extra task or CQ
polling in any completion mode.

Apply the [fault scope](resources.md#error-scope) to every affected QP.
For example, a failed shared CQ closes all its QPs but not those on
independent CQs. Closure is **not** proof that buffers are safe to reuse.

## Driver supervision

Monitor `driver.run()` concurrently with application work. A driver error,
task panic, cancellation or unexpected clean exit must be observable without
waiting for a pending buffer operation. In Tokio, select on `&mut progress`
so application completion leaves the join handle available for shutdown.
If the driver exits first, stop dependent work. Dropping an inline future
detaches its posted WRs; separately spawned tasks need explicit cancellation.

The driver join reports driver-wide termination. Use [connection termination](#connection-termination)
for scoped faults and [operation results](operations.md#public-contract)
for individual completions.

## Shutdown and failure

1. Stop accepting application work and call `handle.shutdown()`. This
   signals the driver; it does not mean DMA has stopped.
2. The driver stops admission, [closes its QPs and drains both queues](teardown.md#controlled-shutdown),
   including requests whose futures were dropped. If the application deadline
   expires, [call `handle.abort()`](teardown.md#shutdown-api) to escalate.
   Do not call `progress.abort()`: that cancels the driver task itself.
3. After escalation the driver [bounds its final drain](teardown.md#controlled-shutdown).
   Await the join handle before stopping the runtime. Check both the runtime
   join result and the driver's own result. Aborting the task is not a
   substitute for draining it.

Apply [error scope](resources.md#error-scope) to reject new submissions and
wake affected waiters. Never release a buffer while hardware may still
access it. [Cleanup after driver loss](teardown.md#driver-loss-or-unusable-cq)
cannot rely on the aborted task running again.

## Future extensions

A specialized thread-local implementation would need measurements showing
that synchronization is a bottleneck. A manual polling adapter for a custom
executor would need exclusive ownership of progress instead of `run()`.
Neither is required by the initial explicit-spawn API.
