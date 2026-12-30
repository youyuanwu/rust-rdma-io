# Ring streams: ownership, progress and release

[v3 overview](README.md) | [Wire contract](transport-migration.md#wire-contract) | [Teardown](teardown.md#remote-access) | [Performance roadmap](performance.md)

The Linux [read ring](transport-migration.md#read-ring-stream) requires
coherent, untorn aligned words within an eight-byte READ concurrent with CPU
updates. The [copy-out boundary](#receive-copy-boundary) keeps remotely
writable bytes out of borrowed Rust payloads, even inside the library.

`ReadRingStream` implements the standard byte-stream traits directly in
`v3::stream`. It uses [ring I/O](../../../rdma-io/src/v3/stream/ring_io.rs)
and concrete range accounting without access to private driver state. The
[shutdown controls](stream-shutdown.md#ring-finish-barrier) add no work
requests during ordinary data transfer.

The shared module owns the connection state and coordinates retirement.
Its [setup](../../../rdma-io/src/v3/stream/ring_io/setup.rs) preposts receives
and exchanges tokens. The [send path](../../../rdma-io/src/v3/stream/ring_io/send.rs)
serializes posting and collects local completions. The
[receive path](../../../rdma-io/src/v3/stream/ring_io/receive.rs) drains the
FIFO in order, including deferred reposts, and publishes feedback. The
[shutdown barrier](../../../rdma-io/src/v3/stream/ring_io/shutdown.rs) tracks
peer markers separately from local tickets and checks the final disconnect.

The read ring uses [ordered completion lanes](operation-ownership.md#ordered-completion-lanes)
for WRITEs and notification RECVs. The send lane holds `send_pipeline`
entries; the receive lane holds `D` notifications, not the token. At defaults
these are 43/129 result slots, not additional QP or CQ reservations.

**The [read-ring fast path](#read-ring-fast-path) is fixed for performance.**
Tag 8 adds independent notification accounting without changing transfer
direction or pipelining. Solve memory safety within
those constraints. If a backend cannot do so, reject it rather than switch
to a different protocol.

## Available protocol helpers

[`rdma_io::v3::stream::ring`](../../../rdma-io/src/v3/stream/ring/mod.rs)
is independent of hardware and forbids unsafe code. It does not publish
memory, poll CQs or implement a second submission queue.

- The [wire codecs](../../../rdma-io/src/v3/stream/ring/wire.rs) check and
  encode the setup token. Reject the wrong receive event type before
  decoding a token. Descriptors describe ranges, not trusted capabilities.
- The [control layout](../../../rdma-io/src/v3/stream/ring/control.rs)
  defines the feedback words, READY location and FIN marker.
  The feedback sample excludes READY.
- [ReadWindow](../../../rdma-io/src/v3/stream/ring/read.rs) uses a
  [byte ledger](../../../rdma-io/src/v3/stream/ring/ledger.rs) for ordered
  spans and wrap. It tracks notification debt separately.
  It serializes each write through an exclusive borrow and a synchronous
  posting callback. Pass the requested prefix after applying the configured
  maximum message size. Retain each accepted ticket, including padding.
  Deliver peer advances to the window only after the callback returns.
- [ReceiveRing](../../../rdma-io/src/v3/stream/ring/receive.rs) stores only
  validated metadata. Call `reposted` after each replacement RECV succeeds.
  `read_into` supplies a checked offset and a private destination to the
  copier, not a reference to the ring. This is the protocol side of the
  [copy boundary](#receive-copy-boundary), not a live DMA copier.

## Three different lifetimes

| Resource | Reusable when | Not sufficient |
|---|---|---|
| Notification receive WR | Collect its terminal ticket and successfully post a replacement to restore capacity | Receiving a doorbell without reposting |
| Payload range | The reader has released it and all earlier ranges, and the sender has observed the updated head | Reposting the notification, or local WRITE completion |
| Entire exported allocation | All local copies have finished, earlier remote accesses have finished, future access is excluded and deregistration succeeds | All slots free, disconnect, timeout or key invalidation alone |

The first is local queue management. The second is a protocol agreement.
The third is a memory-safety obligation even if both queues are empty.

## Setup and receive budgets

1. Use a dedicated RC QP and PD. On each prepared QP, post an explicit
   token RECV **first**, then `D` explicit notification RECVs, all before
   connect/accept. This closes the interval in which a fast peer could
   write immediately after receiving our token. Keep notification keys in post order.
   Managed message pools do not accept remote-write notifications.
2. Check [effective QP limits](resources.md#capabilities-and-admission)
   before publication. Require immediate data on this connection and one
   outbound READ credit on both endpoints. Reject unsupported providers,
   including iWARP. Reserve at least one send WR and operation slot for
   control traffic beyond the data pipeline. Collect setup tickets before
   spending those slots on data.
3. Publish a dedicated remote-write ring and a separate remote-read control
   region initialized to zero (12 bytes). The QP registry retains
   both grants through retirement. Send exactly one 32-byte token in each
   direction. The caller [bounds setup](transport-migration.md#read-ring-stream),
   including the wait for the peer token, with its runtime's timeout.
   Both token operations race `qp.closed()` so a terminal fault cannot
   leave setup waiting for a quarantined operation to return its buffer.
4. Require an ordinary SEND of the exact token size, expected version and
   zero reserved bytes. Check address arithmetic, capacity up to 1 MiB
   (minimum two bytes), four-byte control alignment, disjoint
   address ranges and distinct keys.
   The read ring requires matching native byte order. Retain early
   notification results but do not interpret them before setup succeeds.

For transfers from A to B, B advertises the notification window
`W_ab` in its tag-8 token (default 128). A's local send pipeline `M_ab`
(default 43) is independent. Reserve 44 send and 130 receive entries per
default read ring, including the extra READ, token and FIN.

At B, reserve `D_b >= W_ab + 1` notification receives including FIN.
Apply the same rule with A and B exchanged. `1 + D` must fit the local
receive queue and operation budget. Feedback READs consume no peer receive WR.

## Ordered writes and wrap

Use one non-cloneable writer per direction. The stream posts data directly
through `try_submit`; concurrent callers must serialize access to the writer.
No second writer can reserve or post past a paused first writer. Read ring
retains its registered local send ring. Track local completion and remote
consumption independently, even when the rings have matching geometry.

Maintain a FIFO of unreturned records `(sequence, offset, span, kind)`.
Use the **peer's** capacity `C` and a tail initially zero. Data spans
`1..=65535` bytes. Padding sends a zero-byte WRITE
but occupies `C - tail` bytes in the FIFO. Each record consumes a peer
notification receive. Compute byte and queue requirements before posting,
including padding.

- Require `sum(spans) < C` so a full revolution cannot be mistaken for no progress.
- Keep the padding-plus-data reservation
  and head refresh on insufficient remote space. Cap the data prefix if
  padding plus the requested length could not fit even in a drained ring
  with the required gap and threshold. Exact-end data advances
  the tail to zero without padding. An empty stream write posts nothing.
- Publish a provisional record before calling verbs. Defer any peer
  advance covering it until posting resolves. Do not hold a shared state
  lock across verbs or `.await`. Commit on acceptance; roll back only a
  confirmed unposted record. Ambiguous posting or contradictory peer
  progress faults the connection.
- If padding posts but data blocks, keep the padding charged and the tail
  at zero. No application bytes were accepted. A retry or cancelled write
  must not duplicate padding, retain caller bytes or leave a reserved hole.
  `flush` collects accepted local work including padding; it is not a
  peer consumption acknowledgement.

## Receive ownership

Receive metadata starts with room for one local notification window
(`recv_pipeline`, 128 by default), or `C - 1` records if smaller. This
is a reservation, not an admission limit: the receiver can repost before
the application reads, so unread records can outnumber notifications.
The queue grows on demand, doubling up to `C - 1` records for one-byte
WRITEs. Growth can allocate under the stream lock; the queue retains its
high-water capacity for reuse. Neither the configured payload capacity
nor the advertised window changes.

Process explicit RECV results in order. A `RemoteWrite` must have the
expected 32-bit offset in the immediate word, a completion length of at most 65,535,
and a checked, nonoverlapping range within the local ring. Padding is
valid only at a nonzero tail and skips a suffix of at most 65,535 bytes.
The only plain SEND after setup is the one-byte FIN. Reject
all other events, invalid advances and budget violations; stop admission
and report a protocol error rather than skipping a hole in the stream.

```text
posted notification -> validated record -> unread / partially copied
                               |                     |
                            padding              last byte copied out
                               +------> released <---+
                                           |
                          contiguous prefix AND receive reposted
                                           |
                                 publish head
```

Repost the notification immediately, independently of application reads.
Keep each record until **both** repost and release have succeeded, and
advance only across the contiguous eligible prefix. Padding starts released
but cannot jump an earlier live record. Track a partial read by local
sequence number, offset and remaining length, never by a borrowed slice.
Release the record and wake progress after copying its last byte. Keeping
the destination buffer alive does not keep the ring slot occupied.

Example: `C = 16`, tail `12`, then a six-byte write. Queue padding
`(12, 4)` and data `(0, 6)`. If an older record is still held, neither
can be returned, even if the new payload is consumed first. Once the gap
closes, advance the head past all three records, including the older one.

### Receive metadata on MANA

Keep the smaller initial reservation for its memory savings. Reserving
`C - 1` records did not make all pages resident immediately, but repeated
pushes and pops eventually touched the entire allocation even with a
shallow backlog. The comparison measured process peak RSS (`VmHWM`) at
shutdown, not virtual reservation size or metadata alone.

With seven connections, two busy-poll workers per endpoint and 4 KiB
WRITEs, both endpoints used less peak RSS in all 32 alternating pairs.
These covered echo and TLS gRPC at 64 B/depth 32 and 64 KiB/depth 4,
each with 128 and 512 KiB rings, 2 s warmup and 10 s measurement. One
128 KiB large-echo pair spanned a harness restart. The original sample
was retained: cutoff and shutdown RSS are independent observations and
can differ in either direction.

For 64 KiB echo with a 512 KiB ring, throughput fell 12.5% between arm
medians in the first four pairs but rose 3.8% in eight more pairs with
the same binaries. Across all 12 pairs, median peak RSS fell by 21.16 MiB
on the client and 21.02 MiB on the server. Median throughput went from
42,705 to 42,120 echoes/s and median run p99 from 788 to 1,082 us.
Median within-pair changes were -4.05% and +5.17%, respectively. A local
replay of this aligned workload peaked at 64 records per receiver, below
the initial 128. It did not exercise growth. The timing variation remains
unexplained; these results do not establish performance parity.

## Read-ring fast path

Retain the existing [write admission and heartbeat](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/read_ring_transport.rs#L1372),
[proactive refresh](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/read_ring_transport.rs#L1498) and
[early doorbell repost](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/read_ring_transport.rs#L1680).
The 32-byte token advertises the writable payload ring and separate
read-only control region. One eight-byte READ samples the consumed head
and successful repost count, never the finish word or payloads.

1. Gather application bytes directly into the registered send ring. Use
   the cached peer head `H` and remote write tail `T` to compute
   `free = C - 1 - ((T + C - H) % C)` with widened arithmetic. Keep
   `min_free_threshold` bytes in reserve in addition to the one-byte gap.
   Account for wrap padding before committing a reservation.
2. Post a zero-length WRITE_WITH_IMM for padding when needed, then a
   WRITE_WITH_IMM for the data. Pipeline writes while cached space and
   queue budgets permit, **including while a head READ is outstanding**.
   Local completions free send-ring space, not peer bytes or notifications.
   Before posting either WRITE, require room for both records on wrap
   (one otherwise) within `W_ab`. The extra FIN receive is never budgeted
   for data.
3. Repost each doorbell on collection, independently of application reads.
   Increment the cumulative `u32` repost count only after a successful
   data or padding replacement. Publish the head only across the contiguous
   consumed prefix, including released padding. Send no credit messages.
4. Keep at most one eight-byte feedback READ outstanding. Refresh on byte or
   notification pressure (including padding). After a write, refresh
   proactively if at most one quarter of the notification budget remains
   (32 slots by default) or `remaining < 2 * data_len + min_free_threshold`.
   The writer can use the remaining budget while the READ is in flight.
5. Preserve the doorbell guard: if outstanding writes including padding,
   plus any outstanding READ, plus the worst-case three WRs exceed `M_ab`,
   defer data and post a head READ if none is outstanding. Keep physical
   SQ headroom for the heartbeat. Each READ completion wakes the blocked
   writer to retry at READ-completion cadence, without timer backoff.
   A heartbeat is a progress opportunity, not proof of a peer repost.

Validate the sampled head `h < C` and check `(h + C - H) % C` against
the ordered record spans. Zero means no byte advance. A nonzero distance
must end on a record boundary. Separately, the wrapping advance of the
repost count must not exceed accepted WRITEs minus observed reposts
modulo 2^32. Validate both before applying either: head returns only
bytes, reposts return only notification slots. Unread spans can outnumber
the slots, but each uses at least one ring byte. Check against the
current posted records, not just those present when the READ was issued:
later writes can overlap the refresh. Defer classification if the sample
covers a provisional post. Never use an uncompleted READ destination.

### Read-ring WRITE size

`ReadRingConfig::max_message_size` defaults to 4,096 bytes. This is a
per-WR limit, not an MTU. It lets one WRITE carry four coalesced 1 KiB
echoes without changing the 128 KiB ring, 43-entry default send pipeline or
head refresh rules. Set it to 1,500 to reproduce the previous limit.

On local RXE (2026-12-21, `bb43408`, [private librdmacm 66.0](../rsocket/README.md#connection-scaling-and-blocking-overhead)),
the following are median echoes/s with explicit limits on both endpoints.
One pinned Tokio worker per endpoint, 16 connections, depth four per
connection, 1 s warmup, 2 s measured, three repeats rotating limit order.

| Mode | Payload | 1,500 B | 2 KiB | 4 KiB | 8 KiB |
|---|---:|---:|---:|---:|---:|
| Busy | 64 B | 270,571 | 268,692 | 273,488 | 270,565.5 |
| Busy | 1 KiB | 218,429 | 238,154.5 | 242,747 | 243,008 |
| FD | 1 KiB | 176,469 | 191,352 | 204,483.5 | 202,874 |
| Busy | 4 KiB | 71,752 | 100,500 | 120,192 | 123,610 |
| Busy | 8 KiB | 15,946.5 | 52,677.5 | 62,235.5 | 67,313 |

At 1 KiB, 4 KiB gained 11.1% busy and 15.9% FD over 1,500 bytes;
doubling the limit again gave no clear improvement. For 4 KiB busy,
throughput rose 67.5% but p99 increased from 3,581 to 4,147 us. Only
the forced 1,500-byte limit with 8 KiB payloads recorded RXE RNR, retry
and out-of-sequence increments (230 each). These are software-provider
results, not hardware predictions.

### FIFO send storage on MANA (reverted)

The native read ring uses [registered range leases](registered-buffers.md#variable-size-local-ranges)
at the peer's offsets. We reverted the FIFO allocator experiment because
removing per-lease locking and range scans did not yield a consistent
performance gain. This decision concerns local send storage only. The
ordered record ledger and the separate rrsocket FIFO are unchanged.

After reverting multi-WRITE submission, we revalidated FIFO alone on
2026-12-29. Eight fresh pairs per load compared the original range
allocator (`c248b58`) with FIFO (`755de8f`) using the same binaries as
the first FIFO study. Both posted at most one payload per poll, with fixed
4 KiB WRITEs, 128 KiB rings, two busy-poll workers per endpoint and two
connections. Order alternated within each load. Each trial had 2 s warmup
and 10 s measured, with per-connection diagnostics for echo. Rates are
medians. Changes compare FIFO with range leases, first by arm medians
and then by the median of the eight within-pair percentage changes.

| Workload / requested depth | Range ops/s | FIFO ops/s | Median change | Median paired change | FIFO wins |
|---|---:|---:|---:|---:|---:|
| Echo 64 B / 32 | 201,136 | 194,208 | -3.44% | -6.67% | 2/8 |
| Echo 64 B / 256 | 265,106 | 256,765 | -3.15% | -0.38% | 2/8 |
| Echo 64 KiB / 4 | 6,262 | 6,237 | -0.40% | +1.12% | 5/8 |
| TLS gRPC 64 B / 32 | 121,404 | 120,892 | -0.42% | -1.10% | 4/8 |

All 64 trials completed with 94,400,082 measured operations, no request
errors, MANA RNRs or requester timeouts, and no echo reply gaps of 100 ms
or more. At requested depth 256, neither variant reached 256 in the fresh
runs. Combining only the two matching 10 s studies at that load, FIFO won
7 of 16 pairs. Median throughput fell 0.91% and median run p99.9 rose
from 384 to 420.5 us.

### Multiple WRITEs per poll on MANA (reverted)

The native read ring posts at most one payload per write poll. A wrap
can also require a padding WRITE.

On 2026-12-29, [net-bench at `da3f44e`](https://github.com/youyuanwu/net-bench/tree/da3f44e1830e3bd0fd49949409a8a9c1ca4f191d)
compared FIFO storage with one payload per poll (`755de8f`) against the
same FIFO with up to eight (`40d9c54`). Both used fixed 4 KiB WRITEs,
128 KiB rings, two busy-poll workers per endpoint and two connections.
Each trial ran for 2 s of warmup and 10 s of measurement, with connection
diagnostics for echo. The repeat reused the exact client and server
binaries, not the later sizing experiment builds.

The original four pairs and eight fresh pairs per load alternated which
version ran first. Changes compare median operations/s for multiple
versus single WRITEs. The paired column instead takes the median of the
12 individual percentage changes. Wins count higher throughput.

| Workload / depth per connection | Original | Repeat | Combined | Paired | Wins |
|---|---:|---:|---:|---:|---:|
| Echo 64 KiB / 4 | +2.19% | -1.10% | -0.01% | +0.52% | 7/12 |
| TLS gRPC 64 KiB / 4 | +0.16% | -2.65% | -0.61% | -2.91% | 4/12 |
| Echo 64 B / 32 | +5.33% | +8.08% | +8.53% | +5.55% | 10/12 |
| TLS gRPC 64 B / 32 | -4.63% | -2.12% | -2.81% | -1.55% | 6/12 |

The large transfers showed no clear throughput benefit. The 64 B echo
gain repeated, but the [echo client](https://github.com/youyuanwu/net-bench/blob/da3f44e1830e3bd0fd49949409a8a9c1ca4f191d/crates/bench-common/src/echo.rs#L87)
writes one request at a time and the server reads at most 16 such records
per reply. Both fit in one 4 KiB WRITE, so this gain cannot be attributed
to submitting multiple payloads per poll. All 96 trials completed with
79,402,027 measured operations and no request errors, MANA RNRs or
requester timeouts.

### Adaptive WRITE sizing experiment (not retained)

The native read ring keeps a fixed per-WR limit (4 KiB by default). An
experimental sender based on `40d9c54` started each scalar or vectored
write poll at 2 KiB and doubled the limit after each accepted payload,
up to 32 KiB. With ample space, a 64 KiB write took six WRITEs (2, 4, 8,
16, 32 and 2 KiB) instead of sixteen at 4 KiB. This was a local scheduling
policy, not a tag 8 wire change. The separate rsocket implementation still
uses its own transfer sizing.

On Azure MANA (2026-12-29), both endpoints used two busy-poll workers,
two connections, 64 KiB payloads and depth four per connection. Each run
had 2 s warmup and 10 s measured. The 128 KiB study ran all six policy
orders; the 512 KiB rows come from a separate three-round capacity sweep.
Cells show median operations/s and median run p99 in microseconds.

| Ring | Workload | Fixed 4 KiB | Fixed 32 KiB | Adaptive 2-32 KiB |
|---|---|---:|---:|---:|
| 128 KiB | Echo | 6,068 / 1,184.5 | 4,157 / 1,433.5 | 5,821 / 1,487.5 |
| 128 KiB | TLS gRPC | 5,636 / 2,544 | 5,174 / 2,786 | 5,904 / 2,498 |
| 512 KiB | Echo | 12,699 / 670 | 14,379 / 779 | 14,898 / 770 |
| 512 KiB | TLS gRPC | 10,027 / 939 | 10,734 / 1,369 | 8,669 / 1,112 |

Fewer WRITEs did not consistently improve throughput or latency. Against
fixed 4 KiB, adaptive sizing raised echo p99 in all six 128 KiB rounds.
At 512 KiB it improved median echo throughput by 17.3% but reduced median
TLS gRPC throughput by 13.5%. These trade-offs did not justify an extra
sender option. Ring capacity and the number of WRITEs per poll are
independent decisions.

### Credit-ring WRITE size and coalescing

Historical results for the retired protocol. It used 4,096 bytes per WRITE and one
registered send slot of that size per outbound credit: 128 KiB per endpoint
with the default 32-record window. The receive ring also defaulted to
128 KiB. One read could copy several adjacent records, but each
completed, reposted record returned one credit, not one per read.

Using the same RXE setup, compare the old single-record reader at both
limits with the coalesced reader at 4 KiB. The benchmark used a seven-record
window, 16 connections and depth four. Values are median echoes/s over
three repeats rotating the three configurations.

| Mode | Payload | Single, 1,500 B | Single, 4 KiB | Coalesced, 4 KiB |
|---|---:|---:|---:|---:|
| Busy | 64 B | 181,386 | 184,833 | 215,046 |
| Busy | 1 KiB | 179,178.5 | 175,985.5 | 202,813 |
| Busy | 4 KiB | 58,265.5 | 109,464.5 | 110,504.5 |
| FD | 64 B | 153,696.5 | 153,128 | 187,006.5 |
| FD | 1 KiB | 149,822 | 150,876 | 177,968.5 |
| FD | 4 KiB | 55,696 | 113,768.5 | 115,654 |

Coalescing accounts for most of the benefit at 64 B and 1 KiB, while
avoiding fragmentation dominates at 4 KiB. Busy 4 KiB p99 rose from
2,905 to 4,363 us despite higher throughput. With the library's former four-record
window, busy 1 KiB and 4 KiB throughput rose 13.1% and 98.0% respectively
relative to the previous defaults.

## Protocol progress

Return a [connection driver](managed-streams.md) alongside each stream. The caller
can multiplex these futures on one task; no implicit spawn, per-QP thread
or second hardware CQ reader. Keep the existing v3 driver running separately.
Drivers alone cannot free unread records. When both applications can fill
their windows, poll reads concurrently with writes: waiting for both writes
to finish first can stall even with free bytes in both rings.

- The writer posts payloads and padding. Transfer **already submitted**
  keys to bounded protocol state, not unposted operations to a worker.
  Reserve room for each key before posting. Progress collects results,
  records failures and wakes writers and flush waiters.
- Progress owns notification reposts and control completions.
  The [read-ring writer](../../../rdma-io/src/v3/stream/read.rs) posts a
  required head READ immediately. The
  [read driver](../../../rdma-io/src/v3/stream/read/driver.rs) retries transient contention
  and applies samples only after the writer restores the ledger. A fatal
  proactive READ posting error cannot undo a successful data WRITE. Return
  the accepted byte count, abort the connection and report failure through
  progress, flush and subsequent writes. The reader
  publishes released bytes under the same lock as padding release so the
  head cannot regress across concurrent updates.
  Poll receives, released ranges, send and head READ completions, and
  closure with bounded work per turn. Never await control completion
  to the exclusion of receives. Retain wake registrations across turns.
  `try_submit` does not arm a waker; retry transient contention cooperatively
  and wait on actual outstanding work for capacity pressure.
- Bound the inbox by read-ring capacity and local
  tracking budget. A stalled reader can stop data
  intentionally, but cannot prevent control processing. No finite ring
  guarantees completion of two unlimited write-only workloads.
- Dropping a stream normally seals writes and abandons unread input. The
  connection driver discards records in bounded turns, including the suffix
  of a partial read, without copying payloads. Repost and consumption still
  gate head publication. Dropping during panic unwinding latches
  failure instead. A directional close alone never abandons the reader.
- Dropping unfinished progress aborts the QP and wakes I/O waiters with
  failure. Peer FIN, not disconnect, ends reads after the preceding bytes.
  Progress stops reposts on the final inbound marker and completes the
  [finish barrier](stream-shutdown.md#ring-finish-barrier) independently of
  application reads. It checks the close reason, retirement and remaining
  receive tickets. Validated bytes remain readable through the retained
  grant even after retirement.
- If shutdown closes admission during a write, roll back the rejected
  record and report `BrokenPipe` without discarding unread data. An
  ambiguous post remains fatal. A flushed head READ fails
  progress, even if the CM event indicates ordinary disconnect. Only unused
  receive slots may flush on a successful shutdown.

## Safety and release gates

**All public APIs are safe**, including `connect`, `accept`, reads, writes,
close and reclamation. A peer may send inconsistent metadata, overwrite
an advertised range early, or retain a key after acknowledging release.
This may corrupt protocol data or cause a connection error, but must never
invalidate a Rust reference or access freed storage. A safe wrapper around
an unchecked peer promise does not satisfy this contract.

### Receive copy boundary

**Decision: treat the entire published receive ring as externally mutable.**
Keep its raw address, capacity and registration owner inside the core.
Keep cursors, lengths, release records and other control state outside
the writable MR. Do not create `&[u8]` or `&mut [u8]` over the ring or
any subrange, even temporarily for a copy. Do not implement `RdmaBuf`,
`Deref` or borrowed chunks for it. The [export receipt](../../../rdma-io/src/v3/remote.rs)
continues to expose no local slice.

```text
peer WRITE_WITH_IMM -> registered ring (raw storage only)
                                  |
                      one checked local copy
                                  v
                      caller's private read buffer
```

The [core operation](../../../rdma-io/src/v3/shared.rs) is
`SharedRegisteredMemory::read_into(&self, offset: usize, dst: &mut [u8]) -> Result<()>`.
It knows nothing about doorbells, credits or stream ordering.

1. The read ring selects a contiguous prefix of up to 16 already validated
   data records, stopping at the destination limit, padding or physical
   wrap. It does not wait for another record to fill a batch. The bound
   limits time under the stream lock. A pending read consumes nothing
   and retains no destination pointer.
2. The core holds the registration against reclamation, checks
   `offset + dst.len()` for overflow and bounds before pointer arithmetic,
   and copies directly into disjoint, non-exported storage. It retains no
   pointer after returning. Success means the entire requested range was
   copied. On failure report the error, not a successful read or release.
3. Advance the cursor only after the entire copy succeeds. Account for
   each consumed record separately, retaining any partially read suffix.
   Publish the read-ring head once for the newly released prefix. Only the
   private copy is ordinary Rust data. It may be inconsistent if the peer
   overwrites the source, but any byte pattern is valid for `u8`. Parse and
   validate that copy, never validate shared payload bytes and reread them
   for use. Neither the notification nor authentication freezes the source
   ([RFC 5042, section 6.2.2](https://www.rfc-editor.org/rfc/rfc5042.html#section-6.2.2)).

**Linux-style heap ownership (provisional).** The model follows Linux's
[CPU-owned versus device-shared DMA types](https://github.com/torvalds/linux/blob/93204efc930bd7e1d6c4ac323e77b7d1bd856023/rust/kernel/dma.rs#L369-L376).
The library allocates and zeroes a dedicated `Vec<u8>` before registration.
The [owned MR](../../../rdma-io/src/mr.rs) keeps the allocation and PD alive.
`qp.publish_shared(memory)` consumes the unpublished owner; the receipt
exposes the descriptor and `read_into`, never the vector. There is no
file, explicit OS mapping, staging buffer or syscall per read.

The copier derives a raw source pointer from `Vec::as_ptr`, **not** from
the integer wire address. This is a real Rust allocation, so the pointer
must retain its provenance. Loads use `[u8; 16]` blocks and a byte tail,
both aligned to one byte. A load may split or tear. The destination is
private, and only bytes successfully copied may advance the stream.

**Limitations:**

- The implementation assumes coherent Linux user-memory registration on
  x86-64 or AArch64. Linux [requests DMA coherence](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/core/umem.c#L165-L177)
  for ordinary pinned pages. Coherence is not atomicity. Correct delivery
  still requires observing the completion and respecting range ownership.
- Like Linux's [SysMem](https://github.com/torvalds/linux/blob/93204efc930bd7e1d6c4ac323e77b7d1bd856023/rust/kernel/io.rs#L1463-L1506),
  the copier treats device writes as external I/O. It also assumes that
  a software provider's kernel writes to pinned user pages behave as
  external I/O. No ordinary userspace thread may write the shared payload.
  The kernel's memory model does **not** apply to userspace Rust.
- [`read_volatile`](https://doc.rust-lang.org/std/ptr/fn.read_volatile.html)
  prevents elision, not data races. Its exception for addresses outside
  Rust allocations does not apply here. There is no established portable
  Rust guarantee for [arbitrary concurrent modification](https://github.com/rust-lang/unsafe-code-guidelines/issues/607)
  of a heap allocation. This is an implementation assumption, not a
  proof of soundness against a hostile writer. A bound memory window
  would restrict access, not freeze bytes during a copy.

The [loopback fixture](../../../rdma-io/src/v3/shared/tests.rs)
feeds a real WRITE_WITH_IMM completion to `ReceiveRing`,
copies partial records while registered and races further RXE WRITEs with
copies. It accounts for the sole writer before teardown. This tests the
software provider, **not** hardware DMA, key revocation or the Rust memory
model. [Public integration tests](../../../rdma-io-tests/tests/safe_api_tests/rings.rs)
cover read-ring traffic on RXE in all completion modes.
On Linux `7.0.0-1020-azure`, `ibverbs-providers`
`50.0-2ubuntu0.2`, MANA loopback tests also covered bidirectional wrap and
final drain for both rings, READ credit and export reclamation in dedicated FD
and busy-poll modes.
Set `RDMA_V3_TEST_DEVICE` to the routed CM device name from `rdma link show`
when running these `safe_api_tests` cases on hardware. Ring tests check the
selected context's transport, not other installed devices. By default the
tests still select software devices. These tests do not prove DMA coherence or
atomicity on other systems.

### Head publication and grant release

**Head publication.** `RegisteredWords::register(prepared.pd(), &[0, 0, 0])`
registers three aligned read-ring control words. After establishment,
`qp.publish_words(control)` grants remote READ only. A release store at
word index zero leaves reposts and READY untouched and orders local consumption
before the update but does not establish a portable atomicity contract
with an RNIC. Like the original read ring, selecting this protocol assumes
coherent, untorn native-endian words. They need not be a simultaneous snapshot.
There is no verbs capability bit for
this. Prefix validation detects some bad samples, not a torn value that
happens to equal a valid boundary. Such a sample could allow premature
reuse and corrupt data. RXE tests do not qualify a hardware provider.

**Whole-grant release.** Neither READY nor a head update retires
the peer's key.
Even an external release acknowledgement can coordinate shutdown but cannot
authorize reuse. Require the [core reclamation contract](teardown.md#safe-public-reclamation):
exclude future accesses, confirm earlier accesses ended, drain local users
and deregister exactly once. A Type-2 window scopes access but is not
itself proof that earlier accesses have ended.

Check support for both range access and reclamation **before publication**.
Reject unsupported configurations on both peers without exchanging keys.
Keep plain SEND/RECV available as an explicit alternative, not a silent
wire-protocol fallback. After publication,
setup cancellation, failed token exchange, lost progress or disconnect
without proof must leave grants recoverable by the owner or quarantined.
Do not turn routine connection churn into an unbounded leak: require a
working release strategy before enabling the read ring for production.

## Evidence and implementation order

- [rsockets](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/librdmacm/rsocket.c#L2443-L2454)
  separates available data buffers from credits. Its [initial credit exchange](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/librdmacm/docs/rsocket#L50-L62)
  is not part of our wire format.
- [Linux SMC-R](https://github.com/torvalds/linux/blob/v7.0/net/smc/smc_rx.c#L114-L136)
  advances the consumer on pipe-buffer release. The [MsQuic prototype](https://github.com/microsoft/msquic/blob/0306949426e08f126aef4bfd7c968141b7c6806d/src/platform/datapath_rdma_ringbuffer.c#L329-L397)
  records out-of-order releases. Neither establishes Rust aliasing rules.
- [RXE's responder](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_resp.c#L485-L505)
  takes a separate MR reference. [Window invalidation](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_mw.c#L236-L256)
  drops the binding. [UCX](https://github.com/openucx/ucx/blob/f9708adbe93b8cb9d4437fc9511dc2de170c7711/src/uct/api/v2/uct_v2.h#L364-L392)
  explicitly specifies invalidation completion for specially prepared keys.

1. Implement hardware-independent reservation, prefix release and notification
   accounting. Exhaust small capacities, asymmetric windows, out-of-order
   drops, counter rollover, exact end, one-slot wrap, paused writers and
   cancellation between padding and data. Verify fixed wire fixtures.
2. Validate the core capability, range-access and release contracts before
   exposing live streams. Compile public examples with `#![forbid(unsafe_code)]`.
   Test overflow, exact-end and partial copies, cancellation, copy failure,
   overwrite during copy and a release racing a copy. Verify that later ring
   writes cannot change delivered bytes. Test unsupported setup before
   publication, false acknowledgements, lost peers and stale or duplicate
   release evidence. Tests cannot substitute for provider guarantees.
3. Exercise the read ring on verified providers. Test
   dedicated FD, shared FD, busy polling, blocked applications, control headroom and the
   [previous bidirectional stall](../../archive/v1/bugs/read-ring-concurrent-stream-deadlock.md).
   For read ring, hold a proactive READ completion back and verify further
   writes post within cached limits. Trace operation types, sizes and counts
   to check the fast path. Compare throughput and tail latency with the
   existing implementation at matched message sizes and pipeline depths.
