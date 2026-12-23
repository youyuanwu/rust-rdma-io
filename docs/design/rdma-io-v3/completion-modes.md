# Completion modes

[v3 overview](README.md) | [Execution and thread placement](execution.md)

The operation engine posts verbs directly. A completion backend owns CQ
creation, notification and polling. All modes call `ibv_poll_cq`; they
differ in which QPs share queues and what happens when no work is ready.

Choose a `CompletionMode` at [driver construction](README.md), not per
operation. In all modes the
application explicitly spawns `driver.run()` on its runtime. The mode
determines how CQs are created and attached to QPs. It does not change
result types, buffer ownership, cancellation or backpressure.

| | `Fd` (default) | `SharedFd` or `SharedFdSized(QueueDepths)` | `BusyPoll` |
|---|---|---|---|
| CQ ownership | Pair per QP | Pair per driver | Pair per driver |
| Empty CQ | Park on per-QP channel | Park on driver channel | Keep polling in bounded turns |
| CQ failure affects | One QP | All QPs on driver | All QPs on driver |
| Best fit | Independent connections | Batching across active connections | Dedicated polling core |

## Sizing shared FD queues

Use `.completion_mode(CompletionMode::SharedFd)` for a shared pair without
calculating depths. Each direction gets `min(4096, device.max_cqe)` entries.
The queues do not grow. With 4096 entries per direction, the preset can
admit 256 local QPs at the default 16 send and 16 receive slots each.

For explicit budgets, use `SharedFdSized` (previously `SharedFd(depths)`).
For example, to admit eight concurrent QPs with 16 send and 32 receive
entries each, configure the **sum** of their depths on the driver:

```rust
use rdma_io::v3::{CompletionMode, ConnectionOptions, QueueDepths, RdmaDriver, TokioReactor};

let (handle, driver) = RdmaDriver::builder()
    .reactor(TokioReactor)
    .completion_mode(CompletionMode::SharedFdSized(QueueDepths {
        send: 8 * 16,
        recv: 8 * 32,
    }))
    .build(ctx)?;
let progress = tokio::spawn(driver.run());
let options = ConnectionOptions::default().depths(QueueDepths { send: 16, recv: 32 });
let qp = handle.connect_with(addr, options).await?;
```

Build inside the reactor's runtime: either shared FD mode creates both CQs and
registers the channel at build time. Both budgets must be positive and
fit in `i32`. Provider rounding never increases these limits. Count every
local QP, including prepared connections and both ends of loopback if
they use the same driver. The setting does not change per-QP defaults.
If either reservation would exceed the available budget, setup returns
`Error::WouldBlock` rather than waiting or allocating another pair.
Capacity returns on retirement, not on a close request or ticket drop.
Use separate drivers or dedicated FD for independent CQ failure domains.

## One consumer per CQ

The internal [completion driver](../../../rdma-io/src/v3/completion.rs)
owns a send/receive CQ pair and its QP routes. One sweep polls receive and
then send, up to 64 entries each. It routes every entry by QP number and
source direction to the [operation table](operations.md), even if a previous
entry in the batch failed. Individual operation futures never poll a CQ.

Attaching a QP reserves its full send and receive queue depths against the
provider's CQ capacities. When a provider leaves `ibv_cq.cqe` at zero, use
the requested depth guaranteed by successful `ibv_create_cq` instead. Retirement
stops admission, then waits for both
directions to drain before releasing either reservation. A completion that
raced its posting call still occupies a slot; an uncollected ticket does not
occupy CQ capacity.

A stale ID stops admission for the identified QP in all modes. The driver
continues polling its usable queues for outstanding work, including flushes.
An unknown QP or CQ poll failure stops admission for the pair.
A failed CQ is not polled again, but
the other direction can continue draining. Sweeps return the first fault
after processing the batch and the other direction. Ordinary failed WRs
deliver their status to the owning ticket. Driver drop quarantines unresolved
QPs and their registrations rather than treating an empty poll as a drain.

**Dedicated and shared FD: arm and park.** The [FD backend](../../../rdma-io/src/v3/completion/fd.rs)
uses one private nonblocking completion channel per CQ pair. Each CQ keeps
the channel alive even if the driver drops before the QP. The
[reactor adapter](execution.md#fd-readiness-and-runtime-adapters) registers
the task waker while polling for channel events. Acknowledge each retrieved
event exactly once. Drain to `WouldBlock` or self-wake if the event budget
is exhausted.

Sweep both CQs before arming. If work is ready, dispatch one bounded batch
and poll again on the next driver turn without requesting notifications.
After an empty sweep, request a one-shot notification on each CQ that
has no request outstanding. Immediately sweep both queues again and park
only if the recheck is empty. While parked, poll only the notifier until
an event or forced recheck. In either shared FD mode a forced recheck for any attached
QP checks the shared pair, including software flushes after a QP state change.

The channel is shared, but notification requests are per CQ. Consuming an
event clears only that CQ's request, even if the associated completion was
already reaped. Neither polling a completion nor forcing a recheck consumes
a request. This avoids rearming an idle queue when only its peer fired,
which can [lose notifications on MANA](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/azure-mana-rocev2-small/2026-12-19/stream-apis.md#lost-cq-notifications-on-mana).

**Busy-poll: shared CQ per driver.** One driver polls both
CQs without arming notifications, routes batches by `qp_num` to each QP's
dispatcher and yields between bounded sweeps. Register the QP route before
its first post and retain it through the final flush. Application threads
may post concurrently but never drain the CQs, even under backpressure.

## Relationship to io_uring

`BusyPoll` resembles [`IORING_SETUP_IOPOLL`](https://man7.org/linux/man-pages/man2/io_uring_setup.2.html):
it polls for **completions** instead of waiting for an interrupt. It is not
`SQPOLL`, which uses a kernel thread to poll for **submissions**. Hardware
verbs providers already support userspace posting. A submission worker or
io_uring ring is not needed to provide these semantics.

## Future option: hybrid polling

`CompletionMode::Hybrid { spin_duration }` would poll briefly after activity,
then fall back to the fd path. Use notification-capable CQs from the start:

```text
poll -> work found: dispatch, reset spin budget
     -> empty, budget left: poll again
     -> empty, budget spent: arm -> recheck -> park only if still empty
```

This is a proposed RDMA policy, not a dependency on io_uring hybrid polling.
Measure idle CPU and tail latency before choosing a default spin budget.
