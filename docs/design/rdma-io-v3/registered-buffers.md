# Registered buffers and zero-copy I/O

[v3 overview](README.md) | [Operation lifecycle](operations.md)

## Buffer capabilities

Follow [Compio's distinction between readable and writable buffers](https://docs.rs/compio-buf/latest/compio_buf/).
Seal the traits initially: only the library can guarantee stable storage,
valid registration and exclusive access for the duration of DMA.

| Trait | Used by | Contract |
|---|---|---|
| `RdmaBuf` | SEND, WRITE | Readable, initialized payload of `len()` bytes |
| `RdmaBufMut: RdmaBuf` | RECV, READ | Exclusive destination with a bounded writable `capacity()` |

Keep payload length separate from capacity. SEND and WRITE use the payload
length. READ fills the selected writable range. A successful message receive
sets the payload length to the completion's byte count. Neither a failed
operation nor a remote-write doorbell marks new bytes initialized. Safe slice
access never exposes uninitialized storage. Registration keys and protection
domain checks stay internal.

## Fixed buffers

Like io_uring fixed buffers, a `RegisteredBufPool` amortizes registration
over many operations. Register a memory region in a protection domain once
and divide it into non-overlapping slots. Each slot has a stable address and
shares the registration's local key. Applications can also register an owned
allocation directly, building on [`reg_mr_owned`](../../../rdma-io/src/pd.rs).

```rust
let pool = RegisteredBufPool::new(&pd, PoolConfig {
    buffer_size: 4096,
    buffer_count: 1024,
})?;

let mut buf = pool.acquire().await?;
let n = encode_message(&message, buf.as_mut_slice())?;
let (result, sent) = qp.send(buf.slice(..n)).await;
let buf = sent.into_inner(); // Recover the original lease, even on error.
result?;
drop(buf); // Return the slot to its pool.
```

`acquire().await` waits for capacity; `try_acquire()` never blocks. A
`RegisteredBuf` is an exclusive lease that keeps the registration alive.
The application borrows its bytes to encode directly into registered memory.
Initially the pool provides initialized storage for `as_mut_slice()`. The
encoder selects the written prefix with `slice(..n)`, which moves the lease
into a checked `RegisteredSlice` without copying. `into_inner()` consumes
the view; it cannot leave an alias behind.
Submission transfers ownership to the driver, preventing application access
while the NIC uses the slot. READ and WRITE follow the same rules.

The slot index identifies storage, not an operation. Reusing a buffer does
not reuse a live `wr_id`. Dropping the pool handle cannot invalidate leases
held by the application or driver.

## Provided receive buffers

Choose one receive policy per QP: supply each buffer with `recv_into(buf)`,
or configure a plain SEND/RECV message pool and call `recv()`. Do not mix
them on one receive queue: the next incoming message consumes a posted WR,
not a particular application future. [Ring transports](transport-migration.md)
use explicit receives for their setup token and subsequent doorbells, not
the message pool. A doorbell lease and the ring bytes it announces have
independent lifetimes.

With a pool, the driver pre-posts leases up to the receive budget. Each
successful completion identifies a lease and its received length. The driver
queues a `ReceivedBuf` exposing only those bytes. The application can parse
in place or forward the lease to a compatible QP:

```rust
// Echo without a payload copy.
let msg = qp.recv().await?;
let (result, msg) = qp.send(msg).await;
result?;
drop(msg); // The driver can now repost the original slot.
```

```text
free -> posted receive -> completed message -> application -> free
                                                   |
                                                   +-> in-flight send -> free
```

Holding messages reduces available receive capacity. Returning a lease
notifies the driver to replenish the queue; it never reposts a slot still
held by a user or an in-flight operation. Keep enough independent send
capacity that pre-posted receives cannot exhaust all writable buffers.

## Receive stream

`qp.receives()` exposes the configured message pool as a
`Stream<Item = Result<ReceivedBuf>>`, analogous to
[Compio's multishot stream](https://docs.rs/compio-runtime/latest/compio_runtime/struct.SubmitMultiStream.html).
It is a view over the same queue as `recv()`, not a second set of posted
receives or a new consumer of the hardware CQ.

```rust
let mut incoming = qp.receives();
while let Some(message) = incoming.next().await {
    let message = message?;
    process(&message);
} // Each lease returns to the pool when dropped.
```

The driver maintains multiple ordinary receive WRs, one per posted lease.
Deliver each message once in receive order. Dropping the stream stops
waiting without discarding queued messages. Report a terminal error once
before ending the stream; a clean close ends it after queued messages drain.

## Copy boundaries

In both completion modes this removes [stream staging copies](../DataPathCopies.md)
when applications produce or consume bytes in place. Data already in
unregistered memory still needs registration or a copy. This is a claim
about application payload copies, not provider internals or throughput.
See [buffer extensions](open-questions.md#buffer-extensions) before adding
split leases or native scatter/gather.
