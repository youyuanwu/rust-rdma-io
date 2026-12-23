# Azure MANA RoCEv2: single-core VMs

[Scoreboard and coverage](scoreboard.md) · [Current results](../../README.md) · [Metrics](../../../metrics.md)

## Ubuntu 26.04 full collection, started 2026-12-21 UTC

This sweep compares v3 streams using dedicated completion queues (`fd`)
or shared queues (`shared-fd`) against the same kernel TCP measurements.
Each VM has a single CPU for the benchmark, its driver and the OS.
The echo workload now uses an ordered byte stream, not the retired raw
message API. The historical busy-poll and pinned park modes are not part
of this grid.

| Workload | Connections | In flight per connection |
|---|---|---|
| Stream echo [64 B](echo/message-rate-64b.md) | 1, 2, 4, 8 | 1, 4, 16, 64, 256, 512 |
| Stream echo [8 KiB](echo/large-payload-8kib.md) | 1, 2, 4, 8 | 1, 4, 8, 16 |
| gRPC [64 B](grpc/throughput-64b.md) | 1, 2, 4, 8 | 1, 4, 8, 16, 32, 64 |
| gRPC [8 KiB](grpc/payload.md) | 1, 2, 4, 8 | 1, 2, 4 |
| HTTP/1.1 [64 B](h1/throughput-64b.md) and [8 KiB](h1/large-payload-8kib.md) | 1, 2, 4, 8, 16, 32, 64 | 1 |

[gRPC CPU and memory](grpc/cpu-memory.md) reuses the 64 B results.
The fixed comparison uses one connection, depth one, first pass.

## Environment

| Field | Both endpoints |
|---|---|
| Azure size | `Standard_F1als_v7`, 1 physical core, no SMT, 1 NUMA node, 1,893 MiB usable RAM |
| OS | Ubuntu 26.04.1 LTS, `7.0.0-1024-azure` |
| Network | Azure Boost Guest RDMA, MANA RoCEv2 on `eth0`, stock `ibverbs-providers` `61.0-2ubuntu3` |
| Device limits | 256 QPs, 2,048 WRs/QP, 1,024 CQs, 2,048 entries/CQ, 8,192 MRs |
| Login limits | 242,309 KiB locked memory, 1,048,576 open files |
| Release build | `ba1e3d7`, compiled on Ubuntu 24.04 x86-64, one Tokio worker per endpoint |

## Method

The [full profile at the measured revision](https://github.com/youyuanwu/rust-rdma-io/blob/ba1e3d7dee6c5d9a8cf00b1db2663edde56495b5/tests/benchv3/collect.py) with adaptive stopping
off produces 90 loads. At each load, run SEND/RECV, read-ring and credit-ring
in both FD modes and TCP once per pass. Three passes cover 620 eligible
configurations, or **1,860 scheduled samples**. Pass two reverses the path
order. Each process pair starts with at least 256 MiB available per VM,
warms up for 3 s and measures for 10 s. TCP does not use an FD selector.

The controller launches the release binaries directly over bounded SSH
sessions and waits for server readiness, client exit and graceful server
shutdown. A clean sample requires both exits to succeed, matching workload
metadata, positive request count and zero request errors. A connection
failure or timeout on RDMA triggers recovery of the pair and at most one
retry per scheduled sample. Rejected attempts do not contribute metrics.
TLS transport retirement does not establish a peer `close_notify` exchange.

To reproduce these measurements, build and [deploy the binaries](../../../../../tests/e2e/azure/README.md)
from `ba1e3d7`. Later revisions changed ring read coalescing and the default
ring message size. For example, to run the 64 B gRPC peak configuration:

```sh
just BENCH_OUT="$PWD/build/grpc-2x64/shared-fd/pass1" run-bench \
    mode=rh2 transport=send-recv completion_mode=shared-fd connections=2 \
    in_flight=64 threads=1 payload=64 warmup=3 duration=10 min_available_mb=256
```

Use a fresh output directory per run. RDMA modes are `stream-echo`, `rh2`
and `rh1`; TCP modes are `echo`, `tcp` and `tcp1` with `transport=tcp`.
Rings use 1,500-byte messages at 64 B, 8,192 for 8 KiB echo and 9,216
for 8 KiB TLS workloads. Credit-ring uses `ring_queue_depth=7`; read-ring
uses the automatic pipeline. Sample IDs identify the zero-based plan
index and one-based pass in the controller's local `full-20261221` archive.

## Hardware exclusions

Ten 64 B SharedFd stream-echo points require more than 2,048 receive CQ
entries. The [queue budgets](https://github.com/youyuanwu/rust-rdma-io/blob/ba1e3d7dee6c5d9a8cf00b1db2663edde56495b5/tests/rdma-io-bench/src/streams.rs)
are summed across connections. These are not runtime failures. Dedicated
FD still runs these loads because each connection has its own queues.

| Connections x depth | SEND/RECV client CQ | Read-ring CQ |
|---|---:|---:|
| 4 x 256 | 2,060 | 2,056 |
| 8 x 256 | 4,120 | 4,112 |
| 2 x 512 | 2,054 | 2,052 |
| 4 x 512 | 4,108 | 4,104 |
| 8 x 512 | 8,216 | 8,208 |

## Archive

The [previous full collection](../../../../archive/v1/bench/azure-mana-rocev2-small/README.md)
and [Ubuntu 24.04 scoreboard](../../../../archive/v1/bench/azure-mana-rocev2-small/scoreboard.md)
are in the v1 archive. The [stream API experiments](../2026-12-19/stream-apis.md)
and [initial Ubuntu 26.04 comparison](../2026-12-21/ubuntu-26-04.md)
are separate studies. None of those samples contribute to the current scoreboard.
