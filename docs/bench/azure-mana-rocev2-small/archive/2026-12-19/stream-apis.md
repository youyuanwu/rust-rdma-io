# Stream APIs: v1 vs v3 on single-core MANA

## 2026-12-19: dedicated vs shared FD

**At 64 connections, sharing the v3 completion queues cut client CPU per
echo by 31-34% and increased throughput by 40-43% over dedicated FD.**
At one connection the two modes used almost the same CPU. At four,
sharing saved about 5% CPU but did not improve median throughput.
The [RXE results](../../../local-rxe-streams.md#public-sharedfd-implementation)
also show better scaling with more connections, but not the same gains.

Two [single-core MANA VMs](../../../../archive/v1/bench/azure-mana-rocev2-small/README.md), `e2d8cec` plus the benchmark selector,
same release binaries on both hosts. One Tokio worker per endpoint, 64 B
payload, 2 s warmup, 5 s measured. Each load ran four passes in order
**v1 / v3 FD / v3 SharedFd**, reversed on even passes. Each triple below
uses that column order and shows the median of accepted runs. Changes are
ratios of medians, **shared vs dedicated v3**, not vs v1. No peak tuning.

### Stream echo

118 of 120 attempts accepted, including all 40 SharedFd attempts. Three
samples instead of four for dedicated FD at 16 SEND/RECV connections
and v1 at 64 read-ring connections.

| Transport | Connections × depth | req/s | Change | Client CPU µs/op | Change | p99 µs |
|---|---:|---:|---:|---:|---:|---:|
| SEND/RECV | 1 × 4 | 11,489.1 / 12,331.1 / 12,484.7 | +1.2% | 5.658 / 5.006 / 5.117 | +2.2% | 356 / 342 / 343.5 |
| SEND/RECV | 4 × 1 | 11,729.1 / 12,603.6 / 11,495.1 | -8.8% | 9.365 / 12.448 / 11.831 | -5.0% | 372.5 / 369 / 395 |
| SEND/RECV | 16 × 1 | 46,947.7 / 46,013.8 / 48,152.1 | +4.6% | 7.780 / 11.909 / 9.083 | -23.7% | 432 / 413 / 402.5 |
| SEND/RECV | 32 × 1 | 93,816.6 / 88,630.5 / 96,683.5 | +9.1% | 6.737 / 10.044 / 7.583 | -24.5% | 405 / 468 / 403 |
| SEND/RECV | 64 × 1 | 181,235.4 / 134,750.4 / 192,655.7 | +43.0% | 5.197 / 7.340 / 5.087 | -30.7% | 458.5 / 718.5 / 405 |
| Read-ring | 1 × 4 | 12,121.4 / 11,140.0 / 11,737.5 | +5.4% | 3.127 / 4.637 / 4.664 | +0.6% | 336.5 / 370 / 352 |
| Read-ring | 4 × 1 | 12,151.6 / 12,191.7 / 12,061.7 | -1.1% | 6.355 / 12.253 / 11.690 | -4.6% | 370.5 / 368.5 / 377 |
| Read-ring | 16 × 1 | 48,685.4 / 47,431.0 / 48,030.3 | +1.3% | 5.447 / 11.317 / 8.499 | -24.9% | 404.5 / 409 / 514.5 |
| Read-ring | 32 × 1 | 95,294.3 / 90,681.7 / 96,618.5 | +6.5% | 5.006 / 9.551 / 6.780 | -29.0% | 406.5 / 451 / 402.5 |
| Read-ring | 64 × 1 | 184,493.6 / 136,171.8 / 190,113.7 | +39.6% | 4.228 / 7.278 / 4.807 | -33.9% | 422 / 701.5 / 401.5 |

At 64 connections shared FD was slightly cheaper than v1 for SEND/RECV,
but still cost more CPU than v1 for read-ring. Latency varied: one shared
SEND/RECV run had a 1,050 µs p99 vs 402-406 µs in the other three.

### TLS follow-up and tail latency at 64 × 1

All 24 TLS SEND/RECV attempts passed. **Read-ring TLS was unreliable in
both v3 modes.** The last two rows are incomplete; do not infer speedups.

| Workload | Transport | Accepted (of 4 each) | req/s | Client CPU µs/op | p99 µs |
|---|---|---:|---:|---:|---:|
| gRPC | SEND/RECV | 4 / 4 / 4 | 53,596.4 / 53,473.2 / 75,690.1 | 17.713 / 18.519 / 13.053 | 3330 / 1644.5 / 1207.5 |
| HTTP/1.1 | SEND/RECV | 4 / 4 / 4 | 118,974.3 / 93,897.1 / 160,584.8 | 8.469 / 10.554 / 6.190 | 687.5 / 957 / 495 |
| gRPC | Read-ring | 3 / 0 / 0 | 70,494.4 / — / — | 14.072 / — / — | 1252 / — / — |
| HTTP/1.1 | Read-ring | 4 / 2 / 1 | 141,101.1 / 97,331.7 / 168,011.0 | 7.023 / 10.130 / 5.845 | 580 / 1017 / 595 |

For the comparable 64-connection loads, median per-run p99.9 and maximum
latency (µs), **not** percentiles of a pooled histogram:

| Workload | Transport | p99.9 | Maximum |
|---|---|---:|---:|
| Stream echo | SEND/RECV | 1221 / 1228 / 682.5 | 2231 / 2920 / 1767.5 |
| Stream echo | Read-ring | 815 / 1096.5 / 794 | 1429 / 2465 / 1829 |
| gRPC | SEND/RECV | 5839 / 2955 / 2142 | 113247 / 17035 / 13191 |
| HTTP/1.1 | SEND/RECV | 1687 / 1564.5 / 1034 | 390399 / 3165 / 2702 |

### Rejections and reproduction

**152/168 accepted**, 55,803,173 measured requests, zero request errors in
accepted samples. Rejected runs were not replaced. Smoke tests and isolated
rechecks are excluded.

- Echo: the dedicated SEND/RECV client timed out at 16 connections. The v1
  read-ring server timed out waiting for the peer token at 64 connections.
  Both passed separately after rebooting the pair.
- Read-ring gRPC: v1 timed out waiting for a token and dedicated FD lost
  a connection during setup. On separate clean boots v1 passed and dedicated
  FD instead reported server WC 21/1023. Two accepted SEND/RECV gRPC runs
  (one per v3 mode) retried a connection before warmup.
- Twelve scheduled v3 read-ring TLS runs reported server work completion
  status 21, vendor error 1023: seven gRPC (three dedicated, four shared)
  and five HTTP/1.1 (two dedicated, three shared). Nine clients exited
  successfully; three shared gRPC clients reported ring failure after
  warmup. Neither the cause nor the precise failure phase is established.

From the deployment workspace, run `just deploy-bench` once. Example pass:

```sh
for variant in v1 fd shared-fd; do
    set -- api_version=v1
    if [ "$variant" != v1 ]; then
        set -- api_version=v3 completion_mode="$variant"
    fi
    just BENCH_OUT="$PWD/build/shared-fd/echo-send-recv-64/pass1/$variant" \
        run-bench "$@" mode=stream-echo transport=send-recv connections=64 \
        threads=1 in_flight=1 payload=64 warmup=2 duration=5 save_logs=true
done
```

Use a fresh output directory per attempt. Repeat for the loads above with
`transport=send-recv|read-ring`, `mode=stream-echo|rh2|rh1`. Both endpoints
use the same mode. [Shared CQ budgets](../../../../design/rdma-io-v3/completion-modes.md#sizing-shared-fd-queues)
sum the per-QP depths: at 64 × 1, 128 send and 512 receive entries for
SEND/RECV, 1,088 each for read-ring. Server logs confirmed the mode and
budgets. SHA-256 on both VMs:

- Client: `0374259163424dc921f3fec8895e553bdf53afa4ee77daf5d0d74ac22201d078`
- Server: `c668f85940c7cdb3c197fbdcbeceb70ed9106906b380a855557f6459e440c253`

## 2026-12-19: per-CQ notification tracking

**Date:** 2026-12-19 UTC · **Environment:** [Two Standard_F1als_v7 VMs](../../../../archive/v1/bench/azure-mana-rocev2-small/README.md) ·
**Commit:** `a3fee21` plus the uncommitted per-CQ fix (`a3fee21-fd-tracking`).

**V3 went from 0/27 to 25/27 valid runs, with no client timeouts.** The
[FD driver](../../../../design/rdma-io-v3/completion-modes.md) still drains before
arming, but it now tracks outstanding notification requests independently
for each CQ. This release build used no watchdog, instrumentation or
provider-specific workaround.

V1 completed 27/27 attempts. The 52 valid samples contained 2,506,310
measured requests with zero request errors. In two v3 credit-ring gRPC
attempts the client finished but the server reported work completion
status 21, vendor error 1023. The runner rejected both. This error also
occurred in the [pre-optimization control](#completed-measurements-and-control).

Medians of three runs per API, except for the single valid v3 credit-ring
gRPC run. CPU and p99 pairs are **v1 / v3**. These are short, matched-load
comparisons, not peak rates. V1 credit-ring echo still stalled; its median
recorded CPU time was zero ticks, so CPU/op is not meaningful.

| Workload | Transport | In flight | v1 req/s | v3 req/s | Change | Client CPU µs/op | p99 µs |
|---|---|---:|---:|---:|---:|---:|---:|
| Stream echo | SEND/RECV | 8 | 21,801.8 | 23,611.6 | +8.3% | 4.217 / 4.121 | 375 / 349 |
| Stream echo | Read-ring | 4 | 11,995.0 | 12,308.0 | +2.6% | 3.112 / 4.647 | 340 / 336 |
| Stream echo | Credit-ring | 4 | 26.4 | 10,563.4 | v1 stalled | n/r / 12.524 | 657,919 / 565 |
| gRPC | SEND/RECV | 8 | 18,448.2 | 18,265.4 | -1.0% | 22.291 / 22.118 | 508 / 523 |
| gRPC | Read-ring | 4 | 10,071.4 | 11,596.8 | +15.1% | 11.753 / 12.935 | 422 / 376 |
| gRPC | Credit-ring | 4 | 1,665.0 | 7,888.2 | Incomplete | 18.304 / 22.565 | 634 / 659 |
| HTTP/1.1 | SEND/RECV | 1 | 2,944.4 | 2,706.4 | -8.1% | 14.944 / 17.736 | 373 / 376 |
| HTTP/1.1 | Read-ring | 1 | 2,827.8 | 2,571.6 | -9.1% | 11.316 / 17.888 | 362 / 397 |
| HTTP/1.1 | Credit-ring | 1 | 3,032.0 | 3,234.2 | +6.7% | 12.541 / 19.884 | 389 / 324 |

**Command:** same single-connection, one-worker, 64 B loads and queue
settings as [the original rerun](#reproducing-the-rerun), without reboots:

```sh
just deploy-bench
just BENCH_OUT="$PWD/build/stream-apis-fd-track" bench-collect profile=smoke api_versions=v1,v3 transports=send-recv in_flight=8 repeats=3 duration=5 warmup=2 reboot=never commit=a3fee21-fd-tracking
just BENCH_OUT="$PWD/build/stream-apis-fd-track" bench-collect profile=smoke api_versions=v1,v3 transports=read-ring in_flight=4 repeats=3 duration=5 warmup=2 reboot=never commit=a3fee21-fd-tracking
just BENCH_OUT="$PWD/build/stream-apis-fd-track" bench-collect profile=smoke api_versions=v1,v3 transports=credit-ring in_flight=4 repeats=3 duration=5 warmup=2 reboot=never commit=a3fee21-fd-tracking
```

The credit-ring collection stopped at `00003-2`. The remaining seven
attempts ran individually through the same playbook without replacing
failures. The local `build/stream-apis-fd-track/attempts.csv` indexes all
54 attempts. Release SHA-256 verified on both hosts before and after:

- Client: `04ce37f6f6d43c91572a26da922124a602a29e725b605b87a0cb6fa1ae79d271`
- Server: `3811bcac7e95035c058d5a8e2af7d6e41a6213cba34b25167688e9ffad602d87`

## 2026-12-19: after receive sizing and FD notification changes

**Date:** 2026-12-19 UTC · **Environment:** [Two Standard_F1als_v7 VMs](../../../../archive/v1/bench/azure-mana-rocev2-small/README.md) ·
**Commit:** `a3fee21` · **Control:** `b990e50`

**On `a3fee21`, v1 completed 27/27 attempts and v3 completed 0/27.**
There is no valid v3 throughput or speedup for this revision. V1 completed
1,158,677 measured requests with zero reported request errors, although
credit-ring echo still stalled. On v3, three SEND/RECV echoes timed out,
six ring echoes reported a connection failure, and all 18 TLS attempts
hit the runner's 38 s client deadline.

To isolate the change, we repeated the v3 workloads on `b990e50`, which
includes the same SEND/RECV sizing fix but predates the [drain-before-arm
change](https://github.com/youyuanwu/rust-rdma-io/commit/e8d409011812dca40fec736d9ddc75204f84cc0e).
**The control completed 26/27 attempts** with 1,380,067 measured requests
and zero reported request errors. One HTTP/1.1 credit-ring run failed the
server exit check (work completion status 21, vendor error 1023).

Two extra v3 SEND/RECV echo probes on `a3fee21` timed out at about 10 s:
one immediately after rebooting both VMs and one after restoring `a3fee21`
following the control. All three identical control probes completed.
The only Rust differences between these builds were in [CQ polling](../../../../../rdma-io/src/v3/completion.rs)
and [FD notifications](../../../../../rdma-io/src/v3/completion/fd.rs). The
[notification investigation](#lost-cq-notifications-on-mana) below isolates
the stall from the change to SEND/RECV queue sizes.

### Lost CQ notifications on MANA

The v3 FD driver shares one completion channel between the send and receive
queues. Notification requests are one-shot **per queue**. An event on one
queue does not consume the other queue's request. On `a3fee21`, after
draining both queues to empty, `sweep_or_arm` requested notifications on
both, even if one still had an outstanding request. The earlier arm-before-poll loop also rearmed
both queues, but the change in polling order exposed the problem reliably.

On these hosts, Ubuntu `ibverbs-providers` `50.0-2ubuntu0.2` includes the
[MANA doorbell implementation](https://github.com/linux-rdma/rdma-core/commit/a8e4f0f77d4acd8ecf776f08ca6b3d1e3f220969)
that can report `head + 1` when rearmed without consuming another entry.
That can put the reported index ahead of the producer. Upstream describes
the resulting rejected arm and missing event in its [lost-notification
fix](https://github.com/linux-rdma/rdma-core/commit/2e9811b6e7feaa33db8b65ca652a6cbccbe7ce11).
The immediate post-arm poll only catches completions already visible then.
If one arrives later without an event, the driver stays parked.

We tested two modes of a temporary diagnostic build on the same hosts,
separately from the results above:

- **Watchdog:** under the original arming policy, an extra 100 ms timer
  checked queues parked for at least 50 ms. In one depth-eight SEND/RECV
  echo run, 18 checks found work (11 client, 7 server). In all 17 captured
  snapshots, the channel fd was not readable before or after the poll and
  each queue that advanced had last been armed one entry ahead of its head.
  The extra poll restored progress but introduced long pauses.
- **Per-queue tracking, no timer:** keep the drain-first policy, request a
  notification only if that CQ has none outstanding, and clear only the
  emitting CQ's flag on event consumption. Keep the post-arm recheck.
  Repeating the same nine loads three times produced **26/27 valid runs**,
  1,322,086 measured requests and no client timeouts. One credit-ring gRPC
  server returned work completion status 21, vendor error 1023. That error
  also appeared in the earlier control and remains unexplained.

These diagnostic runs are separate from the [uninstrumented fix](#2026-12-19-per-cq-notification-tracking).
Raw probe logs are in the local `build/mana-fd-probe-7FNyk0Cr/runs/` archive.

### Completed measurements and control

The **v3 rates below are from the control only**, not `a3fee21`. CPU and
p99 pairs are v1 on `a3fee21` / v3 on `b990e50`. Each value is the median
of three completed runs except v3 HTTP/1.1 credit-ring (two). The stalled
v1 credit-ring echo samples recorded zero CPU ticks, not zero work.

| Workload | Transport | In flight | v1 main req/s | v3 main completed | v3 control req/s | Client CPU µs/op | p99 µs |
|---|---|---:|---:|---:|---:|---:|---:|
| Stream echo | SEND/RECV | 8 | 22,931.0 | 0/3 | 22,280.4 | 4.197 / 6.044 | 406 / 371 |
| Stream echo | Read-ring | 4 | 12,702.6 | 0/3 | 11,666.4 | 3.292 / 6.695 | 353 / 354 |
| Stream echo | Credit-ring | 4 | 17.4 | 0/3 | 10,593.2 | n/r / 13.782 | 1,314,815 / 538 |
| gRPC | SEND/RECV | 8 | 20,315.2 | 0/3 | 21,479.8 | 22.052 / 20.967 | 461 / 517 |
| gRPC | Read-ring | 4 | 10,481.6 | 0/3 | 9,666.4 | 11.932 / 13.146 | 406 / 434 |
| gRPC | Credit-ring | 4 | 1,872.4 | 0/3 | 7,112.4 | 18.159 / 23.638 | 697 / 726 |
| HTTP/1.1 | SEND/RECV | 1 | 2,567.8 | 0/3 | 2,812.6 | 14.691 / 17.815 | 397 / 378 |
| HTTP/1.1 | Read-ring | 1 | 2,828.4 | 0/3 | 2,958.4 | 10.631 / 18.929 | 359 / 346 |
| HTTP/1.1 | Credit-ring | 1 | 2,969.8 | 0/3 | 3,002.6 | 13.262 / 22.647 | 461 / 347 |

### Reproducing the rerun

One worker per VM, one connection, 64 B, 2 s warmup and 5 s measurement.
Both peers used the same revision and API. Read-ring used a pipeline of 16
and credit-ring a window of seven. SEND/RECV now requests queues sized to
the buffer pools: nine send and 16 receive entries at depth eight.

**Command:** workload plans for `a3fee21`:

```sh
just deploy-bench
just BENCH_OUT="$PWD/build/stream-apis-a3fee21" bench-collect profile=smoke api_versions=v1,v3 transports=send-recv in_flight=8 repeats=3 duration=5 warmup=2 reboot=never
just BENCH_OUT="$PWD/build/stream-apis-a3fee21" bench-collect profile=smoke api_versions=v1,v3 transports=read-ring,credit-ring in_flight=4 repeats=3 duration=5 warmup=2 reboot=never
```

After the collector stopped at the first failure, a local driver ran the
remaining points individually through the same [playbook](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/e2e/playbooks/bench_run.yml).
The client VM was restarted before deployment to recover SSH. Both VMs
were restarted between SEND/RECV and ring tests for the isolation probe.
The control used the same v3 points on both peers. No failed measurement
was replaced. The local `build/stream-apis-a3fee21/attempts.csv` indexes
all 81 scheduled attempts; the two extra probes are excluded.

## 2026-12-18: before receive sizing and FD notification changes

**Date:** 2026-12-18 UTC · **Environment:** [Two Standard_F1als_v7 VMs](../../../../archive/v1/bench/azure-mana-rocev2-small/README.md) ·
**Commit:** `614e1f3` plus the uncommitted stream benchmark, provider and server changes.

At one connection, **v3 used more client CPU per request** in every comparison
with measurable CPU time. SEND/RECV throughput was 3.4–4.2% lower on v3, but
the three-run ranges overlapped for every workload. The clearest difference
was credit-ring echo: v1 repeatedly stalled, while v3 sustained about 12,500
requests/s. Neither version completed all three credit-ring gRPC runs.

### Throughput

**51 of 54 attempts completed** with zero request errors: 1,098,005 requests
on v1 and 1,301,774 on v3. The three timeouts produced no measurements.
Rates are medians of completed runs, with the minimum and maximum in
parentheses. Change is relative to v1 **within the same row**. The depths
differ across transports, so this is not a [peak throughput ranking](../../../../archive/v1/bench/azure-mana-rocev2-small/scoreboard.md).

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

### Latency and client resources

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
  1.31 s. The v3 maxima were below 1.7 ms. The [CPU sampler](../../../../../tests/rdma-io-bench/src/metrics.rs)
  recorded zero CPU ticks in all three stalled v1 windows, so CPU cost is
  marked `n/r`, not interpreted as zero work.
- **Credit-ring gRPC:** two v1 attempts and one v3 attempt hit the 38 s
  client deadline. The v3 server also needed forced termination after its
  shutdown grace period. With only one v1 and two v3 completions, a throughput
  ratio would be misleading. These runs do not identify the cause of the stalls.
- **SEND/RECV gRPC:** p99 was below 600 µs in every run, yet both versions
  recorded individual requests lasting 657–670 ms. The median p99 alone
  does not capture these pauses.

### Method and reproduction

Each attempt used one worker per VM, one connection, a 64 B payload, 2 s
warmup and 5 s measurement. Both endpoints ran the **same API**. Echo used
`stream-echo`, not raw message echo. gRPC and HTTP/1.1 used the same OpenSSL
and application stacks on both APIs. HTTP/1.1 always used depth one.
Rings used 1,500 B messages, a read-ring pipeline of 16 or a credit-ring
window of seven on both endpoints. Matching application load does not imply
identical hardware queue sizes: v3 SEND/RECV used the default 16-entry QP
queues with the v1 buffer counts.

The [runner](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/e2e/playbooks/bench_run.yml) checked server exit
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
