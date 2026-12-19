# Local RXE: v1 vs v3 stream performance and CPU cost

**At eight requests in flight, v3 delivered 56% more SEND/RECV echoes and
37% more read-ring echoes per second than v1, using less client CPU per
request.** At depth one, v3 was faster but used more CPU. At depth 32,
v1 had a small throughput and tail-latency advantage.

This is a comparison of two APIs at the **same application load**, not a
transport scoreboard. RXE implements RDMA in software on the same host.
The kernel work measured here is not representative of hardware offload.
The [single-core MANA comparison](azure-mana-rocev2-small/stream-apis.md)
covers both the earlier build and a rerun after the receive sizing and FD
changes below. The v3 timeouts in that rerun did not occur on local RXE.

## Results

### 2026-12-19 — Matched stream echo

- **Date:** 2026-12-19 UTC
- **Environment:** One Linux x86-64 host, AMD EPYC 7763, 8 logical CPUs,
  kernel `7.0.0-1020-azure`, rdma-core `50.0-2ubuntu0.2`, Rust `1.100.1`.
  RXE `rxe0/1` on `eth0`, server pinned to CPU 4 and client to CPU 6
  (different physical cores).
- **Commit:** Recorded as `b990e50-dirty`, with the drain-first FD change
  subsequently committed as `e8d4090`.
- **Command:** See [reproduction and archives](#reproduction-and-archives).

Both endpoints used the same API, release binaries, one Tokio worker each,
one connection and 64-byte `stream-echo` requests without TLS. Depth is
requests in flight, not QP depth. SEND/RECV used 64 KiB slots. Rings used
1,500-byte messages, a read-ring pipeline of `max(16, 2 * depth)` or a
credit window of seven.

The [local runner](../../tests/benchv3/README.md#local-rxe-stream-comparison)
reversed API order on alternate repeats. Each cell is the median of three
runs with 2 s warmup and 5 s measurement. Paired cells are **v1 / v3**.
CPU is client user plus system time per completed request, including the
v3 driver and protocol tasks. Latencies are medians of per-run percentiles.

| Transport | Depth | v1 req/s | v3 req/s | Change | CPU µs/op | p50 µs | p99 µs |
|---|---:|---:|---:|---:|---:|---:|---:|
| SEND/RECV | 1 | 15,547.2 | 17,321.0 | +11.4% | 21.869 / 30.945 | 58 / 48 | 85 / 88 |
| SEND/RECV | 4 | 51,933.4 | 76,434.8 | +47.2% | 9.397 / 10.632 | 73 / 45 | 109 / 93 |
| SEND/RECV | 8 | 110,705.4 | 172,204.0 | +55.6% | 6.615 / 5.691 | 67 / 40 | 100 / 79 |
| SEND/RECV | 16 | 195,609.4 | 215,195.6 | +10.0% | 5.188 / 4.639 | 77 / 69 | 111 / 109 |
| SEND/RECV | 32 | 234,305.4 | 226,033.8 | -3.5% | 4.384 / 4.406 | 132 / 137 | 166 / 189 |
| Read-ring | 1 | 15,305.6 | 17,021.8 | +11.2% | 21.008 / 31.724 | 56 / 48 | 84 / 88 |
| Read-ring | 4 | 61,455.2 | 78,412.0 | +27.6% | 8.798 / 10.534 | 60 / 44 | 95 / 93 |
| Read-ring | 8 | 122,969.4 | 168,187.4 | +36.8% | 6.270 / 5.831 | 62 / 41 | 96 / 83 |
| Read-ring | 16 | 219,174.8 | 213,447.4 | -2.6% | 4.550 / 4.638 | 68 / 68 | 107 / 115 |
| Read-ring | 32 | 231,334.4 | 216,890.8 | -6.2% | 4.291 / 4.580 | 133 / 140 | 176 / 208 |
| Credit-ring | 1 | 14,817.0 | 18,026.0 | +21.7% | 18.786 / 34.948 | 64 / 47 | 96 / 88 |
| Credit-ring | 4 | 6.6 | 87,205.4 | v1 stalled | n/r / 10.756 | 703,999 / 40 | 1,407,999 / 85 |

All 72 attempts completed with zero reported request errors. **Completion
did not mean uninterrupted progress:** each v1 credit-ring depth-four run
recorded 11 receiver-not-ready (RNR) errors and only 33–98 measured
replies. The CPU sampler recorded zero ticks, not evidence of zero cost.
No other run recorded an RNR error. Counters cover the entire RXE link,
including setup and warmup. These results do not establish the cause of
the earlier MANA gRPC timeouts.

## Where the CPU time went

On `e8d4090`, a separate 48-run sweep measured SEND/RECV and read-ring at
four depths with the same load and three repeats per API. The benchmark
reported total CPU over 5 s. A temporary observer sampled user and system
ticks from `/proc/<pid>/stat` for 4 s inside that window, normalizing by
the run's measured rate. The differences below are **v3 minus v1** in
client µs/op. Independent sample windows and medians mean the components
need not sum exactly to the difference in totals.

| Transport | Depth | v1 total | v3 total | User difference | Kernel difference |
|---|---:|---:|---:|---:|---:|
| SEND/RECV | 1 | 22.311 | 32.027 | +6.47 | +3.75 |
| SEND/RECV | 4 | 9.853 | 10.697 | +2.15 | -1.06 |
| SEND/RECV | 8 | 6.434 | 5.689 | +1.23 | -2.00 |
| SEND/RECV | 32 | 4.398 | 4.576 | +1.29 | -1.12 |
| Read-ring | 1 | 20.724 | 30.291 | +5.53 | +4.46 |
| Read-ring | 4 | 8.818 | 10.537 | +2.13 | -0.28 |
| Read-ring | 8 | 6.143 | 5.819 | +1.28 | -1.51 |
| Read-ring | 32 | 4.504 | 4.663 | +1.28 | -0.97 |

**Depth one: notification and scheduling costs.** Separate process-scoped
`perf stat` runs on read-ring counted about 2.09 / 3.91 `ioctl` calls,
1.96 / 3.71 `read` calls and 1.14 / 1.81 `epoll_wait` calls per reply
(v1 / v3). Sampled stacks linked the ioctls to `ibv_cmd_req_notify_cq`
and reads to `ibv_get_cq_event`. The [v1 stream](../../rdma-io/src/async_stream.rs)
generally reaps SEND completions on backpressure. The
[v3 driver](../../rdma-io/src/v3/driver.rs) handles both queues independently
of application demand. This can wake the driver for a local completion
before the reply arrives.

**Deeper pipelines: less kernel work, persistent userspace cost.** At
depth 32 the corresponding ioctl counts fell to 0.40 / 0.10 per reply.
The kernel savings offset most, but not all, of v3's extra userspace work.
Both transports showed about 1.3 µs/op more userspace time at depths 8 and
32. The common execution engine is a better first place to investigate
than the read-ring wire protocol.

In separate read-ring `perf record` runs, Tokio runtime and scheduling
accounted for about 26% of v3 userspace samples at depth one. At depth
32, submission, registry and ticket handling accounted for about 23%;
Tokio accounted for 16%. Direct libc allocator functions accounted for
under 2% at both depths. These are approximate shares of sampled instruction
pointers, not estimates of the savings from removing any one component.
They do not include all ownership costs such as reference counting.

## Changes and experiments

- **Receive headroom (`b990e50`).** With eight requests in flight, both
  peers could release eight slots and send again before the driver reposted
  them. In three short trials per setting, increasing only one peer from
  10 to 16 receive slots still produced 18 RNR errors. Increasing both
  raised median v3 throughput from 644 to 136,453 req/s with zero RNR
  errors. Depth-sized streams now use `max(8, 2 * depth)` receive slots
  and v3 requests queues matching its pools. This is headroom for echo,
  not flow control for arbitrary byte streams.
- **Drain before arming (`e8d4090`).** The [FD driver](../../rdma-io/src/v3/completion/fd.rs)
  polls both queues first. Only after an empty sweep does it arm both
  queues and immediately recheck them before parking. The recheck catches
  completions racing with arming. Compared with the previous v3 read-ring
  sweep at depth eight, throughput rose from 132,529 to 168,187 req/s and
  CPU fell from 7.395 to 5.831 µs/op. Tracking each queue's armed state
  separately did not consistently improve on this approach.
- **Not retained.** Suppressing writer wakeups after successful writes
  gave no consistent benefit in 16 paired trials. In a separate runtime
  comparison, switching both processes from Tokio's one-worker multithread
  runtime to `current_thread` increased median v3 read-ring CPU/op by
  21% at depth one and 14% at depth four. Neither experiment changed the
  shipped runtime or protocol.

Next, measure [registry dispatch and receipt release](../../rdma-io/src/v3/registry.rs)
and [ticket collection](../../rdma-io/src/v3/submitted.rs) separately.
Check any optimization against cancellation, early completion and teardown
tests. Repeat on hardware and with larger payloads and multiple connections
before generalizing these results.

## Reproduction and archives

The four matched collections recorded these commands. The `baseline=`
arguments add a previous-v3 comparison; omit them on a fresh checkout.
They do not affect the v1/v3 workload.

```sh
just bench-local transport=read-ring in_flight=1,4,8,16,32 device=rxe0 baseline=build/bench/local-rxe/20261218T233419.287627Z
just bench-local transport=send-recv in_flight=4,8,16 device=rxe0 baseline=build/bench/local-rxe/20261218T231559.954879Z
just bench-local transport=send-recv in_flight=1,32 device=rxe0
just bench-local transport=credit-ring in_flight=1,4 device=rxe0
```

Local archives under `build/bench/local-rxe/`, in command order:
`20261219T000308.320526Z`, `20261219T000645.947061Z`,
`20261219T001430.643137Z`, `20261219T001556.250720Z`. The runner records
the plan, CPU placement, raw results, logs, CSV and report. The profiling
and experimental probes were temporary and are not part of `bench-local`.
