# Benchmarks

Compare native [v3 byte streams](../design/rdma-transport-comparison.md)
against TCP, or use the [local RXE runner](../../tests/benchv3/README.md#local-rxe-stream-comparison)
to isolate a change. For the original message transports and their Azure
scoreboards, see the [v1 benchmark archive](../archive/v1/README.md#benchmarks).

## Shared documentation

| Doc | Purpose |
|---|---|
| [strategy.md](strategy.md) | What we measure and why — transports, scenarios, the regime matrix, non-goals |
| [methodology.md](methodology.md) | How we run — durations, reboot cadence, fd-limit fix, `TCP_NODELAY`, NIC caveats |
| [metrics.md](metrics.md) | Metric definitions — req/s, p50/p99, `cores busy`, `cpu_us_per_op`, peak RSS, Gbps |
| [Collection and reporting](../benchv3/run-procedure.md) | Run and record the fixed workloads |
| [scenarios/echo.md](scenarios/echo.md) | V3 byte-stream echo vs TCP |
| [scenarios/grpc.md](scenarios/grpc.md) | gRPC scenario — tonic `rh2` over the full TLS + HTTP/2 stack |
| [scenarios/h1.md](scenarios/h1.md) | HTTP/1.1 scenario — hyper `http1`, one request in flight per connection |

## Stream API investigations

Start with the [v3 performance roadmap](../design/rdma-io-v3/performance.md)
for decisions and next experiments. Use the [fixed grid](../benchv3/README.md)
for repeatable RDMA-vs-TCP comparisons. The investigations below include
historical v1 measurements; match the API, completion mode and workload.

- [Local RXE: stream performance and CPU cost](local-rxe-streams.md) — depth sweeps, receive retries, FD notifications and CPU profiles.
- [Native v3 vs rsocket](../design/rsocket/README.md#tokio-stream-echo-vs-v3) — matched echo loads, native library versions and shutdown limitations.
- [Single-core Azure MANA: v3 vs TCP](azure-mana-rocev2-small/current/scoreboard.md) — regular Ubuntu 26.04 sweep with SharedFd and busy-poll echo.
- [Archived dedicated vs shared FD](azure-mana-rocev2-small/archive/2026-12-22-full/scoreboard.md) — exhaustive Ubuntu 26.04 collection.
- [Archived stream API comparison](azure-mana-rocev2-small/archive/2026-12-19/stream-apis.md) — stream echo, gRPC and HTTP/1.1 on two VMs.
- [Archived Ubuntu 26.04 comparison](azure-mana-rocev2-small/archive/2026-12-21/ubuntu-26-04.md) — matched OS comparison and selected v3 results.

## Adding results

Use the [hardware-sized collector](../../tests/e2e/README.md#hardware-sized-benchmark-collection)
for exploratory sweeps or the [fixed grid](../benchv3/README.md#adding-data--a-new-sku)
for cross-host comparisons. Keep raw results local. Publish dated tables
with the revision, environment, workload, queue settings, completion mode,
command, repeats and failures. Keep new runs separate from archived v1 data.
