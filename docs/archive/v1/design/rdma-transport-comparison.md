# RDMA Transport Design Comparison

**Historical v1 comparison.** See the [current stream comparison](../../../design/rdma-transport-comparison.md)
for v3 APIs, wire formats and completion modes.

**Status:** Implemented (all three transports)\
**Updated:** 2026-03-20\
**Scope:** Five RDMA transport designs compared: our Send/Recv, our Credit Ring, our Read Ring, msquic's Write+Ring, rsocket's Write+Ring

## Overview

Five production/proposed RDMA transports use fundamentally different approaches to deliver
data over RDMA. We implement **three** — selectable via `TransportBuilder` at construction time:

| | **rust-rdma-io Send/Recv** | **rust-rdma-io Credit Ring** | **rust-rdma-io Read Ring** | **msquic RDMA (PR #5113)** | **rsocket (librdmacm)** |
|---|---|---|---|---|---|
| **Type** | `SendRecvTransport` | `CreditRingTransport` | `ReadRingTransport` | N/A (C) | N/A (C) |
| **Builder** | `SendRecvConfig` | `CreditRingConfig` | `ReadRingConfig` | — | — |
| **Purpose** | Byte stream (gRPC) + Datagram (QUIC) | Datagram (QUIC) + Bulk transfer | Datagram (QUIC) + Low-CPU | QUIC packet delivery | POSIX socket drop-in |
| **Flow control** | Implicit (RNR retry) | Credit-based (Send+Imm) | RDMA Read (offset buffer) | Ring head/tail + Read | Credit-based (Write) |
| **Platform** | Linux (ibverbs / rdma_cm) | Linux (ibverbs / rdma_cm) | Linux (ibverbs / rdma_cm) | Windows (NDSPI / MANA) | Linux (ibverbs / rdma_cm) |
| **Code size** | ~500 lines | ~1000 lines | ~1200 lines | ~6000 lines | ~3400 lines |
| **Language** | Rust (async) | Rust (async) | Rust (async) | C (IOCP callbacks) | C (blocking + rpoll) |
| **iWARP** | ✅ All providers | ❌ InfiniBand/RoCE only | ❌ InfiniBand/RoCE only | ❌ MANA only | ⚠️ Adapts (2 WRs) |

```rust
// User selects transport at construction time — consumers are generic
use rdma_io::send_recv_transport::SendRecvConfig;
use rdma_io::credit_ring_transport::CreditRingConfig;
use rdma_io::read_ring_transport::ReadRingConfig;

let incoming = RdmaIncoming::bind(&addr, SendRecvConfig::stream())?;    // Send/Recv
let incoming = RdmaIncoming::bind(&addr, CreditRingConfig::default())?; // Credit Ring
let incoming = RdmaIncoming::bind(&addr, ReadRingConfig::default())?;   // Read Ring
```

## Data Transfer Verb

The most fundamental design choice: how data moves between peers.

### Send/Recv (Two-Sided) — `SendRecvTransport`

```
Sender:                          Receiver:
  memcpy data → send MR           Pre-post recv buffer (ibv_post_recv)
  ibv_post_send(SEND)             HCA matches incoming → recv buffer
  HCA DMAs from send MR ──────── HCA DMAs into recv buffer
  SendCQ completion               RecvCQ completion
                                  Application reads recv buffer
```

**How it works:** Both sides participate. Sender posts a Send WQE, receiver pre-posts a Recv WQE.
The HCA matches them — sender's data lands in the next available recv buffer.

### RDMA Write + Ring Buffer (One-Sided) — `CreditRingTransport`, msquic, rsocket

```
Sender:                          Receiver:
  memcpy data → send ring          Pre-post notification recv WRs
  ibv_post_send(WRITE_WITH_IMM)    HCA writes directly into recv ring
  HCA DMAs from send ring ──────── Data lands at remote ring[offset]
  SendCQ completion                RecvCQ fires (doorbell from Immediate Data)
                                   Consume bytes and repost notification WRs
```

**How it works:** The sender uses the remote ring's address and rkey to
place the payload. WRITE with immediate data consumes a posted receive WR
for the notification, not for payload placement. A plain WRITE alone has
no such notification. See [rsocket stream internals](../../../design/rsocket/README.md#how-the-stream-works).

### Comparison

| Aspect | Send/Recv (ours) | RDMA Write + Ring (ours / msquic / rsocket) |
|--------|------------------|------------------------------------|
| **Copies** | 2 (sender → send MR, HCA → recv buf) | Direct placement in the remote ring; `rrecv` copies out to the caller |
| **Receiver CPU** | HCA must match send to posted recv | No CPU needed for placement; notification and consumption still require work |
| **Pre-posted buffers** | Required (N recv WQEs) | Notification WRs; rsocket uses no payload SGE for immediate data and a 4-byte buffer for its iWARP SEND |
| **Flow control** | Hardware RNR retry on IB/RoCE | Software tracks ring space; notifications still need receive queue capacity |
| **Notification** | Implicit (recv completion = data) | Explicit doorbell (Immediate Data) |
| **Setup** | None beyond QP creation | Token exchange (VA + rkey + capacity) |
| **Memory exposure** | No remote write key required | Remote writes scoped by the advertised registration or memory window; rsocket uses MRs |

## Ring Buffer Protocol Comparison

All three ring implementations (ours, msquic, rsocket) differ in details.

### Our Ring Buffer (`CreditRingTransport`)

```
┌────────────────────────┬────────────────────────┐
│   send_ring (64KB)     │   recv_ring (64KB)     │
│   Separate MR each     │   Separate MR each     │
│   [head ──── tail]     │   [head ──── tail]     │
└────────────────────────┴────────────────────────┘
  + N×4-byte doorbell MRs for recv WRs
```

- **Head/Tail pointers** with wrap-around; padding markers for ring-end gaps
- **Virtual buffer index slab** (`Vec<Option<(offset, len)>>`) maps ring offsets to consumer-facing indices
- **Immediate encoding:** Small-ring: `imm = (offset << 16) | length` — 16 bits each
- **Credit protocol:** Absolute freed count via `SendWithImm` — self-healing on loss
- **Backpressure:** `send_copy` returns `Ok(0)` on credit exhaustion; inline `drain_recv_credits()` recovers
- **Token exchange:** 20-byte `RingToken` via inline Send/Recv after connect/accept
- **Memory Windows:** MW Type 2 bound to recv ring; token carries `mw.rkey()`; panics if device doesn't support MW
- **iWARP:** Rejected at `connect()`/`accept()` — `any_device_is_iwarp()` check

### msquic Ring Buffer

```
┌──────────────────────────────────────────────────┐
│ Send Ring Buffer │ Recv Ring Buffer │ Ofs │ ROfs │
│ (64KB default)   │ (64KB default)   │ (4B)│ (4B) │
└──────────────────────────────────────────────────┘
  Single MR registration for entire region
```

- **Head/Tail pointers** with wrap-around
- **Completion hash table** for out-of-order release tracking
- **Two immediate data modes:**
  - Small ring (≤64KB): `imm = (offset << 16) | length` — 16-bit each
  - Large ring (>64KB): `imm = length` only; offset via RDMA Read of remote offset buffer
- **Backpressure:** Check remote ring space before send; queue to `SendQueue` if full
- **Token exchange:** Post-connect Send/Recv of `RDMA_DATAPATH_PRIVATE_DATA` (24 bytes: VA + capacity + rkey + offset VA + offset rkey)
- **Memory Windows:** Scope remote write access per-connection; invalidated on disconnect

### rsocket Ring Buffer

```
┌──────────────────────────┬──────────────────────────┐
│   sbuf (128KB default)   │   rbuf (128KB default)   │
│   [sgl_half_0][sgl_half_1] │   [sgl_half_0][sgl_half_1] │
└──────────────────────────┴──────────────────────────┘
  2 SGL entries cycling between buffer halves
```

- **Split-buffer design:** Ring divided into 2 halves (RS_SGL_SIZE=2), cycling between them
- **Sequence numbers:** `sseq_no` / `sseq_comp` for send tracking; `rseq_no` / `rseq_comp` for recv
- **Credit-based flow control:** Receiver sends `RS_OP_SGL` credits via RDMA Write to sender's `remote_sgl`
- **Immediate data format:** 3-bit opcode (bits 31:29) + 29-bit data (max 512MB per message)
- **Token exchange:** Embedded in CM private data during connect (`rs_conn_data` struct)
- **No Memory Windows:** Uses MR-level protection only — entire registered region exposed
- **Overlapped send sizing:** Starts at 2KB, doubles per iteration up to 64KB (RS_MAX_TRANSFER)
- **iWARP adaptation:** Detects `IBV_TRANSPORT_IWARP`, uses Write followed by inline Send (2 WRs per message) instead of Write-With-Immediate

### Send/Recv (`SendRecvTransport`) — No Ring

```
Pre-posted recv buffers (independent):
  [buf0] [buf1] [buf2] ... [buf31]
  Each receives exactly one message. Reposted after consumption.
```

- **No ring protocol:** No head/tail, no wrap-around, no completion tracking
- **No token exchange:** Two-sided verbs need no remote memory info
- **No memory exposure:** Receiver's buffers are never directly accessed by sender
- **Independent buffers:** Each recv buffer is a standalone slot

## Head-of-Line Blocking

### Wire Level (RC QP — All Designs)

All use RC (Reliable Connection) QPs, which provide TCP-like in-order delivery:

```
Sender posts: A → B → C
Packet B lost on wire:
  HCA holds C, retransmits B (invisible to software)
  Application sees: A ... [wait] ... B, C
```

This is inherent to RC and affects all equally. Practical impact is negligible in
datacenter networks (<10⁻⁹ loss rate, microsecond retry).

### Application Buffer Level

| Design | Application HOL? | Mechanism |
|--------|-----------------|-----------|
| **Our Send/Recv** | **No** | Independent recv buffers; consuming buf[5] doesn't depend on buf[3] |
| **Our Ring** | **Yes** | Virtual index slab; ring head advances only in order |
| **msquic Ring** | **Yes** | Ring Head advances only in order; out-of-order releases queue in hash table |
| **rsocket Ring** | **Yes** | Split-buffer halves; must complete current half before cycling to next |

```
Send/Recv — no app-level HOL:
  [buf0: ✓] [buf1: ✗] [buf2: ✓] [buf3: ✓]
  Can process buf0, buf2, buf3 regardless of buf1 state.

Ring buffer — app-level HOL (ours, msquic, rsocket):
  [Pkt_A: slow][Pkt_B: done][Pkt_C: done][  free  ]
   ^Head (stuck)                          ^Tail
  Can't advance Head past slow Pkt_A. Ring fills up. Sender stalls.
```

## Flow Control & Backpressure

| Mechanism | **Our Send/Recv** | **Our Ring** | **msquic** | **rsocket** |
|-----------|-----------|--------|---------|---------|
| **Primary** | RNR retry (hardware) | Credit count (absolute) | Ring buffer space check | Credit-based (RS_OP_SGL) |
| **On exhaustion** | HCA retries with backoff | `drain_recv_credits()` + `Ok(0)` | Enqueue to SendQueue | Block in rsend() |
| **Overhead** | Zero (hardware handles it) | 1 Send+Imm WR per repost | Check + queue + drain per send | Credit messages consume bandwidth |
| **Granularity** | Per-QP (recv buffer count) | Per-message (credit count) | Per-byte (ring free space) | Per-message (sequence numbers) |
| **Self-healing** | N/A (hardware) | ✅ Absolute encoding | No | No |
| **Starvation risk** | Low (HCA exponential backoff) | Low (inline drain + retry) | Send queue can grow unbounded | Can deadlock if both peers block |

### Our Credit Flow in Detail

```
Sender tracks:    remote_credits (starts at max_outstanding = capacity / max_msg_size)
Receiver tracks:  local_freed_credits (monotonic counter)

When receiver calls repost_recv():
  1. Release ring space (recv_ring.release)
  2. Repost doorbell recv WR
  3. Increment local_freed_credits
  4. Post SendWithImm(imm = local_freed_credits)  ← absolute count

Sender receives credit update:
  1. delta = freed_count.wrapping_sub(remote_freed_received)
  2. remote_credits += delta
  3. remote_freed_received = freed_count
  → Self-healing: missed updates recovered by next successful one

On credit exhaustion:
  1. send_copy() calls drain_recv_credits() — non-blocking recv CQ poll
  2. If credits recovered → send proceeds
  3. If still 0 → return Ok(0), AsyncRdmaStream retries after poll_send_completion
```

## Connection Setup Complexity

| Phase | **Our Send/Recv** | **Our Ring** | **msquic** | **rsocket** |
|-------|-----------|--------|---------|---------|
| **RDMA CM connect** | ✓ | ✓ | ✓ | ✓ (transparent) |
| **QP creation** | ✓ | ✓ | ✓ | ✓ |
| **MR registration** | ✓ | ✓ | ✓ | ✓ |
| **MW bind** | — | ✅ (recv ring scoped) | ✓ (RecvMW + OffsetMW) | — |
| **Token exchange** | — | ✓ (20B Send/Recv) | ✓ (24B Send/Recv) | ✓ (CM private data) |
| **Pre-post recv WRs** | ✓ (data bufs) | ✓ (doorbell bufs) | ✓ (doorbells) | ✓ (librdmacm posts and replenishes notification WRs) |
| **Credit initialization** | — | ✓ (max_outstanding) | — | ✓ (sseq/rseq init) |
| **iWARP detection** | — | ✓ (reject) | — | ✓ (adapt) |
| **Connection states** | 2 | 3 (setup→token→ready) | 13 | ~8 |

## Advantages of Ring Buffer (Write-Based)

| Advantage | Detail |
|-----------|--------|
| **Direct placement** | The HCA places bytes at the selected ring offset. A stream API such as `rrecv` still copies them to the caller. |
| **Separate payload and notification capacity** | Size the ring in bytes without allocating a full payload buffer for every notification WR. |
| **Batched notification** | One doorbell (Write-With-Immediate) can signal a large transfer. |

## Disadvantages of Ring Buffer (Write-Based)

| Disadvantage | Detail |
|--------------|--------|
| **Application-level HOL blocking** | Ring Head must advance in order. One slow packet blocks all. |
| **Security exposure** | Remote peer has write access to your memory via rkey |
| **Token exchange** | Post-connect handshake adds latency and protocol states |
| **Ring protocol complexity** | Head/tail, wrap-around, credit tracking, offset encoding |
| **iWARP adaptation** | Write-With-Immediate is unavailable on iWARP/siw; rsocket uses a separate SEND. |
| **Notification queue exhaustion** | WRITE with immediate data can encounter RNR on IB/RoCE if notification WRs run out, even with free ring space. |
| **Memory pinned upfront** | Entire ring registered for connection lifetime, even if mostly idle |
| **No hardware flow control** | Must track ring space/credits in software |
| **Debugging difficulty** | Data appears in remote memory "magically" — harder to trace |

## Suitability by Workload

| Workload | Best Design | Why |
|----------|------------|-----|
| **Small packets (QUIC, RPC)** | `SendRecvConfig` (Send/Recv) | No ring-space protocol required |
| **Bulk streaming (large files)** | `CreditRingConfig` (Write+Ring) | Ring capacity absorbs bursts; measure copy costs at the stream API |
| **Many peers (microservices)** | `SendRecvConfig` (Send/Recv) | No per-peer ring memory; simpler teardown |
| **iWARP / siw / all hardware** | `SendRecvConfig` (Send/Recv) | Works on IB, RoCE, iWARP, siw, rxe without adaptation |
| **Latency-sensitive** | `SendRecvConfig` (Send/Recv) | Fewer protocol states; no token exchange latency |
| **InfiniBand/RoCE bulk** | `CreditRingConfig` (Write+Ring) | Credit flow + ring buffer maximizes NIC pipeline |
| **Memory-constrained** | `SendRecvConfig` (Send/Recv) | Per-connection buffers scale with actual recv count |
| **Existing rsocket peers** | rsocket | Socket-style API; [listener shutdown remains experimental](../../../design/rsocket/README.md#listener-shutdown) |

## Summary

```
                Simplicity                              Throughput
                    ◄──────────────────────────────────────►

  Send/Recv (ours)    Ring (ours)      rsocket        msquic RDMA
  ┌──────────────┐  ┌──────────────┐  ┌────────────┐  ┌──────────────────┐
  │ ~500 lines   │  │ ~1300 lines  │  │ ~3400 lines│  │ ~6000 lines      │
  │ 2 states     │  │ 3 states     │  │ ~8 states  │  │ 13 states        │
  │ No ring      │  │ Credit flow  │  │ Credit flow│  │ Ring + MW + hash │
  │ No HOL (app) │  │ HOL (ring)   │  │ HOL (ring) │  │ HOL (ring)       │
  │ HW flow ctrl │  │ SW credits   │  │ SW credits │  │ SW ring check    │
  │ All HW       │  │ IB+RoCE      │  │ IB+RoCE+siw│  │ MANA only       │
  └──────────────┘  └──────────────┘  └────────────┘  └──────────────────┘
  Best: gRPC,       Best: QUIC bulk,  Best: legacy    Best: QUIC bulk
  iWARP, many peers IB/RoCE transfer  POSIX apps      (Windows/MANA)
```

Both our transports implement the same `Transport` trait and are selected via `TransportBuilder` —
consumer code (stream, tonic, quinn) is unchanged. All tests run on both transports via generic
test bodies with `_default` and `_ring` variants.

## References

- [docs/design/rdma-transport-layer.md](rdma-transport-layer.md) — Transport trait architecture
- [docs/design/rdma-credit-ring-transport.md](rdma-credit-ring-transport.md) — Ring transport design
- [docs/design/quinn-rdma.md](quinn-rdma.md) — Quinn RDMA integration design
- [docs/background/msquic-rdma.md](../../../background/msquic-rdma.md) — msquic RDMA transport analysis
- [rsocket design](../../../design/rsocket/README.md) — stream internals, compatibility results and proposed Rust bindings
