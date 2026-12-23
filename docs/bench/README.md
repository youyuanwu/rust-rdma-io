# Benchmarks

Run new comparisons with [net-bench](https://github.com/youyuanwu/net-bench).
This repository retains the [Rust endpoints](../../tests/rdma-io-bench),
[E2E smoke tests](../../tests/e2e/README.md#benchmark-smoke-tests) and
historical measurements. To regenerate a legacy archive, use its recorded
revision of the [original collector](https://github.com/youyuanwu/rust-rdma-io/tree/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3).
For the original message transports and their Azure
scoreboards, see the [v1 benchmark archive](../archive/v1/README.md#benchmarks).

## Shared documentation

| Doc | Purpose |
|---|---|
| [strategy.md](strategy.md) | What we measure and why — transports, scenarios, the regime matrix, non-goals |
| [methodology.md](methodology.md) | How we run — durations, reboot cadence, fd-limit fix, `TCP_NODELAY`, NIC caveats |
| [metrics.md](metrics.md) | Metric definitions — req/s, p50/p99, `cores busy`, `cpu_us_per_op`, peak RSS, Gbps |
| [Collection and reporting](../benchv3/run-procedure.md) | Historical fixed-grid procedure |
| [scenarios/echo.md](scenarios/echo.md) | V3 byte-stream echo vs TCP |
| [scenarios/grpc.md](scenarios/grpc.md) | gRPC scenario — tonic `rh2` over the full TLS + HTTP/2 stack |
| [scenarios/h1.md](scenarios/h1.md) | HTTP/1.1 scenario — hyper `http1`, one request in flight per connection |

## Stream API investigations

Start with the [v3 performance roadmap](../design/rdma-io-v3/performance.md)
for decisions and next experiments. The investigations below include
historical v1 measurements; match the API, completion mode and workload.

- [Local RXE: stream performance and CPU cost](local-rxe-streams.md) — depth sweeps, receive retries, FD notifications and CPU profiles.
- [Native v3 vs rsocket](../design/rsocket/README.md#tokio-stream-echo-vs-v3) — matched echo loads, native library versions and shutdown limitations.
- [Single-core Azure MANA: v3 vs TCP](azure-mana-rocev2-small/current/scoreboard.md) — regular Ubuntu 26.04 sweep with SharedFd and busy-poll echo.
- [Archived dedicated vs shared FD](azure-mana-rocev2-small/archive/2026-12-22-full/scoreboard.md) — exhaustive Ubuntu 26.04 collection.
- [Archived stream API comparison](azure-mana-rocev2-small/archive/2026-12-19/stream-apis.md) — stream echo, gRPC and HTTP/1.1 on two VMs.
- [Archived Ubuntu 26.04 comparison](azure-mana-rocev2-small/archive/2026-12-21/ubuntu-26-04.md) — matched OS comparison and selected v3 results.

## Adding results

Publish new collections in [net-bench](https://github.com/youyuanwu/net-bench).
Keep raw results local. Publish dated tables
with the revision, environment, workload, queue settings, completion mode,
command, repeats and failures. Keep new runs separate from archived v1 data.
