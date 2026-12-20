# Rewriting the transport protocols on v3

[v3 overview](README.md) | [Operations](operations.md) | [Registered buffers](registered-buffers.md)

**Preserve all three wire formats and the [read-ring algorithm](ring-streams.md#read-ring-fast-path).**
Rewrite Send/Recv, credit ring and read ring directly on the v3 operation
API. Do not wrap the old transports or
require implementations of `Transport` or `TransportBuilder`. The v1 Rust
API, configuration, polling conventions, buffer indices, internal code and
consumer adapters can all be discarded. No compatibility layer or parallel
v1 implementation is required.

## Public stream API

Expose one concrete byte stream per protocol in `rdma_io::v3::stream`: `SendRecvStream`,
`CreditRingStream` and `ReadRingStream`. Each implements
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

Each stream owns its protocol state, flow control and progress. Share
concrete helpers where behavior matches, such as a partial-read cursor,
gathering vectored writes into registered buffers or computing ring padding.
Plain SEND/RECV can transfer owned receive leases. Both rings instead
[copy directly into the caller's buffer](ring-streams.md#receive-copy-boundary);
they never lend remotely writable storage to the application.

## Send/Recv stream

[`SendRecvStream`](../../../rdma-io/src/v3/stream/send_recv.rs) uses an existing v3
driver. Connect and accept on **different** peers, with the progress task
running throughout:

```rust
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};

// Client
let client = SendRecvStream::connect(&driver, addr, SendRecvConfig::default()).await?;

// Server
let server = SendRecvStream::accept(&listener, SendRecvConfig::default()).await?;
```

`SendRecvConfig` specifies separate local send and receive pools. Each
queue reserves one entry per buffer in its pool, not the ordinary QP's
fixed default of 16. The defaults are one send slot and eight receive
slots, each 64 KiB. Each
peer's send slot must fit the other's receive slot. No sizes or receive
credits are negotiated. Preposting managed receives covers the handshake,
not unlimited traffic. Keep reading during bidirectional writes. RXE can
retry a SEND when no receive is ready; iWARP need not. Size and pace
traffic accordingly. For pipelined echo at depth `D`, use
`SendRecvConfig::for_depth(D)?` on both endpoints. It reserves `D + 1`
send slots and `max(8, 2 * D)` receives: the application may send the next
window before the driver reposts the previous one. This is not flow
control for arbitrary streams.

- A scalar or vectored write copies a prefix directly into one registered
  slot. Only a posted SEND counts as accepted. A pending write retains no
  caller bytes. An empty write posts nothing.
- Flush collects accepted SENDs, reporting completion errors. This does not
  acknowledge application consumption. Close drains writes and disconnects
  the whole connection; the wire format has no half-close marker.
- Reads hold at most one partially consumed receive lease. Consuming its
  last byte frees the slot for reposting. Empty SENDs are not EOF. Drain
  queued payloads before reporting EOF on local close or peer disconnect.
  The protocol cannot distinguish a peer abort from a graceful peer
  disconnect solely from that event. Local faults are errors, not EOF.

## Credit-ring stream

[`CreditRingStream`](../../../rdma-io/src/v3/stream/credit.rs) requires Linux
(x86-64 or AArch64), InfiniBand/RoCE immediate data and
[coherent registered memory](ring-streams.md#receive-copy-boundary).
Tested on RXE and [Linux MANA RoCE](ring-streams.md#copy-out-boundary);
the provider requirements still apply.
The stream requires an independently driven
protocol future **in addition to** the core driver. No hidden task is
spawned. For example, on the connecting side with Tokio:

```rust
use rdma_io::v3::stream::{CreditRingConfig, CreditRingStream};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

let config = CreditRingConfig::default();
let setup = CreditRingStream::connect(&driver, addr, config);
let (mut stream, protocol) = tokio::time::timeout(Duration::from_secs(5), setup).await??;
let progress = tokio::spawn(protocol);
stream.write_all(b"hello").await?;
stream.shutdown().await?;
progress.await??;
```

On the other endpoint, `CreditRingStream::accept(&listener, config).await?`
returns the same pair. Supervise protocol errors alongside I/O; dropping the
protocol future early aborts its connection. There is no built-in setup
deadline. Use the caller's runtime to bound the wait for the peer token.
A terminal connection event interrupts token exchange even if a SEND or
RECV completion cannot be delivered.
A timeout around `accept` also includes idle listener time.
The default ring is 65,536 bytes with a 1,500-byte outbound message limit
and four records in each direction. Match each `send_window` to the peer's
`recv_window`. Capacities may differ; writes use the peer's token.
The [notification budgets](ring-streams.md#setup-and-receive-budgets)
must fit before connecting. Unsupported configurations never switch protocols.

Flush waits for local WRITE completions, not returned credits. A blocked
write retains no application bytes. Shutdown drains accepted writes and
disconnects the entire QP. Read buffered data before EOF, even after the
protocol future has completed. Avoid two unbounded write-only peers:
application reads must eventually return byte and record capacity.

## Read-ring stream

[`ReadRingStream`](../../../rdma-io/src/v3/stream/read.rs) has the same
connect/accept, caller timeout and shutdown pattern as the credit ring.
Use `ReadRingConfig` and drive the returned `ReadRingProgress` separately
from the RDMA driver and application reads. The default ring holds 65,536
bytes, with a 1,500-byte message limit, a one-byte gap and a 128-byte
reserve. Match `send_pipeline` to the peer's `recv_pipeline` (default
43, minimum three). The default matches the original 65,536 / 1,500
pipeline. Each connection [requests queue depths](execution.md#connection-management)
of `send_pipeline + 1` and `recv_pipeline + 1` for the additional head READ
and token RECV. Setup fails rather than silently shrinking the agreed
pipeline. The threshold must leave at least one usable byte in the **peer's** ring.

Data travels by pipelined WRITE_WITH_IMM. A four-byte RDMA READ refreshes
the cached head on pressure or low space. No credit SENDs or payload READs
are involved. In addition to the credit ring's platform requirements,
this requires an outbound READ credit, matching native byte order and
[coherent, untorn head samples](ring-streams.md#head-publication-and-grant-release).
As in the original protocol, selecting this stream assumes the last
property; verbs cannot discover it. Use the credit ring if uncertain.

## Wire contract

This section describes the implemented wire formats. The proposed
[graceful shutdown protocol](stream-shutdown.md) introduces a
[common 32-byte token and eight-byte control region](stream-shutdown.md#ring-control-region)
for both rings without an extra setup exchange. SEND/RECV would own its
receives instead of using a managed pool. Both peers must upgrade together.

The Rust API version is not a protocol version. Do not add a v3 header,
change the token versions or introduce negotiation messages.

**Send/Recv** sends the payload as one RC SEND per message, without a
transport header or ring token. Preserve message boundaries.

**Both rings** exchange a token by SEND before data. Each token starts with
a one-byte version and three zero bytes. Multi-byte token fields are
little-endian. Byte ranges below are half-open; note that the capacity and
ring key are in different positions.

| Bytes | Credit ring (20 bytes, version 1) | Read ring (32 bytes, version 2) |
|---|---|---|
| `0..4` | `01 00 00 00` | `02 00 00 00` |
| `4..12` | Ring address | Ring address |
| `12..16` | Ring rkey | Ring capacity in bytes |
| `16..20` | Ring capacity in bytes | Ring rkey |
| `20..28` | Absent | Head address |
| `28..32` | Absent | Head rkey |

Ring data uses `WRITE_WITH_IMM` into the advertised ring. The immediate
word is `(offset << 16) | length`, with two 16-bit byte quantities. Preserve
the raw verbs immediate bits, without an extra byte swap. A zero-length
write marks wrap padding at the current offset, not an empty application
message. The next data starts at offset zero.

- **Credit ring:** each data or padding write consumes one credit. Return
  credits with a payload-free `SEND_WITH_IMM` carrying the cumulative count
  of released slots modulo 2^32, not a delta.
- **Read ring:** publish the receive head as a native-endian `u32` byte
  offset at the advertised head address. The sender refreshes it with a
  four-byte RDMA READ, not a credit message. Keep payloads on the pipelined
  WRITE_WITH_IMM path. The receiver does not pull payloads with RDMA READ.

## Build directly on v3

The [ring stream design](ring-streams.md) specifies setup, flow control,
ownership and release requirements for both rings.
The transport library uses the same public v3 API as a direct RDMA caller.
The driver owns submission capacity, WR IDs, CQ dispatch and DMA lifetimes.
It delivers a receive event but does not know whether its immediate value
means a credit, a doorbell or padding. The transport interprets that event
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
   and allow control work to progress even when writes are blocked. Return
   credits or advance the head only for a contiguous released prefix. Local
   send completion alone never grants space in the peer's ring.

## Acceptance criteria

- Exercise all three concrete streams through the same generic I/O tests.
  Check partial reads, writes larger than one transfer and ordered delivery
  across transfer boundaries with both the futures and Tokio traits.
- Implement each protocol using only public v3 operations, buffers and
  connection APIs. No transport may poll a hardware CQ or inspect private
  driver state.
- Check encoding and decoding against fixed wire fixtures independent of
  the new encoder. Cover both tokens, immediate words, padding, credit
  rollover and the four-byte head. A v3-to-v3 round trip alone cannot
  detect matching changes to both ends.
- Run each rewritten protocol between v3 peers with both fd and busy-poll
  drivers on supported providers. Exercise setup failure, small queues,
  wraparound, [out-of-order release](../../bugs/credit-ring-ooo-overwrite.md)
  and [bidirectional progress](../../bugs/read-ring-concurrent-stream-deadlock.md).
- No v1 binary, mixed-version test matrix or legacy stream, tonic or Quinn
  adapter is required for acceptance.
