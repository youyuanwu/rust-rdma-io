# Rewriting the transport protocols on v3

[v3 overview](README.md) | [Operations](operations.md) | [Registered buffers](registered-buffers.md)

**Preserve the wire format only.** Rewrite Send/Recv, credit ring and read
ring directly on the v3 operation API. Do not wrap the old transports or
require implementations of `Transport` or `TransportBuilder`. The v1 Rust
API, configuration, polling conventions, buffer indices, internal code and
consumer adapters can all be discarded. No compatibility layer or parallel
v1 implementation is required.

## Wire contract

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
  four-byte RDMA READ, not a credit message.

## Build directly on v3

The transport library uses the same public v3 API as a direct RDMA caller.
The driver owns submission capacity, WR IDs, CQ dispatch and DMA lifetimes.
It delivers a receive event but does not know whether its immediate value
means a credit, a doorbell or padding. The transport interprets that event
and drives the next protocol operation. [How to schedule protocol progress](open-questions.md#transport-progress)
is a transport decision, independent of the caller-spawned RDMA driver.

1. **Setup.** On both the connecting and accepting side, check the routed
   device's [capabilities](resources.md#capabilities-and-admission) and
   [pre-post receives](operations.md#typed-submission) before connect/accept.
   For rings, receive the token first, then post doorbells. Export only the
   intended ranges through bound windows or dedicated registrations.
   Validate peer tokens before use. Keep exports alive until peer access
   has stopped; [safe revocation is still open](open-questions.md#remote-memory-ownership).
2. **Data.** Use registered leases for Send/Recv and disjoint ranges for
   concurrent ring writes. Distinguish messages from remote-write doorbells
   via [`RecvEvent`](operations.md). Validate announced ranges and establish
   exclusive access before lending bytes to the application. Reposting a
   doorbell does not release the ring payload.
3. **Progress.** Account for padding and data when wrapping. Keep receiving
   and allow control work to progress even when writes are blocked. Return
   credits or advance the head only for a contiguous released prefix. Local
   send completion alone never grants space in the peer's ring.

## Acceptance criteria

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
