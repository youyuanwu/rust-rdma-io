# Operation ownership

[v3 overview](README.md) | [Submission contract](operations.md#typed-submission)

**Decision: Option A, a shared operation cell.** Each admitted operation
has one `Arc`-backed cell containing its inputs, completion state and waker.
The typed ticket has the exclusive right to collect the result. The driver
registry holds a separate strong reference so dropping the ticket cannot
free a buffer that the NIC may still access.

**Synchronization: a per-operation `std::sync::Mutex`.** The
[cell and ticket](../../../rdma-io/src/v3/submitted.rs) store either a
pending optional waker, a ready result or the collected state, following
[Compio's result and waker storage](https://docs.rs/compio-driver/0.12.5/src/compio_driver/key.rs.html#305-336).
Checking readiness and registering the latest waker under one lock prevents
a concurrent completion from slipping between them. Release the lock before
waking a task, dropping a replaced waker or interpreting a typed result.
Never hold it across verbs calls or `.await`.

## Cell lifecycle

Before admission, the application future owns the operation and buffer.
[Waiting for capacity](resources.md#backpressure) does not allocate an
operation cell or transfer the payload to the driver.

1. **Post.** Publish the registry reference before calling verbs. Use a
   slot index and generation in `wr_id`, not a pointer. A confirmed posting
   failure removes the entry and returns the unposted operation.
2. **Complete.** Publish the result in the synchronized cell before waking
   the waiter. Release the registry reference only once both posting and
   completion have resolved, including when completion races the post.
3. **Collect or detach.** A live ticket takes the result and buffer once.
   Dropping it detaches the waiter. If the ticket is already gone when
   completion arrives, the driver reclaims the resources instead.

The routing slot can be reused while a completed ticket still holds its
cell. The [operation budget](resources.md) continues to count that cell
until collection or abandonment, bounding uncollected results.

## Routing and the posting race

The [registry](../../../rdma-io/src/v3/registry.rs) has separate bounded
send and receive tables per QP. Each `wr_id` encodes the CQ direction in
the low bit, a slot index in the next bits and a generation in the rest.
Use the smallest index width that fits the queue. Never wrap a generation:
permanently retire a slot if its ID space is exhausted. Dispatch checks the
QP number, source CQ direction and full ID before changing an entry.

Registration installs a type-erased reference to the cell and gives the
poster a private token containing the typed ticket. No table lock spans the
verbs call. Whichever side arrives second resolves the entry:

| First event | Second event | Outcome |
|---|---|---|
| Post accepted | Matching CQE | The driver retires the route and completes the ticket. |
| Matching CQE | Post accepted | The poster retires the route and publishes the saved result before returning the ticket. |
| Confirmed post rejection | No CQE expected | Retire the route and return the original operation. |
| Unconfirmed acceptance | Matching CQE | Retire the detached route. Without a CQE, quarantine the input at driver shutdown. |
| Matching CQE | Post rejection | Report a contradictory result as a fault; do not return the operation for retry. |

Publish results and wake tasks **outside** the table lock. An unexpected
registry drop retains unresolved cell references rather than recycling
their buffers. This last resort does not replace the driver's responsibility
to preserve the QP and other dependencies during [teardown](teardown.md).

## What Compio does

- [`Submit`](https://docs.rs/compio-runtime/0.12.6/src/compio_runtime/future/future.rs.html#64-82)
  starts with the operation. [Polling it](https://docs.rs/compio-runtime/0.12.6/src/compio_runtime/future/future.rs.html#127-165)
  pushes to the thread-local proactor and keeps a typed key if pending.
  Dropping the submitted future requests cancellation; it does not prove
  the underlying operation stopped.
- [`Proactor::push_with_extra`](https://docs.rs/compio-driver/0.12.5/src/compio_driver/lib.rs.html#260-273)
  gives the backend a type-erased clone of the
  [reference-counted key](https://docs.rs/compio-driver/0.12.5/src/compio_driver/key.rs.html#100-115).
  The [io_uring backend](https://docs.rs/compio-driver/0.12.5/src/compio_driver/sys/driver/iour/mod.rs.html#343-380)
  can stage entries in the submission ring. Pushing an entry is distinct
  from flushing it to the kernel.
- On [driver shutdown](https://github.com/compio-rs/compio/blob/8877a044ddbfe6571ac8314dd3df14a6e09fc8e2/compio-driver/src/sys/driver/mod.rs#L56-L101),
  upstream Compio reaps completed entries, requests cancellation, drains
  until a deadline and rechecks. It deliberately retains unresolved keys.
  Do not rely on the older 0.12.5 assumption that ring closure alone is a
  sufficient barrier.

Borrow the separation of **result ownership** from **in-flight lifetime**,
not Compio's thread-local reference counting. In v3, `try_submit` succeeds
only after verbs accepts the WR. The separate driver task reaps completions.

This design trades one allocation and atomic reference counting per operation
for independent ticket and registry lifetimes. Revisit preallocated inline
slots (Option B) only if measurements justify the extra synchronization
around slot reuse.

## Driver loss

Follow Compio's lifetime rule: the backend must stop accessing memory
before its in-flight references are released. For v3 the normal proof
is a matching terminal completion for each local WR, not the last `Arc`
drop. [Provider research](teardown.md#why-destruction-alone-is-insufficient-evidence)
does not establish QP destruction alone as a portable substitute.

If the progress task disappears or completions are lost, the
[teardown guard](teardown.md#driver-loss-or-unusable-cq) retains unresolved
resources independently of the ticket. [Driver supervision](execution.md#driver-supervision)
reports failure even when an operation cannot resolve with its buffer.
