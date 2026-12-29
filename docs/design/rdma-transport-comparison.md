# Choosing an RDMA byte stream

[v3 API](rdma-io-v3/README.md) | [Wire formats](rdma-io-v3/transport-migration.md#wire-contract) | [Performance roadmap](rdma-io-v3/performance.md) | [Benchmarks](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/README.md)

Choose the protocol **at both endpoints**. SEND/RECV, read ring and
rsocket expose ordered bytes, but are not wire-compatible with each
other or with TCP. A read can split a write or span several writes.
Use application framing if message boundaries matter.

## Choosing a protocol

| Need | Start with | Main constraint |
|---|---|---|
| No remote payload key, or iWARP/SIW support | [SEND/RECV](rdma-io-v3/transport-migration.md#sendrecv-stream) | Each SEND must fit the peer's posted receive slot. No slot sizing negotiation. |
| Pipeline WRITEs using one-sided feedback | [Read ring](rdma-io-v3/transport-migration.md#read-ring-stream) | Requires outbound READs and coherent, untorn aligned words within an eight-byte READ. |
| Use the Linux rsocket protocol in Rust | [rrsocket](rdma-io-v3/rrsocket.md) | Experimental; requires WRITE_WITH_IMM. |
| Interoperate with an existing librdmacm rsocket peer | [Experimental rsocket](rsocket/README.md) | Independent crate and driver. Check native-library compatibility and shutdown limitations. |

The native types are `SendRecvStream`, `ReadRingStream` and `RrsocketStream`
in [`rdma_io::v3::stream`](../../rdma-io/src/v3/stream/mod.rs). Select the
concrete type at connect/accept and share application code through
`futures_io` or Tokio `AsyncRead` and `AsyncWrite`. The [old transport
trait](../archive/v1/design/rdma-transport-layer.md) and Quinn datagram integration are retired.
For individual messages or one-sided operations, use the [QP API](rdma-io-v3/operations.md)
instead of trying to recover WR boundaries from a stream.

## Native data paths

| | SEND/RECV | Read ring |
|---|---|---|
| Payload placement | SEND into the next posted receive buffer | WRITE_WITH_IMM into the peer's ring |
| Setup after CM | No remote descriptor exchange | 32-byte token, tag 8 |
| Library defaults | One send and eight receive data slots, 64 KiB each | 128 KiB ring, 43-entry send pipeline, 128 notifications, 4 KiB WRITE limit, one-byte gap and 128-byte reserve |
| Returning capacity | Repost the receive after consuming its payload | Publish consumed byte offset and repost count; sender samples both with an eight-byte READ |
| Write pressure | Wait for local send capacity; peer needs posted receives | Pipeline within cached space while at most one feedback READ is outstanding |
| End of stream | Zero-byte SEND for FIN; acceptor returns DRAINED | FIN control SENDs, then finish probe |

The native read ring in [net-bench](https://github.com/youyuanwu/net-bench)
uses these defaults. It matches rsocket's 128 KiB of send and receive
payload storage per direction, not its queue depths or wire protocol.

### What a ring does and does not save

- The sender selects an offset in a separately registered payload region.
  The immediate word carries the offset; the completion supplies the length. A zero length skips
  the tail before wrapping. The read ring requires immediate data on the
  selected connection; it does not silently fall back on iWARP.
- Direct placement is **not zero-copy stream I/O**. The writer gathers bytes
  into registered storage. The reader [copies a checked contiguous prefix](rdma-io-v3/ring-streams.md#receive-copy-boundary)
  into private storage, up to 16 validated records at a time. It never lends
  remotely writable bytes as Rust slices. SEND/RECV streams also copy into
  the caller's buffer; the [registered-buffer API](rdma-io-v3/registered-buffers.md)
  offers a different ownership model.
- WRITE_WITH_IMM consumes a posted receive WR for notification, not payload
  placement. A free ring does not prevent receiver-not-ready (RNR) retries
  on IB/RoCE. Reposting a notification does not release unread bytes.
  Space returns in order only after consumption and successful repost.
- Read-ring [refreshes proactively and on pressure](rdma-io-v3/ring-streams.md#read-ring-fast-path),
  including a heartbeat when blocked on doorbells. It does not READ each
  payload or require one READ per WRITE.
- Each peer publishes separate write-only payload and read-only control
  regions. The connector uses an outbound READ for the [finish barrier](rdma-io-v3/stream-shutdown.md#ring-finish-barrier).
  Releasing an individual record is not permission to
  [reclaim the registration](rdma-io-v3/teardown.md#remote-access).

## Progress and completion modes

Drive the native RDMA driver and the returned [connection driver](rdma-io-v3/managed-streams.md)
independently of application reads and writes. The RDMA driver alone polls
the completion queues. Keep reading during bidirectional traffic; a flush
does not prove peer consumption. Directional shutdown leaves the other
direction usable. Bound setup, shutdown and driver joins with deadlines.

[Completion mode](rdma-io-v3/completion-modes.md) is a separate choice
from the protocol. Dedicated `Fd` is the library default and isolates CQ
failures per QP. `SharedFd` and `SharedFdSized` batch completions across
QPs and park when idle, but share a capacity budget and failure domain.
The `rdma-read-fd` flavor uses dedicated FD; `rdma-read` sizes the shared
queues for the workload. `BusyPoll`
also shares queues but keeps polling while idle. Compare modes at the
same load, not across different connection counts.

## rsocket ring buffer

[`rdma-io-rsocket`](../../rdma-io-rsocket/src/lib.rs) wraps librdmacm, not a
v3 QP. CM private data advertises initial space; the receiver replenishes
message credits and advertises reusable half-buffer segments. RoCE uses
WRITE_WITH_IMM; the iWARP implementation uses WRITE followed by an inline
SEND. Both require notification receives. `rrecv` copies out to the caller.
Protocol support is not evidence of testing on every provider.

The Tokio adapter uses `rpoll` with blocking or cooperative busy polling,
not the native v3 FD modes. See [native behavior](rsocket/README.md#how-the-stream-works),
[listener shutdown](rsocket/README.md#listener-shutdown) and the
[matched RXE comparison](rsocket/README.md#read-ring-receive-coalescing-vs-rsocket).

## Related designs

The [MsQuic RDMA prototype](../background/msquic-rdma.md) is prior art,
not a fourth native transport. It also uses remote ring offsets and RDMA
READs, but uses Windows NDSPI/MANA, its own setup descriptors and memory
windows. Neither its buffer-release model nor its wire protocol defines
the v3 API.
