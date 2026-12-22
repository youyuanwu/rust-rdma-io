# MsQuic RDMA compared with the v1 stream and Quinn adapters

[V1 archive](../README.md) | [MsQuic RDMA research](../../../background/msquic-rdma.md)

## Comparison with Our Architecture

| Aspect | msquic RDMA (PR #5113) | rust-rdma-io (AsyncRdmaStream) |
|--------|----------------------|-------------------------------|
| **RDMA API** | Windows NDSPI / MANA | Linux ibverbs / rdma_cm |
| **Data transfer** | RDMA Write into remote ring buffer | Send/Recv (two-sided) |
| **Notification** | Send/Write with Immediate Data | CQ completions on recv |
| **CQ design** | Dual CQ (send + recv) | Dual CQ (send + recv) ✓ same |
| **Buffer model** | Ring buffers (head/tail, wrap-around) | Fixed send + pre-posted recv buffers |
| **Flow control** | Credit-based (ring buffer space) | Implicit (recv buffer count) |
| **Security** | Memory Windows (bind/invalidate) | Not needed (two-sided = no remote access) |
| **Token exchange** | Required (post-connect handshake) | Not needed |
| **Copies per msg** | 1 (sender only, data lands in-place) | 2 (sender + receiver) |
| **Portability** | Windows + MANA hardware only | All transports (IB, RoCE, iWARP/siw) |
| **Protocol complexity** | High (~6000 lines) | Low (~600 lines) |

## Key Takeaways

1. **RDMA Write is the Microsoft choice** for QUIC-over-RDMA data transfer — validates that Write-based streams are production-viable when hardware supports it

2. **Dual CQ is standard** — msquic also uses separate send/recv CQs, confirming our design decision

3. **Token exchange adds complexity** — the multi-phase connection state machine (7+ states) is necessary for Write-based designs but absent from Send/Recv designs

4. **Memory Windows for security** — Write-based designs expose remote memory, requiring MW bind/invalidate lifecycle management. Send/Recv avoids this entirely

5. **Hardware-specific** — MANA extensions (`IND2ManaQueuePair`, `IND2ManaCompletionQueue`) tie this to Azure NIC hardware. Our ibverbs approach is portable across all RDMA transports

6. **Ring buffer complexity** — the `datapath_rdma_ringbuffer.c` handles wrap-around, out-of-order completions, and head/tail synchronization — significant protocol surface absent from two-sided designs

## QUIC connection mapping

### Our Approach (rdma-io-quinn): Same Architecture

Our `RdmaUdpSocket<B>` (in `rdma-io-quinn`) takes the **same 1:1 approach**:

```
  Quinn Endpoint
    └── RdmaUdpSocket<B: TransportBuilder>
          ├── AsyncCmListener (accepts new peers)
          └── HashMap<SocketAddr, Arc<Mutex<B::Transport>>>
                ├── 10.0.0.1:4433 → CreditRingTransport A  (QP, CQs, ring)
                └── 10.0.0.2:4433 → CreditRingTransport B  (QP, CQs, ring)
```

`RdmaUdpSocket` implements Quinn's `AsyncUdpSocket` trait — the same abstraction
boundary as msquic's `CXPLAT_SOCKET`. Both replace the UDP datagram path while the
QUIC protocol stack above runs unchanged.

### Side-by-Side Comparison

| Aspect | msquic | rdma-io-quinn |
|--------|--------|---------------|
| **Abstraction boundary** | `CXPLAT_SOCKET` (datapath layer) | `AsyncUdpSocket` (Quinn trait) |
| **Mapping** | 1 QUIC connection = 1 `RDMA_CONNECTION` | 1 SocketAddr = 1 `B::Transport` |
| **Connection registry** | `Socket->RdmaContext` (1:1 pointer) | `HashMap<SocketAddr, Arc<Mutex<T>>>` (N peers) |
| **QUIC streams** | Invisible — RDMA sees opaque packets | Invisible — same |
| **Server accept** | `Listener → GetConnectionRequest → Accept` | `AsyncCmListener → poll_accept → insert into map` |
| **Client connect** | `Connector.Connect(RemoteAddr)` | `connect_to(addr)` pre-establishes RDMA |
| **Multiplexing** | 1 QP per connection (dedicated) | 1 QP per connection (dedicated) |
| **Send dispatch** | `RdmaSocketSend(Socket, Route, SendData)` | `try_send(transmit)` → lookup by `transmit.destination` |
| **Recv dispatch** | `RecvCQ fires → upcall(Socket, RecvData)` | `poll_recv → iterate all transports → copy to Quinn bufs` |
| **Data unit** | QUIC packet as single `WriteWithImmediate` | QUIC packet as single `send_copy` |
| **Backpressure** | `SendQueue` — queues pending sends | `WouldBlock` — Quinn retries via `poll_writable` |
| **Multi-connection polling** | 1 IOCP per connection (event-driven) | Round-robin all transports in `poll_recv` |

### Key Similarities

1. **Same 1:1 model**: Both give each QUIC peer its own RDMA connection (QP + CQs + buffers).
   There is no RDMA-level multiplexing of multiple peers onto one QP.

2. **Datapath replacement**: Both replace the UDP socket layer. The QUIC protocol
   (TLS, congestion control, loss recovery, stream multiplexing) runs unmodified above.

3. **Opaque packets**: RDMA carries QUIC packets as discrete datagrams. No stream
   awareness at the RDMA layer.

4. **Point-to-point connection**: Both require an RDMA connection (CM handshake +
   token exchange) before data transfer. msquic does this in `NdspiConnect` / `NdspiAccept`;
   we do it in `connect_to()` / `poll_accept()`.

### Key Differences

1. **Accept model**: msquic's server creates each client's full RDMA connection
   inside the accept handler (`SocketCreateRdmaInternal` with `RDMA_SERVER` type).
   Our server spawns an async `accept` future from the `TransportBuilder`, which
   runs in the background and inserts the transport into the connection map when done.

2. **Recv polling**: msquic uses IOCP — each connection's RecvCQ independently
   fires a completion event. Our `poll_recv` iterates all connections in round-robin,
   which is simpler but O(N) in connection count. For large connection counts, an
   epoll-based approach (one `AsyncFd` per recv CQ) would be more efficient.

3. **Backpressure**: msquic queues sends internally (`SendQueue`) and drains them
   on send CQ completion. We return `WouldBlock` and rely on Quinn's `poll_writable` →
   `RdmaUdpPoller` which waits on the blocked transport's send CQ.

4. **Shared endpoints / CIBIR**: msquic supports multiplexing multiple QUIC
   connections onto a shared RDMA endpoint via CIBIR ID routing. We don't support
   this — each connection has its own listener port (point-to-point).

### Comparison: Send/Recv (Our Design) vs Write-Into-Ring-Buffer (msquic)

| Aspect | Our Send/Recv | msquic RDMA Write + Ring |
|--------|--------------|-------------------------|
| **Copies** | 2 (sender copies to send MR, receiver reads from recv MR) | 1 on sender (to send ring), 0 on receiver (data lands in place) |
| **CPU on receiver** | Must post recv buffers; HCA writes to posted buffer | No recv posting for data; doorbell recv is tiny |
| **Protocol state** | None (implicit via RNR retry) | Ring head/tail, completion hash tables, offset sync |
| **Max in-flight** | Limited by recv buffer count (8) | Limited by ring buffer capacity (64KB default) |
| **Ordering** | Guaranteed by SQ FIFO | Guaranteed by SQ FIFO; ring wrap adds complexity |
| **Memory exposure** | None (two-sided) | Remote peer can write to recv ring via MW/MR |
| **Setup complexity** | 0 extra states | 7+ states for token exchange |
| **Code** | ~600 lines | ~6000 lines |
