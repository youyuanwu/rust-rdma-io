# Operation API and lifecycle

[v3 overview](README.md) | [Registered buffers](registered-buffers.md)

## Public contract

Operations take `&self`, so callers can keep multiple futures in flight on
one QP. `B` is an owned registered buffer, lease or bounded view, not an
arbitrary borrowed slice. Immediate operations also accept `()` for no payload.

**Decision: Option A, [Compio-style buffer results](https://docs.rs/compio-buf/latest/compio_buf/struct.BufResult.html).**
A buffer-taking operation resolves to `(Result<T>, B)`, including on a
confirmed posting failure or a failed work completion. There is no outer
driver error or optional buffer. If DMA may continue after a fault, the
operation can remain pending indefinitely. [QP closure](execution.md#connection-termination)
and [driver supervision](execution.md#driver-supervision) report termination
independently and let the application stop waiting.

| Operation | Awaited output | Meaning of success |
|---|---|---|
| `qp.send(buf)` | `(Result<()>, B)` | The local send completed. |
| `qp.recv_into(buf)` | `(Result<RecvEvent>, B)` | A message arrived or a remote write consumed the posted receive. |
| `qp.recv()` | `Result<ReceivedBuf>` | Take the next message from the provided receive pool. |
| `qp.read(buf, remote, offset)` | `(Result<()>, B)` | The local view contains the requested remote bytes. |
| `qp.write(buf, remote, offset)` | `(Result<()>, B)` | The local write completed, not necessarily peer application consumption. |
| `qp.compare_and_swap(buf, remote, offset, compare, swap)` | `(Result<u64>, B)` | Returns the previous value, replacing it only on equality. |
| `qp.fetch_and_add(buf, remote, offset, add)` | `(Result<u64>, B)` | Returns the previous value and adds modulo 2^64. |
| `qp.send_with_imm(buf, imm)` | `(Result<()>, B)` | SEND with a 32-bit immediate, including a control-only send. |
| `qp.write_with_imm(buf, remote, offset, imm)` | `(Result<()>, B)` | WRITE with a remote receive notification, including zero-byte padding. |
| `qp.bind_mw(region, range, access)` (provisional) | `Result<BoundWindow>` | A Type-2 window now grants the requested access to the range. |

## Immediate data

On InfiniBand/RoCE, pass a registered payload or `()` to post without an
SGE or dummy registration. The latter still checks remote write permission
and offset for WRITE_WITH_IMM. Both operations consume a peer receive WR;
plain RDMA WRITE does not. On iWARP the exact QP context determines rejection
before posting (`Error::InvalidArg`), regardless of other devices on the host.

```rust
let (sent, ()) = qp.send_with_imm((), credits).await;
sent?;
let ticket = qp.try_submit(op::Write::with_imm(buf, remote, offset, word))?;
let (written, buf) = ticket.await;
written?;
```

`op::Send::with_imm(buf, word)` is the corresponding typed SEND descriptor.
Distinguish events by successful completion opcode and flags, not by
length or a nonzero immediate:

```rust
enum RecvEvent {
    Message { len: usize, imm: Option<u32> }, // SEND or SEND_WITH_IMM
    RemoteWrite { len: usize, imm: u32 },     // RDMA_WRITE_WITH_IMM
}
```

Only `Message` describes bytes in the returned receive buffer. `RemoteWrite`
reports the transfer into a separately exposed region and leaves the
receive buffer's payload length unchanged. Use explicit receives for these
notifications. Managed receives accept SEND_WITH_IMM and expose its word
through `ReceivedBuf::imm()`, including `Some(0)`. The core passes through
the raw 32-bit immediate value without byte swapping. Its encoding
and meaning, including [ring padding](transport-migration.md#wire-contract),
belong to the protocol.

## One-sided transfers

`read` and `write` take a `RemoteRegion` and a byte offset. READ fills
the entire writable view and sets the payload length to capacity only on
a matching successful READ completion. The byte count must match the posted
length, except that [Linux MANA](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/providers/mana/cq.c#L105-L122)
only writes `byte_len` for receives. The driver clears that field between
uses of a batch slot. For MANA RoCE only, a zero count on a successful RC
READ means the full posted length. A nonzero mismatch is still an error. Use a slice
to request fewer bytes. Empty READ destinations are rejected: SIW uses the
first destination SGE even when none was supplied. WRITE uses only the
readable payload. Neither operation consumes a peer receive.

Both paths check advertised permissions and bounds before admission.
The peer must keep the [export](teardown.md#remote-access) valid for the
agreed access period. Descriptor checks cannot detect stale keys. Await a
successful READ before using its result or submitting dependent work.
An error does not guarantee that destination bytes are unchanged.

## Remote atomics

Publish a dedicated allocation with `RemoteAccess::Atomic` on a QP with
`atomic_responder` support. This grants CAS and FAA only. `ReadWrite` does
not grant atomics. Exchange the resulting descriptor through the application
protocol. The owner cannot access the bytes until [reclamation](teardown.md#remote-access).

```rust
let grant = server.export(10u64.to_ne_bytes().to_vec(), RemoteAccess::Atomic)?.publish()?;
let remote = grant.descriptor();
let buf = RegisteredBuf::register(client.pd(), vec![0; 8])?;
let (old, buf) = client.compare_and_swap(buf, remote, 0, 10, 42).await;
assert_eq!(old?, 10);
let (old, buf) = client.fetch_and_add(buf, remote, 0, 1).await;
assert_eq!(old?, 42);
```

Both operations require an atomic-capable IB/RoCE initiator and share
[READ credits](resources.md#capabilities-and-admission). The remote address
plus byte offset and the local destination must each be eight-byte aligned
and have at least eight bytes available. Only the first eight bytes of the
local view are written. Success requires the matching opcode and an eight-byte
completion, sets the payload length to eight and returns the original word
in native byte order. A CAS mismatch is a successful operation. Dropping a
ticket does not undo a remote update; do not blindly retry an uncertain FAA.

## Typed submission

Borrow the typed key idea from [Compio's driver](https://docs.rs/compio-driver/latest/compio_driver/).
The [operation descriptors](../../../rdma-io/src/v3/op.rs) are `op::Send<B>`,
`op::Recv<B>`, `op::Read<B>`, `op::Write<B>`, `op::CompareAndSwap<B>` and
`op::FetchAndAdd<B>`. All support `into_inner()`
to recover an unposted buffer.
Each operation owns its inputs and defines its output through a sealed
`Operation` trait. Only the library can construct the underlying work
requests and interpret their completions. The caller never supplies a raw
`wr_id`. Both APIs use the same admission rules. The caller posts directly
via `ibv_post_send` or `ibv_post_recv`, not through a driver submission queue:

| Entry point | When does it post? | What does the caller get? |
|---|---|---|
| `qp.submit(op).await` or `qp.read(...).await` | When polled and capacity is available | The operation's typed output, including any buffer |
| `qp.try_submit(op)` | Before returning success; never waits | A `Submitted<Op>` future or `PostError<Op>` |

`Submitted<Op>` gives one caller the right to collect a result. It can be ready
on its first poll. An immediate posting failure returns the operation without
leaving a ticket or reservation behind. `PostError::Rejected(error, op)`
returns the unposted input, including on `Error::WouldBlock`. A
`PostError::Fault(error)` closes the QP without returning an input that
may already have reached the NIC.

If only [uncollected results](resources.md#backpressure) prevent progress,
both paths report `Error::UncollectedResults` rather than waiting for the
caller to collect its own tickets. No work is posted on this error.

```rust
// Post the token receive before connecting, then await it after setup.
let pending = prepared_qp.try_submit(Recv::new(token_buf))?;
let qp = prepared_qp.establish().await?;
let (event, token_buf) = pending.await;
```

Creating futures or combining them with `join!` does not promise posting
order. Use sequential successful submissions to establish post order on one
queue. That is not a guarantee of peer consumption or ordering across QPs.
Stronger [ordering guarantees](open-questions.md#ordering-and-progress) need
separate assessment.

## Direct posting

The [internal submitter](../../../rdma-io/src/v3/post.rs) validates the
buffer's protection domain and 32-bit SGE length before admission. SEND
and WRITE use the selected payload; RECV and READ use the full writable view.
All operations except RECV use the send queue and request a completion. Each call
posts one WR. The [WR builders](../../../rdma-io/src/wr.rs) keep the SGEs
on the stack through the posting callback, use a null list and zero
entries for an empty range, and check `bad_wr` before the WR expires.
Only [rrsocket](rrsocket.md) requests two send SGEs for a local wrap.
Both ranges must belong to the QP's PD and their combined length must
fit the remote grant. One completion retires both leases. No
`.await` separates registry installation, the verbs call and confirmation.
The waiting path waits for admission and produces a ticket; the public
`submit` API also awaits that ticket.

When verbs returns an error and `bad_wr` identifies the sole WR, roll
back the route and preserve the provider error and operation. A missing
or mismatched `bad_wr` is not evidence of rejection: stop admission,
report a QP fault and keep an unconfirmed route for a matching CQE.
When only unconfirmed posts remain after flushing, driver shutdown
[reports failure and quarantines them](teardown.md#controlled-shutdown).
Never retry such a request or treat provider `ENOMEM` as queue saturation.

The [error helpers](../../../rdma-io/src/error.rs) distinguish calls that
return an errno directly (including posting and notification requests)
from calls that report failure through thread-local `errno`. CQ polling
returns a count or a negative status, not a guaranteed errno. Preserve that
status in the diagnostic rather than interpreting `-1` as `EPERM`.

## From submission to completion

1. **Admit.** Validate the protection domain, access flags, lengths and
   local/remote bounds. Check the [resource budgets](resources.md) before
   posting. Wait for capacity or return `Error::WouldBlock` according to the entry point.
2. **Post.** Coordinate competing posters and close on each QP. Before
   calling verbs, publish a bounded routing entry with a generation-tagged
   `wr_id` and retain the [operation resources](operation-ownership.md).
   A completion may [race the posting call](operation-ownership.md#routing-and-the-posting-race).
   Do not overwrite an early result, recycle the entry or destroy the QP
   while posting is unresolved.
   Signal every send-side WR initially. Roll back only confirmed unposted work.
3. **Dispatch.** The [completion backend](completion-modes.md) delivers a
   batch to the owning QP. Process every entry, matching direction and
   `wr_id`. Check completion status before interpreting the payload or byte
   count. Reject stale or unknown IDs as driver faults, never as completions
   of a newer request.
4. **Collect.** Release hardware queue capacity on completion. Store the
   result before waking the waiter. A future checks readiness and registers
   its waker under the same lock so an early completion cannot be missed.
   Keep the buffer and result until collected or abandoned, then release
   the operation budget.

## Cancellation and shutdown

| When the future is dropped | What happens |
|---|---|
| Before posting | Release the buffer and any reservation; no WR was submitted. |
| After posting | Detach the waiter. The driver retains the buffer and keeps draining completions. |
| After completion | Reclaim the uncollected result and buffer. |

To stop waiting without detaching, pass a mutable borrow of a pinned ticket
to the runtime timeout. On expiry the caller can still await the same WR:

```rust
let mut pending = std::pin::pin!(qp.try_submit(Write::new(buf, remote, 0))?);
match tokio::time::timeout(limit, pending.as_mut()).await {
    Ok(output) => output,
    Err(_) => pending.await, // Wait again; do not submit a second WRITE.
}
```

A timeout does not undo a WRITE. A detached `recv_into` can still consume a
message. By contrast, cancelling a pending `recv()` only removes a waiter
from the [provided-buffer queue](registered-buffers.md); it does not discard
a message or withdraw posted buffers.

Graceful close stops new application sends and drains accepted sends before
disconnecting. Keep receive and control progress active during this drain.
On forced teardown, stop admission and reposting, wake blocked submitters
and request QP error to flush pending work. Account for every accepted WR,
including failed and flushed completions, before retiring its routing entry.
Shared CQs must outlive all attached QPs. If a CQ fails, fail all affected
operations, but do not return, recycle or free their buffers until hardware
access has demonstrably stopped. See [shutdown and DMA reclamation](teardown.md)
for the distinction between a flush request and a completed drain.
