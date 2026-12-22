# RDMA v1 archive

These documents describe the retired message transports, async wrappers
and experiments built on them. Their code examples, commands, defaults and
work lists reflect the revisions under test. They are **not** instructions
for the current library. See the [pre-retirement source tree](https://github.com/youyuanwu/rust-rdma-io/tree/9ef75ae971fb912b1fb0bf634df85c1bc03b1806)
when a source file no longer exists.

For current work, start with the [v3 API](../../design/rdma-io-v3/README.md),
[stream comparison](../../design/rdma-transport-comparison.md),
[performance roadmap](../../design/rdma-io-v3/performance.md) or
[benchmark guide](../../bench/README.md).

## Designs and implementations

| Topic | Historical documents |
|---|---|
| API and testing | [Original wrapper](design/SafeApi.md), [test strategy and provider experiments](design/Testing.md) |
| Async runtime | [Integration](design/Internal/AsyncIntegration.md), [dual-CQ polling](design/Internal/AsyncQpPolling.md), [receive buffers](background/RecvBufferDesign.md) |
| Data paths | [Verbs analysis](design/RdmaOperations.md), [transport trait](design/rdma-transport-layer.md), [transport comparison](design/rdma-transport-comparison.md), [copy audit](design/DataPathCopies.md) |
| Rings | [Initial proposal](design/RingBufferStream.md), [credit ring](design/rdma-credit-ring-transport.md), [read ring](design/rdma-read-ring-transport.md), [pinned polling pools](design/rdma-read-ring-busy-poll.md) |
| Applications | [Tonic](design/Internal/TonicIntegration.md), [TLS](design/Internal/encryption.md), [Quinn and HTTP/3](design/quinn-rdma.md), [MsQuic comparison](background/msquic-rdma.md) |

## Benchmarks

**Bench v3 is the name of a workload grid, not the version of the RDMA
API.** The July 2026 grid used the v1 implementation. Its RDMA echo path
counted messages; today's `stream-echo` counts complete byte-stream replies.
Do not pool their samples.

- [Message echo design](design/EchoBenchmark.md) and [tonic vs TCP analysis](design/TonicRdmaVsTcpPerformance.md).
- [Peak-finding collection protocol](bench/collection.md) and Azure MANA
  scoreboards: [64 vCPUs](bench/azure-mana-rocev2/README.md) and
  [one vCPU](bench/azure-mana-rocev2-small/README.md).
- [Fixed-grid and offered-load results](benchv3/results/README.md),
  including the retired pinned polling modes.

Matched **v1 vs v3** studies stay with the current [RXE](../../bench/local-rxe-streams.md#results)
and [MANA](../../bench/azure-mana-rocev2-small/stream-apis.md) results so
the baseline and candidate remain together.

## Failure analyses

- [Lost CQ notifications](bugs/cq-notification-loss.md) and [resource drop ordering](bugs/drop-ordering.md)
- [Out-of-order credit release](bugs/credit-ring-ooo-overwrite.md),
  [bidirectional read-ring stall](bugs/read-ring-concurrent-stream-deadlock.md)
  and [send queue exhaustion](bugs/ring-send-queue-exhaustion.md)
- [HTTP/3 certificate panic](bugs/h3-util-cert-panic.md)

## Retired proposals

These are historical plans, not pending v3 changes:
[ring performance](proposals/RingPerformance.md),
[stream improvements](proposals/StreamImprovements.md),
[transport simplifications](proposals/RingTransportSimplifications.md)
and [benchmark design](proposals/RdmaBenchmark.md).
