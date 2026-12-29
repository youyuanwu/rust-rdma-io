# V3 byte streams and wire protocols

[v3 overview](README.md) | [Operations](operations.md) | [Registered buffers](registered-buffers.md)

SEND/RECV and read ring are built directly on the v3 operation
API. See the [transport comparison](../rdma-transport-comparison.md) for
selection guidance and the [v1 archive](../../archive/v1/README.md) for
retired interfaces.

## Public stream API

The protocols described here use `SendRecvStream` and `ReadRingStream`
in `rdma_io::v3::stream`. Each implements
`futures_io::AsyncRead` and `futures_io::AsyncWrite` directly, plus
`tokio::io::AsyncRead` and `tokio::io::AsyncWrite` with the `tokio` feature.
The standard I/O traits are the common abstraction. Do not introduce a
lower transport trait, a generic stream wrapper or a protocol dispatch enum.

Applications select the concrete type when connecting or accepting, using
the caller's v3 driver and protocol-specific configuration. A consumer that
only needs ordered bytes can be generic over `AsyncRead + AsyncWrite`.
Applications and benchmarks that select a protocol at runtime can branch
once at setup and pass each concrete stream to the same generic function.

The stream presents ordered bytes, not message boundaries. A read can
consume part of a received payload; retain the unread suffix for the next
read. A write can accept a prefix that fits one protocol transfer. Neither
operation adds framing or changes the [wire contract](#wire-contract).
Callers needing individual SEND messages can use the v3 QP directly.

Each stream and its connection driver share protocol state and flow control. Share
concrete helpers where behavior matches, such as a partial-read cursor,
gathering vectored writes into registered buffers or computing ring padding.
Plain SEND/RECV can transfer owned receive leases. The read ring instead
[copies directly into the caller's buffer](ring-streams.md#receive-copy-boundary);
it never lends remotely writable storage to the application.

## Send/Recv stream

[`SendRecvStream`](../../../rdma-io/src/v3/stream/send_recv.rs) uses an existing v3
driver. Connect and accept on **different** peers, with the progress task
running throughout:

```rust
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};

// Client
let (client, connection) = SendRecvStream::connect(&driver, addr, SendRecvConfig::default()).await?;
let transport = tokio::spawn(connection);

// Server
let (server, connection) = SendRecvStream::accept(&listener, SendRecvConfig::default()).await?;
let transport = tokio::spawn(connection);
```

`SendRecvConfig` specifies local data slots, by default one send and eight
receives, each 64 KiB. `SendRecvConfig::for_depth(n)?` requests `n + 1`
send slots and `max(8, 2 * n)` receive data slots for pipelined echo.
For `D` receive data slots the stream preposts `D + 3` full-sized receives
on the connector and `D + 2` on the acceptor: one spare for a deferred
repost, one for FIN and, on the connector, one for DRAINED. For shared
CQs sum `config.queue_depths(StreamRole::Connector)?` or the corresponding
`StreamRole::Acceptor` reservation for each local endpoint.

Each peer's send slot must fit the other's receive slot. No sizes or
receive credits are negotiated. All messages consume the same FIFO, so
the extra slots do not guarantee progress against arbitrary traffic. Keep
reading during bidirectional writes. RXE can retry a SEND when no receive
is ready; iWARP need not.

- A scalar or vectored write copies a prefix directly into one registered
  slot. Only a posted SEND counts as accepted. A pending write retains no
  caller bytes. An empty write posts nothing.
- Flush waits for the driver to collect accepted data SENDs. Tokio `shutdown()` / futures `close()`
  seals writes, drains data and sends FIN once. Neither waits for peer
  consumption. Reads and replies in the opposite direction remain legal.
- The reader collects explicit receive tickets in posting order until
  [driver takeover](managed-streams.md#sendrecv-hybrid-receive-ownership). After copying
  a message's last byte it reposts the slot, retrying a deferred repost
  before collecting another message. Peer FIN stops data reposts. If it
  consumes the connector's last receive, the driver reuses that buffer
  for DRAINED only.
  Read EOF requires peer FIN after all earlier bytes, not just disconnect.
- Both peers must check `transport.await??` under a caller-owned deadline.
  Normal stream drop seals writes and abandons unread bytes. The driver
  recycles those buffers without copying. A live reader retains its bytes
  even after retirement.
  The [receive barrier](stream-shutdown.md#sendrecv-receive-barrier)
  precedes connector-initiated disconnect and local retirement. Cancelling
  a borrowed wait preserves progress; dropping the unfinished driver aborts.
  `abort()` requests forced teardown without waiting for retirement.

## Read-ring stream

[`ReadRingStream`](../../../rdma-io/src/v3/stream/read.rs) requires Linux
(x86-64 or AArch64), InfiniBand/RoCE immediate data and
[coherent registered memory](ring-streams.md#receive-copy-boundary).
The stream requires an independently driven
protocol future **in addition to** the core driver. No hidden task is
spawned. For example, on the connecting side with Tokio:

```rust
use rdma_io::v3::stream::{ReadRingConfig, ReadRingStream};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

let config = ReadRingConfig::default();
let setup = ReadRingStream::connect(&driver, addr, config);
let (mut stream, connection_driver) = tokio::time::timeout(Duration::from_secs(5), setup).await??;
let progress = tokio::spawn(connection_driver);
stream.write_all(b"hello").await?;
stream.shutdown().await?;
let mut reply = Vec::new();
stream.read_to_end(&mut reply).await?;
progress.await??;
```

On the other endpoint, `ReadRingStream::accept(&listener, config).await?`
returns the same pair. Supervise protocol errors alongside I/O; dropping the
protocol future early aborts its connection. There is no built-in setup
deadline. Use the caller's runtime to bound the wait for the peer token.
A terminal connection event interrupts token exchange even if a SEND or
RECV completion cannot be delivered.
A timeout around `accept` also includes idle listener time.
Use `ReadRingConfig` and drive the returned `ReadRingDriver` separately
from the RDMA driver and application reads. The default ring holds 131,072
bytes, with a [4,096-byte outbound WRITE limit](ring-streams.md#read-ring-write-size),
a one-byte gap and a 128-byte reserve. The local `send_pipeline` (default
43) is independent of the advertised `recv_pipeline` (default 128, range
3 to 65535). Pipeline depths are independent
of the WRITE limit. Each connection [requests queue depths](execution.md#connection-management)
of `send_pipeline + 1` and `recv_pipeline + 2` for the additional head READ,
token RECV and FIN. Setup fails rather than silently shrinking the agreed
pipeline. The threshold must leave at least one usable byte in the **peer's** ring.

Data travels by pipelined WRITE_WITH_IMM. Each data or padding record
counts against the peer's advertised window until a feedback READ confirms
a successful repost. The sender refreshes on pressure and proactively
at one quarter of the window remaining or low byte space. No credit SENDs or payload
READs are involved. Each endpoint requires outbound READ capacity,
matching native byte order and
[coherent, untorn head samples](ring-streams.md#head-publication-and-grant-release).
As in the original protocol, selecting this stream assumes the last
property; verbs cannot discover it. The read ring also requires coherent four-byte
samples of the finish word at shutdown.

## Wire contract

Both peers must upgrade together. Both streams implement
[directional shutdown](stream-shutdown.md). There is no
version negotiation or fallback to older formats, including the retired tag 5.

**Send/Recv** uses plain RC SENDs without a transport header or setup
token. All nonempty messages before FIN are data, including `0x02`.
A zero-byte SEND is FIN. Only the acceptor sends a one-byte `0x02`
DRAINED after receiving FIN and completing its own FIN. The connector
waits for this marker before requesting disconnect. Raw QP SENDs still
support empty messages without stream semantics.

**Read ring** exchanges one 32-byte plain SEND per direction before data.
Multi-byte token fields are little-endian. Byte ranges are half-open.

| Bytes | Field |
|---|---|
| `0..4` | `08 00` followed by the `u16` receive window |
| `4..12` | Ring address |
| `12..16` | Ring capacity in bytes |
| `16..20` | Ring rkey |
| `20..28` | Control address |
| `28..32` | Control rkey |

The remote-write ring and remote-read control region must have distinct
keys and disjoint ranges. The control region is four-byte aligned and
contains three zero-initialized native-endian `u32` words: the consumed byte head,
cumulative repost count and finish word. Only the acceptor changes the
finish word, to `u32::MAX` after
the [ring finish barrier](stream-shutdown.md#ring-finish-barrier) prerequisites.
The connector must READ that value at offset eight before
requesting disconnect. No finish READ runs during data transfer.

Each peer sends FIN (`0x01`) as a one-byte plain SEND.
FIN consumes its reserved notification slot, not data bytes.

Ring data uses `WRITE_WITH_IMM` into the advertised ring. The immediate
word is the 32-bit byte offset, without an extra byte swap. The receiver
gets the length from the WRITE completion, not the immediate word.
Data records are still limited to 65,535 bytes. A zero-length
write marks wrap padding at the current offset, not an empty application
message. The next data starts at offset zero.

Publish the head on whole-record consumption and the repost count modulo
2^32 on successful replacement of each data or padding receive. Sample both
with one eight-byte RDMA READ. The receiver does not pull payloads with RDMA READ.

## Build directly on v3

The [ring stream design](ring-streams.md) specifies setup, flow control,
ownership and release requirements for the read ring.
The transport library uses the same operations as a direct RDMA caller.
For ring WRITEs and notification RECVs, an internal QP adapter returns
[ordered keys](operation-ownership.md#ordered-completion-lanes) instead of
independent futures.
The driver owns submission capacity, WR IDs, CQ dispatch and DMA lifetimes.
It delivers a receive event but does not know whether its immediate value
means a doorbell or padding. The transport interprets that event
and drives the next protocol operation. [Ring protocol progress](ring-streams.md#protocol-progress)
is independent of the caller-spawned RDMA driver.

1. **Setup.** On both the connecting and accepting side, check the routed
   device's [capabilities](resources.md#capabilities-and-admission) and
   [pre-post receives](operations.md#typed-submission) before connect/accept.
   For rings, post the token receive first, then post doorbells before
   the handshake. Process the token before any doorbells. Export only the
   intended ranges through bound windows or dedicated registrations.
   Validate peer tokens before use. Keep exports alive until peer access
   has stopped; [release requires connection retirement](teardown.md#safe-public-reclamation).
2. **Data.** Use registered leases for Send/Recv and disjoint ranges for
   concurrent ring writes. Distinguish messages from remote-write doorbells
   via [`RecvEvent`](operations.md). Validate announced ranges and track
   partial reads by offset. Reposting a doorbell does not release the ring
   payload; copying out its last byte marks it consumed.
3. **Progress.** Account for padding and data when wrapping. Keep receiving
   and allow control work to progress even when writes are blocked. Advance
   the head only for a contiguous released prefix. Local
   send completion alone never grants space in the peer's ring.

## Acceptance criteria

- Exercise both concrete streams through the same generic I/O tests.
  Check partial reads, writes larger than one transfer and ordered delivery
  across transfer boundaries with both the futures and Tokio traits.
- Use v3 operations, buffers and QP submission for every protocol.
  No transport may poll a hardware CQ or inspect private
  driver state.
- Check encoding and decoding against fixed wire fixtures independent of
  the new encoder. Cover setup tokens, immediate words, padding, repost
  rollover and head updates. A v3-to-v3 round trip alone cannot
  detect matching changes to both ends.
- Run each protocol between v3 peers with dedicated FD, shared FD and
  busy polling on supported providers. Exercise setup failure, small queues,
  wraparound, [out-of-order release](../../archive/v1/bugs/credit-ring-ooo-overwrite.md)
  and [bidirectional progress](../../archive/v1/bugs/read-ring-concurrent-stream-deadlock.md).
