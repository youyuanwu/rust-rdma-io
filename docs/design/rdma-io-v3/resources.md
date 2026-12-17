# Resource limits and failures

[v3 overview](README.md) | [Operations](operations.md) | [Execution](execution.md)

## Capabilities and admission

Distinguish device capabilities from what a particular QP can use.
`qp.capabilities()` reports effective send/receive queue depths, scatter/gather
limits, inline capacity, outstanding READ limits and optional features such
as Type-2 windows and atomics. Use actual QP limits and negotiated connection
parameters, not just device maxima. Reject unsupported requirements during
setup; do not require optional features for unrelated operations.

## Backpressure

**Queue waiters, not operations.** Both submission paths first try to reserve
all required capacity and post directly on the calling thread. Reject
impossible requests immediately. On temporary exhaustion:

- `try_submit` returns `Full` with the unposted operation. It never registers
  a waiter, waits for the driver or polls a CQ to make room.
- `submit` keeps the operation and buffer in the application future. The
  capacity manager records only the waiter's waker and resource needs.
  Register, recheck capacity, then park if still blocked. On wake, retry
  admission without holding partial reservations.

Track each waiter independently so concurrent callers cannot overwrite one
another's wakers. Wake eligible waiters when capacity returns. Cancellation
removes the waiter; if it was already selected, notify another eligible
waiter so capacity cannot sit idle.

Unlike a staged io_uring submission, a posted RDMA request cannot be made
to free queue space by flushing submissions. The driver reaps completions.
Do not spin, retry provider errors as `Full` or introduce an overflow queue.

## Capacity lifetime

| Resource | Who accounts for it? | When can it be reused? |
|---|---|---|
| Registered slot | Buffer pool | Last lease released after DMA has stopped |
| Outstanding operation budget | Per-QP shared state | Result collected, or detached operation retired |
| Send or receive WR | QP | Corresponding completion reaped |
| Completion capacity | CQ owner across all attached QPs | Entry reaped; keep separate space for any queued delivery |
| Outstanding READ | QP | READ completes |

For example, an uncollected READ result still holds a buffer and counts
against the operation budget, but no longer occupies a hardware READ slot.
Keep send and receive budgets separate, including operation cells, so
pre-posted receives cannot exhaust send capacity. Reserve each QP's share
of a shared CQ at QP creation. A transport separately budgets peer credits, remote space
and headroom for protocol messages; these are not driver admission rules.

## Error scope

| Failure | Response |
|---|---|
| Invalid range, wrong protection domain or unsupported operation | Reject before posting; return the input to the caller. |
| Posting failure | Undo only unposted reservations. Preserve the provider error. |
| Failed completion | Preserve status and vendor error. Do not interpret success-only fields. Check whether the QP also failed. |
| Disconnect or QP failure | Stop new work on that QP, notify its waiters and drain outstanding work. Other healthy QPs keep running. |
| Unusable shared CQ, device loss or driver exit | Stop admission for all affected QPs and notify blocked callers, including capacity waiters. |

Reporting failure is not permission to release memory. Buffer-returning
operations must wait for safe reclamation. Do not automatically retry work
that may already have changed peer memory. See [terminal failure handling](open-questions.md#terminal-failure-and-cancellation).

## Observability

Expose a read-only `handle.stats()` snapshot per driver. Count submissions,
completions, errors, detachments, capacity stalls by resource, empty polls,
CQ events and wakeups. Report outstanding WRs separately from uncollected
results. Pools report available leases. These distinguish an idle peer from
an application holding buffers, without requiring per-operation logs.
