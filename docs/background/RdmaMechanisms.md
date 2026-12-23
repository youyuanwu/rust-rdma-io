# RDMA mechanisms: Send/Recv, Write, Write+Imm, and Read

This primer explains the verbs behind the [v3 operations](../design/rdma-io-v3/operations.md)
and [byte streams](../design/rdma-transport-comparison.md). The diagrams
describe a hardware NIC. Software providers such as RXE and SIW use host
CPU and kernel work even on the data path.

## Why RDMA is different

RDMA (Remote Direct Memory Access) lets one machine's NIC read/write another
machine's memory **without involving the remote CPU or kernel** on the data
path. Two properties drive everything below:

- **Kernel bypass.** The application talks to the NIC directly through mapped
  queues; there is no `read()`/`write()` syscall per message and no kernel TCP
  stack. (Setup — connection, memory registration — still uses the kernel.)
- **Zero-copy via registered memory.** The NIC DMAs straight into/out of
  application buffers, so there is no kernel socket-buffer copy. The buffers must
  be **registered** first (see below).

Neither property guarantees a performance win over TCP. Compare the same
workload on the same provider and distinguish direct NIC placement from
copies made by the stream API.

## The building blocks

```
                 application
                     │  posts Work Requests (WRs)          reaps completions
                     ▼                                          ▲
        ┌────────── Queue Pair (QP) ──────────┐         ┌──────────────┐
        │  Send Queue (SQ)   Recv Queue (RQ)  │ ──────► │ Completion Q │
        └─────────────────────────────────────┘         │    (CQ)      │
                     │  ring the doorbell                └──────────────┘
                     ▼
                    NIC ──── wire (InfiniBand / RoCE / iWARP) ────► peer NIC
```

- **Queue Pair (QP)** — the connection endpoint: a **Send Queue** (outbound
  operations) and a **Receive Queue** (buffers made available for incoming
  Sends). Roughly the RDMA analog of a socket. This repo uses **RC** (Reliable
  Connected) QPs — ordered, acked, retransmitted, like TCP.
- **Work Request (WR) / Work Queue Element (WQE)** — one posted operation
  ("write these bytes to that remote address", "here is a buffer to receive
  into"). A typical hardware provider posts by writing memory and ringing
  a **doorbell** (an MMIO write that tells the NIC "new work").
- **Completion Queue (CQ)** — where the NIC posts a **Work Completion (WC)** when
  a WR finishes. You either **poll** the CQ or arm it for an **event** (wakeup).
  A completion carries status, byte count, and (for some ops) the *immediate*
  value.
- **Memory Region (MR)** — a range of application memory **registered** with the
  NIC so it can DMA to/from it. Registration pins the pages and yields two keys:
  - **lkey** (local key) — used by *your* WRs to name *your* buffers.
  - **rkey** (remote key) — handed to the peer so *its* one-sided Write/Read may
    target *your* memory. No rkey exchange, no one-sided access.
- **Protection Domain (PD)** — the trust boundary tying QPs and MRs together.

**Signaled vs unsignaled** — some configurations can omit successful
send-side completions. V3 currently signals every send-side WR. See
[completion and reclamation](../design/rdma-io-v3/teardown.md#what-proves-local-completion)
before considering selective signaling.

## The operations

There are two families: **two-sided** (both CPUs participate — the receiver must
have posted a buffer) and **one-sided** (the initiator's NIC does everything; the
target CPU is not involved).

### Send / Recv (two-sided)

Message passing. The receiver **must pre-post a Recv WR** (a buffer) *before* the
Send arrives; the NIC consumes one Recv WR per incoming Send and posts a recv
completion carrying the byte count.

```
sender                                   receiver
                                         post_recv(buf) ×N ahead of time
  memcpy app→send_mr
  post_send(SEND) ─────── data ──────────► NIC DMAs into next posted buf
  send completion (SQ)                      recv completion (RQ): buf, len
                                            memcpy recv_mr→app
                                            post_recv(buf)   ← replenish
```

- **Notification:** yes — the recv completion *is* the signal. Natural for RPC.
- **Flow control is intrinsic:** the receiver paces the sender by how fast it
  re-posts buffers. If a Send arrives with **no** posted buffer → **RNR**
  (Receiver Not Ready): RoCE/IB retry with a backoff timer; **iWARP does not
  retry — it is a fatal disconnect** (hence this repo pre-posts a pool of recv
  buffers).
- **Cost:** two copies (app→send_mr, recv_mr→app) and both CPUs active.

### Write (one-sided)

The initiator writes bytes straight into a remote MR (named by address + rkey).
The **remote CPU is never involved** and gets **no notification** — the data just
appears in its memory.

```
initiator                                target
  post_send(WRITE, raddr, rkey) ── data ─► NIC DMAs into target memory
  send completion (local only)             (no completion, CPU unaware)
```

- **Use:** bulk push, log shipping, or writing into a ring the peer polls. Needs
  a side-channel to tell the peer *what* changed (that is exactly what
  Write+Imm, or a polled ring header, provides).

### Write with Immediate (one-sided data + a notification)

Like Write, but carries a small 32-bit **immediate** value and **consumes one
Recv WR** on the target, producing a **recv completion** there. The target
can poll for the completion or arm the CQ for notification.

```
initiator                                target
                                           post_recv(doorbell) ×N ahead of time
  post_send(WRITE_WITH_IMM,                NIC DMAs data into target ring, and
            raddr, rkey, imm) ── data ───► consumes one doorbell WR →
                                           recv completion: imm (offset/length)
```

- **Direct placement plus a wakeup:** the bytes arrive in the ring.
  Whether another copy is needed depends on the API. For example,
  [rsocket](../design/rsocket/README.md#how-the-stream-works) copies them
  out in `rrecv`. See also [msquic-rdma.md](msquic-rdma.md).
- **Still needs pre-posted "doorbell" Recv WRs** to catch the immediates, so it
  is subject to the same RNR rule as Send/Recv if you run out of them.
- **Not on iWARP/siw** — Write+Imm is unsupported there.

### Read (one-sided pull)

The initiator pulls bytes *out of* a remote MR into its own buffer. Again the
**remote CPU is not involved** and only the **initiator** gets a (local)
completion.

```
initiator                                target
  post_send(READ, raddr, rkey) ◄─ data ── NIC DMAs from target memory
  send completion (local): data is here   (no completion, CPU unaware)
```

- **Use:** on-demand fetch, or reading a peer's counter — e.g. the read-ring
  transport pulls the peer's *consumed-head* pointer with a one-sided Read to
  learn how much ring space has freed up, without asking the peer to send
  anything.

### Atomics (one-sided)

`CompareAndSwap` (if `*addr == compare`, set `*addr = swap`) and `FetchAndAdd`
(`*addr += add`) on an **8-byte, 8-byte-aligned** location inside a remote MR
(named by address + rkey, like Write/Read). One-sided: the **target CPU is not
involved and gets no completion**; the *original* value is DMA'd back into the
initiator's local buffer and only the initiator gets a local completion.

Two caveats:

- **Atomicity scope is device-dependent.** RDMA atomics are atomic w.r.t. *other
  RDMA atomics on the same NIC* (`IBV_ATOMIC_HCA`) and only sometimes w.r.t. the
  target CPU's own atomics or a second NIC (`IBV_ATOMIC_GLOB`). Don't assume an
  RDMA `FetchAndAdd` and a local `fetch_add` on the same word are mutually
  atomic unless the platform guarantees it.
- **Not universally supported.** Check [atomic capabilities on the
  connection](../design/rdma-io-v3/operations.md#remote-atomics). The
  byte streams do not depend on atomics.

### At a glance

| Operation | Sides | Remote CPU | Notifies remote? | Payload destination | iWARP |
|-----------|-------|-----------|------------------|----------------|-------|
| Send/Recv | two | yes (pre-post) | recv completion | posted receive buffer | ✅ |
| Write | one | no | no | remote MR | ✅ |
| Write+Imm | one | yes (recv WR) | recv completion + imm | remote MR | ❌ |
| Read | one | no | local only | local MR | ✅ |
| Atomics | one | no | local only | local MR for original value | partial |

(See [RdmaOperations.md](../archive/v1/design/RdmaOperations.md) for the performance
analysis and citations — FaSST/Demikernel — behind choosing two-sided vs
one-sided.)

## How the NIC writes the MR, and when the CPU may read it

When you register an MR the kernel **pins** the backing pages and hands the NIC
their physical addresses (+ keys). From then on the NIC writes your buffer by
**DMA over PCIe** — it never goes through the CPU or the kernel. On modern
platforms that DMA is **cache-coherent**: the PCIe root complex participates in
the coherence protocol (and with Intel **DDIO** the payload can land straight in
L3), so a core that later reads the buffer sees the new bytes with **no manual
cache flush or invalidate**. (A non-coherent platform would need explicit
barriers; not a concern on the x86/ARM servers here.)

The subtle part is **when** the bytes are safe to read, and it differs by op.

### Send/Recv and Write+Imm — the completion is the barrier

A message DMAs into the recv buffer as *several* PCIe transactions; while it is
in flight the buffer holds a **torn, partial** value. RDMA guarantees that by the
time you reap the **recv completion** from the CQ (`ibv_poll_cq`), the payload has
**fully landed and is visible to the CPU** — and that the *data* write is ordered
*before* the *completion* write. So the rule is simply:

> reap the completion first, **then** read the buffer.

For an ordinary private RECV slot, a successful completion returns the
destination to the application. **A WRITE_WITH_IMM completion does not
freeze the remote-write region.** The peer can still overwrite the bytes.
V3 copies validated ranges into private storage under a registration hold;
it never borrows a ring payload as a Rust slice.

The one ordering nuance: the load of the buffer must not be *speculated ahead of*
the load of the completion. `ibv_poll_cq` (and fast-path providers that read the
CQE straight from memory) insert the necessary **acquire barrier** between "saw
the CQE" and "read the data", so ordinary code gets this for free; only if you
hand-roll CQE polling do you owe the fence yourself. V3 uses the
[provider's CQ polling path](../../rdma-io/src/v3/completion.rs).

### Plain Write needs a separate signal

A plain Write produces **no remote completion**. A protocol can send a
separate notification or use a memory marker with explicit ordering and
visibility guarantees. Do not infer completion from the last payload byte. See
[§Three ways to learn "the data arrived"](#three-ways-to-learn-the-data-arrived-memory-cq-kernel-event).

### Across cores

Once the reaping core has observed the completion (with the acquire above), cache
coherence makes the buffer globally visible. If you hand the buffer to another
thread, the completion read is the happens-before edge, so a normal handoff
(channel / lock / atomic flag) carries the visibility correctly — no special DMA
handling needed.

## Flow control and the receiver-not-ready trap

Registration bounds do not protect unread data within a ring. A **byte
stream** needs flow control so the sender does not
overwrite unread data or exhaust the receiver's doorbell WRs. The two ring
transports here solve it differently — and the difference is the crux of a
gotcha:

- **Read-ring (pull, silent):** the receiver advances a *consumed-head* offset in
  its own memory as it drains; the sender **pulls** that head with a one-sided
  **Read** when refreshing its cached value. Writes can continue during
  that READ. A blocked sender also uses READs as a
  [heartbeat](../design/rdma-io-v3/ring-streams.md#read-ring-fast-path).
- **Credit-ring (push, self-notifying):** the receiver **sends credits back** as
  it drains, which land on the sender's CQ and wake it. The relief *is* a
  notification.

That "pull-based and silent vs push-based and self-notifying" distinction is why
read-ring had a subtle bidirectional stall under concurrent gRPC streams — see
[read-ring-concurrent-stream-deadlock.md](../archive/v1/bugs/read-ring-concurrent-stream-deadlock.md).

## Three ways to learn "the data arrived": memory, CQ, kernel event

A plain **Write** produces no remote completion. A notification protocol
can use memory polling or a separate operation that generates a CQ entry.
An event channel provides a way to wait for such entries without spinning.

1. **Poll the MR (the memory itself).** The receiver spins reading a flag /
   sequence number / tail pointer *in its own registered buffer*. Because the
   sender's Write DMA'd straight into that memory, the update is visible with
   **no verbs call or CQ** on a coherent platform with a suitable protocol.
2. **Poll the CQ (`ibv_poll_cq`).** The operation must generate a receive
   completion, as **Send/Recv** and **Write+Imm** do, unlike a plain Write.
   On providers that map the CQ into userspace, polling can read entries
   directly from host memory without a syscall. A poll-only CQ needs **no
   completion channel or fd**. Spinning avoids wakeup latency but consumes CPU.
3. **Kernel event (`ibv_get_cq_event`).** Arm the CQ with `ibv_req_notify_cq`
   to request a one-shot notification. The provider signals the completion
   channel, typically via a hardware interrupt on a physical NIC. A runtime
   can wait for the channel's **fd** to become readable instead of spinning.

   **An event is not a completion.** In cases 2 and 3 the application
   must still poll the CQ. Case 1 needs no remote CQ entry.

### Doing (1) correctly — the ordering trap

RDMA does **not** guarantee byte-order *within* a single Write, so you cannot
simply poll "the last byte" of the payload. Two robust patterns:

- **Separate flag Write after the data Write**, on the same **RC** QP: RC
  guarantees in-order message completion at the responder, so the flag becomes
  visible only after the payload has landed. (Write+Imm is the hardware-assisted
  version — the immediate *is* that ordered marker, but it consumes a recv WR and
  lands on the CQ, i.e. it converts case (1) into case (2).)
- **Intra-cacheline versioning** (FaRM-style): a version/checksum in the same
  64 B cacheline as the data, relying on PCIe writing a cacheline as a unit —
  poll the version and re-read on mismatch.

On coherent platforms (modern x86 + coherent PCIe DMA) the spinning CPU sees the
DMA'd update with no explicit flush; non-coherent setups need barriers.

### Why the transports here use the CQ, not memory polling

On connections that support immediate data, both rings use `WRITE_WITH_IMM`.
A successful receive completion signals that the corresponding write has
landed and carries the record's offset and length in the immediate word.
The driver checks completion status and uses the QP number to route entries
from a shared CQ to the right connection. In FD modes, channel readiness
wakes the driver, which polls the CQ and wakes the relevant tasks.

A plain Write to a memory marker provides no such wakeup. One poller can
scan many connections, but it must keep checking markers even on idle
connections or arrange a separate notification. The protocol must also
order each marker after its payload and communicate the record boundaries.

The read-ring sender fetches the peer's consumed head with an RDMA READ.
It waits for the local READ completion, not a change to a memory location
it polls.

### Kernel bypass: which to poll, and busy-poll vs arm-and-park

The [v3 driver](../design/rdma-io-v3/completion-modes.md) owns the CQ
poller. It can share a pair of queues across many connections. Busy
polling checks bounded batches and yields, but can occupy a full worker
even when idle. FD drivers drain completions, arm, recheck and park.
Both modes still pay for dispatch, scheduling and stream copies. See the
[measured CPU breakdown](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/local-rxe-streams.md#read-ring-vs-rsocket-client-cpu).

## How this library's transports map to the mechanisms

`SendRecvStream` uses posted payload buffers. `ReadRingStream` and
`CreditRingStream` use WRITE_WITH_IMM with an offset and length, plus the
pull and push protocols described above. All three implement standard
async byte-stream traits, not a shared wire format. Both rings
[copy out of externally mutable storage](../design/rdma-io-v3/ring-streams.md#receive-copy-boundary).

## Where to go next

- [Transport comparison](../design/rdma-transport-comparison.md) — choosing a stream.
- [V3 ring streams](../design/rdma-io-v3/ring-streams.md) — flow control and release.
- [rsocket](../design/rsocket/README.md), [msquic-rdma.md](msquic-rdma.md) — prior art for
  Write+Ring byte streams.
- [read-ring-concurrent-stream-deadlock.md](../archive/v1/bugs/read-ring-concurrent-stream-deadlock.md)
  — how the silent pull-based flow control bit us and how it was fixed.
