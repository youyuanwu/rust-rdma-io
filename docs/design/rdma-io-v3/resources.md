# Resource limits and failures

[v3 overview](README.md) | [Operations](operations.md) | [Execution](execution.md)

## Capabilities and admission

The internal [provider trait](../../../rdma-io/src/v3/provider.rs) handles
READ depth discovery, CQ capacity, READ completion validation and QP
transition verification. Selection is automatic and cached per verbs
context, not per host or device name. Only Linux IB/RoCE device `1414:0003`
selects MANA. Other devices, including the separate Ethernet function, use
standard verbs checks. If identification fails, v3 logs a warning and
retains those conservative checks. There is no application override.

Both providers use the same negotiated READ depth and CQ capacity rules.
MANA specializes only [omitted READ lengths](operations.md#one-sided-transfers)
and [acknowledged RESET](teardown.md#safe-public-reclamation). The driver
still owns admission, draining and reclamation.

On establishment the progress task queries `max_rd_atomic` before publishing
the connected QP. For an IB/RoCE CM connection **only** `EOPNOTSUPP` permits
falling back to `rdma_init_qp_attr` for RTS, with `IBV_QP_MAX_QP_RD_ATOMIC`
present in the returned mask. These are the [CM settings used for RTS](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/cma.c#L1307-L1324),
not the device maximum. Both paths cap outbound READs and atomics together at the same requested
initiator depth as v1 (`ConnParam::default()`, currently one). A negotiated
zero remains zero. Missing or failed discovery logs a warning and leaves READ and atomic initiation
disabled without disabling SEND, RECV or WRITE. No device query runs on the
submission path.

`prepared.capabilities()` and `qp.capabilities()` report the effective
send and receive capacities (the smaller of reserved queue depth and
operation budget), outbound `read_capacity` and immediate-data support
on this context. These are limits, not the number of slots currently free.
Both rings check queue sizes before preposting. `read_capacity` is zero
until establishment; the read ring checks it before publishing either key.

`atomic_initiator` requires an IB/RoCE device advertising atomics and nonzero
`read_capacity`. `atomic_responder` independently requires device support,
nonzero `max_dest_rd_atomic` and remote atomic access on the established QP.
Failure to query responder rights disables atomic exports, not unrelated I/O.

Future capability reporting should include scatter/gather
limits, inline capacity and optional features such
as Type-2 windows. Use actual QP limits and negotiated connection
parameters, not just device maxima. Reject unsupported requirements during
setup; do not require optional features for unrelated operations.

## Backpressure

**Queue waiters, not operations.** Both submission paths first try to reserve
all required capacity and post directly on the calling thread. Reject
impossible requests immediately. On temporary exhaustion:

- `try_submit` returns `Error::WouldBlock` with the unposted operation. It never registers
  a waiter, waits for the driver or polls a CQ to make room.
- `submit` keeps the operation and buffer in the application future. The
  capacity manager records only the waiter's waker and resource needs.
  Register, recheck capacity, then park if still blocked. On wake, retry
  admission without holding partial reservations.

Track each waiter independently so concurrent callers cannot overwrite one
another's wakers. Wake eligible waiters when capacity returns. Cancellation
removes the waiter; if it was already selected, notify another eligible
waiter so capacity cannot sit idle.

**Completed tickets are not temporary hardware saturation.** If completed,
uncollected tickets account for the entire operation budget in one direction,
both paths report `Error::UncollectedResults` and return the input. Wake
existing waiters to recheck this condition. The caller must collect or drop
a completed ticket before retrying; waiting for another CQE cannot help.

The [registry](../../../rdma-io/src/v3/registry.rs) checks all budgets and
installs a route or registers a `futures` one-shot waiter under the same
per-direction lock. READ, CAS and FAA each take a shared credit along with a send slot. A waiter
blocked on that credit does not prevent a SEND or WRITE from using a free
slot. A notification reserves nothing. Immediate admission
returns `Error::WouldBlock` on lock contention or temporary saturation.
Stopping admission wakes all waiters in that direction without discarding
outstanding work.

Unlike a staged io_uring submission, a posted RDMA request cannot be made
to free queue space by flushing submissions. The driver reaps completions.
Do not spin, retry provider errors as `Error::WouldBlock` or introduce an overflow queue.

## Capacity lifetime

| Resource | Who accounts for it? | When can it be reused? |
|---|---|---|
| Registered slot | Buffer pool | Last lease released after DMA has stopped |
| Outstanding operation budget | Per-QP shared state | Result collected, or detached operation retired |
| Send or receive WR | QP | Corresponding completion reaped |
| Completion capacity | CQ owner across all attached QPs | Within a QP after reaping; across QPs after retirement |
| Outstanding READ, CAS or FAA | QP | Operation completes |

For example, an uncollected READ result still holds a buffer and counts
against the operation budget, but no longer occupies a hardware READ slot.
An accepted ticket holds a weak reference to its table and its full `wr_id`.
Collecting or dropping it releases a retained result, or marks an active
request detached so its operation budget is released at completion. Reusing
the route cannot charge the old ticket to the new generation.

Keep send and receive budgets separate, including operation cells, so
pre-posted receives cannot exhaust send capacity. Reserve each QP's share
of a shared CQ at QP creation. See [shared FD sizing](completion-modes.md#sizing-shared-fd-queues)
for driver-wide admission limits. A transport separately budgets peer credits, remote space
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
