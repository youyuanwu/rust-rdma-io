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

| Work | Who runs it |
|---|---|
| Submission | Application tasks call verbs directly from `try_submit` or when polling `submit` with available capacity. No submission worker or software handoff queue. |
| Completions | The driver drains CQs, routes batches, completes operations, wakes waiters and releases capacity. |
| Device events | The same driver consumes and acknowledges asynchronous device events and routes faults to affected QPs. |
| Maintenance | The same driver reposts returned receive leases, reclaims detached buffers and drains closing QPs. |

Per-QP dispatchers are state machines inside the driver, not separately
spawned tasks. In fd mode the driver waits on readiness across its QPs
**and** control notifications. New QPs, returned leases and shutdown must
wake it even when no CQ fires. In busy-poll mode each bounded turn checks
control work and yields to the runtime so application tasks can run.

## FD readiness and runtime adapters

Abstract **fd registration and readiness**, not the whole runtime. The
application still owns task spawning, timers and thread placement. The
reactor tells the driver when a descriptor may be readable; the RDMA code
owns event retrieval, acknowledgement and CQ arming.

Reactor selection is independent of [completion mode](completion-modes.md).
Busy-poll bypasses the reactor for data completions, not for connection
management (CM) or asynchronous device events.

| Event source | `Fd` | `BusyPoll` |
|---|---|---|
| Completion channel | Register fd and wait for CQ notifications | Poll CQs directly; no completion fd |
| CM event channel | Register fd for connect, accept and disconnect | Same as `Fd` |
| Device context (`ibv_context::async_fd`) | Register fd for asynchronous device, CQ and QP events | Same as `Fd` |

Generalize [`CqNotifier`](../../../rdma-io/src/async_cq.rs) for all three sources.
Today [`AsyncEventChannel`](../../../rdma-io/src/async_cm.rs) uses Tokio's
`AsyncFd` directly. In v3, a `Reactor` registers a borrowed nonblocking fd
and returns an `FdNotifier` that the driver polls with a standard Rust
`Context`. The channel retains its fd; the adapter owns its registration
and any duplicate descriptor, never the original.

Readiness is a hint, not an event count. The notifier must let the consumer
clear stale readiness after `WouldBlock` without losing a concurrent wakeup.
Drain completion-channel events before parking. A CM consumer may return
one event at a time, so it must preserve readiness for queued events.

Keep the engine and reactor contract under `async`. Initially provide only
`TokioReactor` under `tokio`, building on
[`TokioCqNotifier`](../../../rdma-io/src/tokio_notifier.rs). A future Compio
adapter should require no changes to QP operations or buffer ownership.

## Device event handling

**Decision B: integrate device events into `driver.run()`.** No additional
task is required. Assign one event consumer per device context. If several
drivers share a context, one driver dispatches events to all affected
drivers and must remain responsible until the last user closes or ownership
is handed off.

In fd mode, device readiness wakes the driver independently of CQ and CM
notifications. In busy-poll mode, check reactor readiness between bounded
CQ sweeps, even under continuous load. On readiness, drain the nonblocking
descriptor with `ibv_get_async_event` until `WouldBlock`. If the work budget
expires first, retain readiness and resume on the next turn.

Route `IBV_EVENT_QP_FATAL` to the affected QP, `IBV_EVENT_CQ_ERR` to every
QP using that CQ, and `IBV_EVENT_DEVICE_FATAL` to all users of the context.
Record the affected resources and [acknowledge every retrieved event](https://man7.org/linux/man-pages/man3/ibv_get_async_event.3.html)
exactly once before destroying them. Apply the [failure policy](resources.md#error-scope);
acknowledgement alone does not establish that DMA has stopped.

## Multithreaded execution

Both modes use thread-safe shared state. Driver handles and QP handles are
`Send + Sync`. Operation futures, tickets and built-in buffer leases are
`Send` so a task can submit on one worker and resume on another. A ticket
still has one consumer. The Tokio driver future is `Send` and has exclusive
responsibility for draining its CQs; it does not need to be `Sync`.

Use the same [spawn and supervision pattern](README.md#using-the-core-directly)
for either mode. Only the completion mode changes:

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
a scheduling choice, not a correctness requirement. Unlike the existing
[`ConnSlot`](../../../rdma-io/src/conn_slot.rs) path, v3 cannot rely on the
submitter, completion dispatcher and lease return running on the same worker.
Synchronize posting with shutdown and publish results before waking remote
tasks. Never hold a posting lock across `.await`.

## Connection termination

**Decision: use [Quinn-style closure notification](https://docs.rs/quinn/latest/quinn/struct.Connection.html#method.closed).**
The driver can keep serving healthy QPs after one connection fails. Monitor
each session independently rather than racing every operation against failure.

| API | Meaning |
|---|---|
| `qp.closed().await -> CloseReason` | Wait until the QP is no longer usable, or return immediately if already closed. |
| `qp.close_reason() -> Option<CloseReason>` | Inspect the same reason without waiting or consuming it. |

Neither method initiates shutdown. Store the first terminal reason in shared
QP state and distinguish normal local close, local abort, peer disconnect,
QP failure, CQ failure, device failure and driver exit. A graceful close
request alone is not terminal. An operation error alone need not close the QP.

On termination, stop admission and publish the reason before waking all
observers, without waiting for DMA reclamation. Each waiter registers and
rechecks the state to avoid missing a concurrent close. Dropping a waiter
does not cancel the QP or other waiters. This needs no extra task or CQ
polling in either completion mode.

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
3. Await the join handle before stopping the runtime. Check both the runtime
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
