# Stream APIs: v1 vs v3 on single-core MANA

**Date:** 2026-12-18 UTC · **Environment:** [Two Standard_F1als_v7 VMs](README.md) ·
**Commit:** `614e1f3` plus the uncommitted stream benchmark, provider and server changes.

At one connection, **v3 used more client CPU per request** in every comparison
with measurable CPU time. SEND/RECV throughput was 3.4–4.2% lower on v3, but
the three-run ranges overlapped for every workload. The clearest difference
was credit-ring echo: v1 repeatedly stalled, while v3 sustained about 12,500
requests/s. Neither version completed all three credit-ring gRPC runs.

## Throughput

**51 of 54 attempts completed** with zero request errors: 1,098,005 requests
on v1 and 1,301,774 on v3. The three timeouts produced no measurements.
Rates are medians of completed runs, with the minimum and maximum in
parentheses. Change is relative to v1 **within the same row**. The depths
differ across transports, so this is not a [peak throughput ranking](scoreboard.md).

| Workload | Transport | In flight | v1 req/s (range) | v3 req/s (range) | Change |
|---|---|---:|---:|---:|---:|
| Stream echo | SEND/RECV | 8 | 25,629.0 (21,636.6–26,922.8) | 24,544.2 (23,301.2–26,117.4) | -4.2% |
| Stream echo | Read-ring | 4 | 13,453.8 (11,463.4–13,461.0) | 11,120.2 (11,043.8–12,260.0) | -17.3% |
| Stream echo | Credit-ring | 4 | 33.6 (27.4–72.6) | 12,478.8 (12,478.6–12,515.0) | v1 stalled |
| gRPC | SEND/RECV | 8 | 13,925.0 (13,582.4–17,635.0) | 13,446.8 (12,695.4–14,997.6) | -3.4% |
| gRPC | Read-ring | 4 | 10,916.6 (10,019.4–13,614.6) | 10,032.8 (8,823.0–12,837.8) | -8.1% |
| gRPC | Credit-ring | 4 | 2,525.8 (1/3 completed) | 7,325.0 (7,133.0–7,517.0; 2/3 completed) | Incomplete |
| HTTP/1.1 | SEND/RECV | 1 | 2,818.2 (2,452.4–3,308.4) | 2,701.8 (2,567.2–3,104.0) | -4.1% |
| HTTP/1.1 | Read-ring | 1 | 2,565.0 (2,441.4–2,807.0) | 2,714.8 (2,569.4–3,122.0) | +5.8% |
| HTTP/1.1 | Credit-ring | 1 | 2,628.2 (2,612.6–3,048.8) | 3,207.6 (3,204.4–3,821.0) | +22.0% |

## Latency and client resources

Each cell is **v1 / v3**. Each metric is the median of the per-run values,
not a percentile over pooled requests. CPU includes the v3 FD driver.
The credit-ring gRPC row describes only the completed runs.

| Workload | Transport | CPU µs/op | Busy cores | p50 µs | p99 µs | Peak RSS MiB |
|---|---|---:|---:|---:|---:|---:|
| Stream echo | SEND/RECV | 4.234 / 6.266 | 0.106 / 0.154 | 309 / 324 | 322 / 337 | 13.0 / 12.7 |
| Stream echo | Read-ring | 3.122 / 6.701 | 0.042 / 0.078 | 295 / 358 | 304 / 371 | 12.0 / 12.3 |
| Stream echo | Credit-ring | n/r / 13.783 | n/r / 0.172 | 344 / 293 | 658,431 / 479 | 11.9 / 11.6 |
| gRPC | SEND/RECV | 22.002 / 23.070 | 0.300 / 0.306 | 391 / 460 | 463 / 546 | 19.1 / 19.0 |
| gRPC | Read-ring | 12.092 / 13.242 | 0.132 / 0.134 | 364 / 396 | 393 / 427 | 17.2 / 17.5 |
| gRPC | Credit-ring | 19.004 / 23.896 | 0.048 / 0.175 | 381 / 612 | 699 / 707 | 17.0 / 17.4 |
| HTTP/1.1 | SEND/RECV | 14.509 / 18.697 | 0.040 / 0.050 | 352 / 369 | 363 / 398 | 16.9 / 17.2 |
| HTTP/1.1 | Read-ring | 10.916 / 18.418 | 0.028 / 0.050 | 388 / 367 | 413 / 377 | 16.6 / 16.9 |
| HTTP/1.1 | Credit-ring | 13.120 / 22.469 | 0.036 / 0.072 | 379 / 309 | 389 / 324 | 16.5 / 16.7 |

- **Credit-ring echo:** all three v1 runs had a maximum latency of about
  1.31 s. The v3 maxima were below 1.7 ms. The [CPU sampler](../../../tests/rdma-io-bench/src/metrics.rs)
  recorded zero CPU ticks in all three stalled v1 windows, so CPU cost is
  marked `n/r`, not interpreted as zero work.
- **Credit-ring gRPC:** two v1 attempts and one v3 attempt hit the 38 s
  client deadline. The v3 server also needed forced termination after its
  shutdown grace period. With only one v1 and two v3 completions, a throughput
  ratio would be misleading. These runs do not identify the cause of the stalls.
- **SEND/RECV gRPC:** p99 was below 600 µs in every run, yet both versions
  recorded individual requests lasting 657–670 ms. The median p99 alone
  does not capture these pauses.

## Method and reproduction

Each attempt used one worker per VM, one connection, a 64 B payload, 2 s
warmup and 5 s measurement. Both endpoints ran the **same API**. Echo used
`stream-echo`, not raw message echo. gRPC and HTTP/1.1 used the same OpenSSL
and application stacks on both APIs. HTTP/1.1 always used depth one.
Rings used 1,500 B messages, a read-ring pipeline of 16 or a credit-ring
window of seven on both endpoints. Matching application load does not imply
identical hardware queue sizes: v3 SEND/RECV used the default 16-entry QP
queues with the v1 buffer counts.

The [runner](../../../tests/e2e/playbooks/bench_run.yml) checked server exit
before publishing client JSON. No reboots or adaptive pruning were used.
Each configuration had three attempts, counting timeouts. These short,
sequential runs characterize this load only.

**Command:** from the benchmark workspace, using the same release build on both hosts:

```sh
just BENCH_OUT="$PWD/build/stream-apis" bench-collect profile=smoke api_versions=v1,v3 transports=send-recv in_flight=8 repeats=3 duration=5 warmup=2 reboot=never commit=614e1f3-dirty
just BENCH_OUT="$PWD/build/stream-apis" bench-collect profile=smoke api_versions=v1,v3 transports=read-ring,credit-ring in_flight=4 repeats=3 duration=5 warmup=2 reboot=never commit=614e1f3-dirty
```

The ring sweep stopped at the first credit-ring gRPC timeout. Resuming
`00006-1` timed out again. The remaining points ran separately with the
same settings: `scenarios=http1` for both rings and `scenarios=grpc
transports=credit-ring ring_queue_depth=7` for the outstanding attempts,
selecting one API at a time. No failed attempts were replaced.

Local archives under `build/stream-apis/Standard_F1als_v7-1cpu/` contain
the exact plans, raw JSON and failure records:

| UTC directory | Measurements |
|---|---|
| `20261218T190517.861825Z` | SEND/RECV, all 18 runs |
| `20261218T191252.723840Z` | Both rings for echo and read-ring gRPC, 18 runs; two v1 credit-ring gRPC timeouts |
| `20261218T192230.742257Z` | v3 credit-ring gRPC timeout |
| `20261218T192354.012948Z` | HTTP/1.1, both rings, 12 runs |
| `20261218T192855.941690Z` | v1 credit-ring gRPC, one run |
| `20261218T192927.404210Z`, `20261218T192959.531976Z` | v3 credit-ring gRPC, two runs |

Release SHA-256, verified on both hosts before and after collection:

- Client: `68252af53b03952159f88c5380d2f129c2080bfcf570f417f4a4b1c5e601c672`
- Server: `1affc97834105a4ddccf7d1da1ae5aa35569e5dc1fdcef314d8295a8398c388b`
