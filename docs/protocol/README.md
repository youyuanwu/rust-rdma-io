# Native v3 byte-stream protocols

These specifications describe what a peer must send and accept on one
reliable connected (RC) queue pair. Choose the protocol **before** connecting.
There is no negotiation or fallback. In particular, a plain SEND/RECV peer
could deliver a ring setup token as application bytes.

| Protocol | First message | What permits the next transfer? | End of stream |
|---|---|---|---|
| [SEND/RECV](send-recv.md) | Data or FIN | Local send slot; peer must keep receives posted | Empty SEND, then acceptor DRAINED |
| [Credit ring](credit-ring.md) | 32-byte token, tag `05` | Unreleased records and bytes must fit the peer's window and ring | FIN, both DRAINED, READY at byte 4 |
| [Read ring](read-ring.md) | 32-byte token, tag `08` | Separately sampled free bytes and reposted receives | FIN, READY at byte 8 |

The rings are not libfabric `LFC*`/`LFR*` protocols or Linux rsocket.
For the separate rsocket-compatible stream see [rrsocket](../design/rdma-io-v3/rrsocket.md).
For Rust setup examples see [the v3 stream API](../design/rdma-io-v3/transport-migration.md).

## Common rules

- The **connector** initiates the connection and eventual graceful
  disconnect. The **acceptor** waits for that disconnect. Either can
  finish writing first. The diagrams show one possible ordering.
- Each direction is an ordered byte stream. A write may accept a prefix;
  a read may split a record. An empty application write sends nothing.
  `flush` waits for accepted data to complete locally, not for peer reads.
- Poll the RDMA driver throughout setup and operation. Also drive the
  returned connection future independently of application I/O. Bound setup,
  shutdown and the driver join with caller deadlines. Continue reading
  during large duplex writes: both peers can otherwise fill their buffers.
- Closing writes seals that direction, drains accepted data and completes
  local FIN. It does not wait for peer FIN. Deliver buffered bytes before
  EOF. Normal stream drop abandons unread data and requests graceful close;
  dropping the unfinished connection driver aborts it. Check its result
  even after EOF. Disconnect is not a substitute for a missing marker.
- A confirmed unposted operation can be retried on `WouldBlock`. Do not
  replay a possibly accepted operation. A malformed message, invalid
  advance, failed transfer or premature disconnect fails the connection.
  Keep buffers owned until completion or safe retirement.

## Shared ring encoding

Both rings require immediate data on InfiniBand/RoCE and coherent registered
memory on Linux x86-64 or AArch64. Use matching native byte order. Token
integers are little-endian; immediate values are the **raw `u32` bits**
passed to and returned by verbs, with no additional byte swap. Control
words are aligned, native-endian `u32`s initialized to zero. Byte ranges
below are half-open.

| Token bytes | Field |
|---|---|
| `0..4` | Protocol-specific tag, reserved byte and window or reserved bytes |
| `4..12` | Payload base address, `u64` |
| `12..16` | Payload capacity in bytes, `u32` |
| `16..20` | Payload remote key, `u32` |
| `20..28` | Control base address, `u64` |
| `28..32` | Control remote key, `u32` |

Each peer posts the token RECV **first**, then one-byte notification
RECVs, before connecting or accepting. After establishment it publishes
its own grants and sends one plain token. Validate the peer token before
using either key. Reject wrong length, tag, reserved bits, invalid capacity,
address overflow, unaligned control, identical keys or overlapping ranges.
The tag implies the control length. Payload is remote-write-only and
control is remote-read-only. These checks do not authenticate a grant.

A WRITE_WITH_IMM consumes one notification receive, but the payload lands
in the ring, **not** in that receive buffer. Its immediate value is the
expected byte offset; its completion supplies the length. A zero-length
WRITE at a nonzero offset skips the suffix to the end of the ring. It is
padding, not FIN. Validate the offset, span and available capacity before
copying. Neither a data record nor a padding span exceeds 65,535 bytes.
An exact-end record wraps the next offset to zero without padding.

Collect receives in posting order. Retry a deferred repost before advancing
past it. Do not count flushed work or repost final markers. The connector
reads READY as a separate four-byte word: retry zero, accept `0xffffffff`,
reject anything else. READY is a protocol barrier, **not** permission to
free memory. See [memory ownership](../design/rdma-io-v3/ring-streams.md#three-different-lifetimes)
and [retirement](../design/rdma-io-v3/teardown.md).

[Token codec](../../rdma-io/src/v3/stream/ring/wire.rs) |
[Control layout and markers](../../rdma-io/src/v3/stream/ring/control.rs) |
[Wire fixtures](../../rdma-io/src/v3/stream/ring/tests.rs) |
[Shared ring driver](../../rdma-io/src/v3/stream/ring_io.rs)
