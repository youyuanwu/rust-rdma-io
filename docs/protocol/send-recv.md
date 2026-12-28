# Native SEND/RECV

[Protocol index](README.md) | [Implementation](../../rdma-io/src/v3/stream/send_recv.rs) |
[Peer tests](../../rdma-io-tests/tests/safe_api_tests/send_recv.rs)

`SendRecvStream` uses only plain RC SENDs. It needs neither immediate
data nor remote memory access. There is no token, size negotiation,
length prefix or stream-level credit message. The receive completion
gives the message length. Payload bytes are opaque.

## Setup and capacity

Before establishment each endpoint registers a send pool and a receive
pool and posts **all** receives. Configure each send buffer to fit the
other peer's receive buffer. Both buffer sizes and counts must be positive.

| Local resource | Formula | Default |
|---|---|---:|
| Send queue and slots | `S = send.buffer_count` | 1 |
| Connector receives | `D + 3`, where `D = recv.buffer_count` | 11 |
| Acceptor receives | `D + 2` | 10 |

Default slots are 64 KiB. `SendRecvConfig::for_depth(n)` instead sets
`S = n + 1` and `D = max(8, 2*n)` for positive `n` within the queue
limits. Sum `queue_depths(role)` per direction for a shared completion
queue (CQ). All receive slots are full size. The extra entries cover a
deferred repost, FIN and, on the connector, DRAINED. They share the data
FIFO; they are not a separate control lane.

## Message and state transitions

| Receiver state | Plain SEND | Action |
|---|---|---|
| Before peer FIN | One or more bytes | Deliver in order, including a lone `02` |
| Before peer FIN | Zero bytes | Record peer FIN; stop ordinary reposts |
| Connector after peer FIN and local FIN post | Exactly `02` | Record DRAINED once |
| Otherwise after peer FIN | Any other message | Fail the connection |

**Sender:** while open, gather a scalar or vectored prefix into one free
registered slot. Accept those bytes only after posting succeeds. Reuse
the slot after collecting its completion. When sealed, wait for any post
in progress and all accepted SENDs, then post one empty SEND.

**Receiver:** collect plain messages in receive order. Keep a partially
read slot until its last byte is consumed or discarded. Repost it before
advancing past a deferred replacement. The connection driver takes over
receive progress during shutdown. If FIN consumes the connector's last
receive, reuse that slot for DRAINED. A live reader retains queued bytes
even after successful retirement.

## Example: request, half-close and reply

```text
Connector                                  Acceptor
post receives                              post receives
                 establish RC connection
SEND 41 42  -----------------------------> "AB"
SEND empty  -----------------------------> FIN; read EOF after "AB"
"C"         <----------------------------- SEND 43
FIN         <----------------------------- SEND empty
DRAINED     <----------------------------- SEND 02
disconnect  -----------------------------> observe disconnect
retire locally                             retire locally
```

Only the acceptor sends DRAINED, after receiving FIN and completing its
own FIN. The connector waits for its own FIN completion and DRAINED
before requesting disconnect. DRAINED acknowledges the transport barrier,
not application consumption.

## Failure cases

Reject immediate data, remote-write completions, duplicate FIN, invalid
trailing messages and disconnect before the barrier. A missing receive
can cause receiver-not-ready retries on RoCE or connection failure on
iWARP. Do not depend on retries for flow control. If a peer never finishes,
apply a deadline and abort rather than treating a timeout as EOF.
