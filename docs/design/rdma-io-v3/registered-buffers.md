# Registered buffers and zero-copy I/O

[v3 overview](README.md) | [Operation lifecycle](operations.md)

## Buffer capabilities

Follow [Compio's distinction between readable and writable buffers](https://docs.rs/compio-buf/latest/compio_buf/).
Seal the traits initially: only the library can guarantee stable storage,
valid registration and exclusive access for the duration of DMA.

| Trait | Used by | Contract |
|---|---|---|
| `RdmaBuf` | SEND, WRITE | Readable, initialized payload of `len()` bytes |
| `RdmaBufMut: RdmaBuf` | RECV, READ, CAS, FAA | Exclusive destination with a bounded writable `capacity()` |

Keep payload length separate from capacity. SEND and WRITE use the payload
length. READ fills the selected writable range. [CAS and FAA](operations.md#remote-atomics)
write one aligned eight-byte word. A successful message receive
sets the payload length to the completion's byte count. Neither a failed
operation nor a remote-write doorbell marks new bytes initialized. Safe slice
access never exposes uninitialized storage. Registration keys and protection
domain checks stay internal.

## Fixed buffers

Like io_uring fixed buffers, a `RegisteredBufPool` amortizes registration
over many operations. Register a memory region in a protection domain once
and divide it into non-overlapping slots. Each slot has a stable address and
shares the registration's local key. Applications can also register a
nonempty `Vec<u8>` with `RegisteredBuf::register(&pd, bytes)`. This moves
the allocation without copying. The vector's length, not its spare capacity,
becomes both the payload length and the writable capacity. Both paths use
[`reg_mr_owned`](../../../rdma-io/src/pd.rs) with local write access only.

```rust
use rdma_io::v3::{PoolConfig, RdmaBufMut, RegisteredBufPool};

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

`acquire().await` takes a free slot or waits on a `futures` one-shot channel.
Returning a lease hands it directly to the oldest waiter. Cancelling that
waiter returns the lease to the pool even after handoff. `try_acquire()`
returns `Error::WouldBlock` if the pool is exhausted or the free list is
locked. `available()` reports a snapshot of free slots.

A `RegisteredBuf` is an exclusive lease that keeps the registration alive.
The application borrows its bytes to encode directly into registered memory.
Pool storage is zeroed once, **not cleared on reuse**. A new lease starts
with an empty payload. `as_mut_slice()` exposes the full writable capacity;
use `set_len(n)` to publish the written prefix or `slice(..n)` to move the
lease into a `RegisteredSlice` without copying. Slice bounds are checked
against capacity like ordinary Rust indexing. The whole selected range is
initially the view's payload. `into_inner()` recovers the original lease
with its previous payload length and any byte edits.
Submission transfers ownership to the driver, preventing application access
while the NIC uses the slot. READ and WRITE follow the same rules.

The [slot allocator](../../../rdma-io/src/v3/buf/slots.rs) manages only
indices and waiters. The [buffer pool](../../../rdma-io/src/v3/buf/pool.rs)
pairs each exclusive slot with its shared memory registration. Dropping the
pool handle cannot invalidate leases held by the application or driver.
The slot index identifies storage, not an operation. Reusing a buffer does
not reuse a live `wr_id`.

## Variable-size local ranges

`RegisteredBufRanges::new(pd, capacity)` allocates one local registration.
`try_acquire(start..end)` returns an empty `RegisteredBuf` bounded by
that range, or `WouldBlock` if a live lease overlaps it. Leases may be
released in any order. Empty ranges can represent padding without an SGE.
The [read ring](transport-migration.md#read-ring-stream) gathers directly
into these ranges at the peer's offsets. A peer head advance frees remote
bytes but cannot release a local lease still held by a WRITE.

The [rrsocket sender](rrsocket.md#rrsocket-stream-and-progress) instead
uses a private `RegisteredBufRing` because it posts contiguous bytes and
collects DATA in FIFO order. Its single owner checks the tail and free
space on acquisition, without a per-lease mutex or a scan of live ranges.
Only a lease from that registration can advance the head on completion
or rewind the tail on confirmed rejection. A wrapped WRITE returns its
two leases in forward order on completion and reverse order on rejection.
Dropping a lease does not restore space: an uncertain post must not make
its bytes available to another WRITE.

## Copy-only shared buffers

`SharedRegisteredMemory::register(pd, capacity)` allocates a zeroed
`Vec<u8>` and registers its initialized length. Unlike a local lease, this
buffer has no slice API. `qp.publish_shared(memory)` consumes the owner
and gives the peer write access through the receipt's descriptor. Both
before and after publication, local reads copy directly into private bytes.
The library retains the original allocation through [retirement and deregistration](teardown.md#safe-public-reclamation).
See the [Linux-specific limitations](ring-streams.md#receive-copy-boundary)
before using this with a new provider.

## Provided receive buffers

Choose one receive policy per QP: supply each buffer with `recv_into(buf)`,
or configure a plain SEND/RECV message pool and call `recv()`. Do not mix
them on one receive queue: the next incoming message consumes a posted WR,
not a particular application future. The [SEND/RECV byte stream](transport-migration.md#sendrecv-stream)
owns explicit receives so that it can stop data reposts at peer FIN and
[ensure receive capacity for DRAINED](stream-shutdown.md#sendrecv-receive-barrier).
[Ring transports](transport-migration.md)
use explicit receives for their setup token and subsequent doorbells, not
the message pool. A doorbell lease and the ring bytes it announces have
independent lifetimes. Unlike a `ReceivedBuf`, the remotely writable ring
never exposes payload references. Both ring streams [copy out](ring-streams.md#receive-copy-boundary)
directly into private destination buffers.

Set `ConnectionOptions::receive_pool` and pass the options to
`listener.accept_with(options)` on the server or
`handle.connect_with(addr, options)` on the client. The choice is local; the two
endpoints need not use the same policy. `recv_into` and
explicit `op::Recv` submissions on a managed QP return `Error::InvalidArg`
with the original buffer. `recv()` on an explicit QP also returns
`Error::InvalidArg`.

The [driver](../../../rdma-io/src/v3/receive.rs) preposts up to the smaller
of `buffer_count` and the receive queue depth before the handshake. Each
successful message occupies one slot until its lease is dropped. A
`ReceivedBuf` implements `RdmaBuf`, not `RdmaBufMut`: only the received
payload is readable. `imm()` preserves optional raw immediate bits. A
remote-write doorbell cannot be delivered as a message.

```rust
use rdma_io::v3::{ConnectionOptions, PoolConfig, QueueDepths};

let options = ConnectionOptions::default()
    .depths(QueueDepths { send: 16, recv: 32 })
    .receive_pool(PoolConfig {
        buffer_size: 4096,
        buffer_count: 32,
    });
let qp = listener.accept_with(options).await?;
// Echo without a payload copy. The client must have receive capacity.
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
held by a user or an in-flight operation. Do not have both peers forward
every slot simultaneously: [both can run out of receive capacity](open-questions.md)
while waiting for SEND completion. There is no implicit copy fallback or
reserved forwarding capacity.

For symmetric forwarding, the application or transport must ensure a
matching receive is posted at the peer. The [tiny-pool test](../../../rdma-io-tests/tests/safe_api_tests/connections.rs)
exchanges one message each way before echoing both simultaneously:

- With **two slots**, each peer forwards one lease in place and leaves
  the second receive posted for the reply.
- With **one slot**, each peer copies into its own registered send buffer,
  releases its only lease and lets the shared driver repost both receives
  before sending. Merely copying without releasing the lease does not help.

The test explicitly polls one common driver before resuming the senders.
Dropping a lease wakes its driver; it does **not** guarantee a receive is
already posted. Independently driven peers need their own readiness or
credit protocol. A scheduler yield alone is not such a protocol.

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
Each message is delivered once in receive order. Cancelling a wait does
not reserve the next message for that waiter, even if the stream stays
alive. A stream reports a terminal error once before ending; graceful
local close ends it after queued messages drain.

## Copy boundaries

In all completion modes this removes [stream staging copies](../rdma-transport-comparison.md#what-a-ring-does-and-does-not-save)
when applications produce or consume bytes in place. Data already in
unregistered memory still needs registration or a copy. This is a claim
about application payload copies, not provider internals or throughput.
See [buffer extensions](open-questions.md#buffer-extensions) before adding
split leases or native scatter/gather.
