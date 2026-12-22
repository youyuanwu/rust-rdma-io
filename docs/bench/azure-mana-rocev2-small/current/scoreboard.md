# Single-core Azure MANA: regular v3 vs TCP

[Environment and exclusions](README.md) · [All confirmed loads](details.md) · [Previous scoreboard](../archive/2026-12-22-full/scoreboard.md)

**2026-12-22 · Ubuntu 26.04 · `64bf196`**. All 594 scheduled samples
completed with 603,357,390 measured requests and zero client request errors.
Rsocket failed preflight and is not ranked.

SharedFd had the highest confirmed median in all six workloads. Read-ring
reached **1.05 million requests/s** for 64 B echo, ranging from 1,017,918
to 1,054,824 over three passes. At 8 KiB, SEND/RECV echo was nearly tied
between SharedFd (338,572) and busy-poll (338,351); SharedFd used less
client CPU per request (2.779 vs 2.947 µs).

## Confirmed peaks

Each side uses its own fastest confirmed three-pass median. Load is
connections × in-flight per connection. CPU/op and p99 are independent
client medians at the winning RDMA load. Rates are requests/s.

| Workload | SharedFd path | Load | RDMA | TCP | RDMA/TCP | CPU/op (µs) | p99 (µs) |
|---|---|---:|---:|---:|---:|---:|---:|
| Echo 64 B | Read-ring | 8×64 | 1,049,560.9 | 166,724.0 | 6.30× | 0.945 | 708 |
| Echo 8 KiB | SEND/RECV | 8×16 | 338,572.2 | 73,370.7 | 4.61× | 2.779 | 449 |
| gRPC 64 B | SEND/RECV | 2×64 | 147,724.5 | 60,687.7 | 2.43× | 6.715 | 1,143 |
| gRPC 8 KiB | Read-ring | 8×4 | 49,453.5 | 17,336.9 | 2.85× | 19.801 | 1,250 |
| HTTP/1.1 64 B | SEND/RECV | 64×1 | 181,022.5 | 64,040.0 | 2.83× | 5.486 | 441 |
| HTTP/1.1 8 KiB | SEND/RECV | 64×1 | 148,273.3 | 33,101.4 | 4.48× | 6.684 | 568 |

## Same loads vs the previous collection

The previous scoreboard ranked individual samples, so its headlines are
not a like-for-like baseline. Instead, these comparisons use **three-pass
medians on both revisions** at the exact SharedFd paths and loads above.
Ring defaults and implementation changed between builds, including the
64 B ring message size (1,500 to 4,096 B). These are observed differences,
not isolated effects of any single change.

| Workload | `ba1e3d7` req/s | `64bf196` req/s | Throughput change | CPU/op change |
|---|---:|---:|---:|---:|
| Echo 64 B | 775,824.3 | 1,049,560.9 | +35.28% | −26.38% |
| Echo 8 KiB | 332,648.1 | 338,572.2 | +1.78% | −1.54% |
| gRPC 64 B | 148,466.5 | 147,724.5 | −0.50% | +0.71% |
| gRPC 8 KiB | 50,059.9 | 49,453.5 | −1.21% | +0.73% |
| HTTP/1.1 64 B | 182,606.3 | 181,022.5 | −0.87% | +0.98% |
| HTTP/1.1 8 KiB | 146,978.5 | 148,273.3 | +0.88% | −0.32% |
