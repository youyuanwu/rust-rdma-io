# Completion modes

[v3 overview](README.md) | [Execution and thread placement](execution.md)

The operation engine posts verbs directly. A completion backend owns CQ
creation, notification and polling. Both modes ultimately call `ibv_poll_cq`;
the main difference is what they do when no work is ready.

Choose `CompletionMode::Fd` or `CompletionMode::BusyPoll` at
[driver construction](README.md), not per operation. In both modes the
application explicitly spawns `driver.run()` on its runtime. The mode
determines how CQs are created and attached to QPs. It does not change
result types, buffer ownership, cancellation or backpressure.

| | `Fd` (default) | `BusyPoll` |
|---|---|---|
| CQ ownership | Send/receive pair per QP | Send/receive pair shared by QPs on one driver |
| Empty CQ | Park on a completion-channel fd | Keep polling in bounded turns |
| Routing | QP known from the CQ | Route by `qp_num` first |
| Idle CPU | Sleeps | Occupies a polling core |
| Best fit | Bursty traffic, shared runtimes | Latency-sensitive services with cores to spare |

## One consumer per CQ

Each direction has one dispatcher consuming its completion source; individual
operation futures never poll it. The dispatcher handles all entries in each
batch through the same [operation table](operations.md). The existing
[`CompletionSource`](../../../rdma-io/src/completion_source.rs) illustrates
this separation, but v3 need not retain that type.

**Fd: arm and park.** Arm notifications, then drain the CQ. Park via the
[reactor adapter](execution.md#fd-readiness-and-runtime-adapters) only if
the drain found no completions. On fd readiness, drain
channel events to `WouldBlock`, account for acknowledgements, and repeat.
The fd signals that the CQ may have work; it does not carry the completion.
Checking after arming closes the race between the last empty poll and sleep.

**Busy-poll: shared CQ per driver.** Borrow the single-consumer pattern from
[`CoreDriver`](../../../rdma-io/src/core_driver.rs). One driver polls both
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
