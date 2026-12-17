# Operation ownership

[v3 overview](README.md) | [Submission contract](operations.md#typed-submission)

**Decision: Option A, a shared operation cell.** Each admitted operation
has one `Arc`-backed cell containing its inputs, completion state and waker.
The typed ticket has the exclusive right to collect the result. The driver
registry holds a separate strong reference so dropping the ticket cannot
free a buffer that the NIC may still access.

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
- On [driver drop](https://docs.rs/compio-driver/0.12.5/src/compio_driver/sys/driver/iour/mod.rs.html#492-522),
  Compio drains completed entries and closes the ring before releasing its
  remaining in-flight keys. Closing an RDMA notification fd is **not** an
  equivalent teardown mechanism.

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
