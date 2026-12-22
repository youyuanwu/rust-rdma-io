# Ubuntu 26.04 on single-core Azure MANA

**2026-12-21:** All 79 runs completed with 128,743,874 measured requests,
zero request errors and no recovery reboots. Both hosts returned to their
idle RDMA resource counts. These runs followed [hardware setup](../../../../../tests/e2e/azure/README.md),
including raising the benchmark user's locked-memory limit from 8 MiB to
242,309 KiB. Before that change, 64-connection gRPC setup failed with `ENOMEM`.

Two `Standard_F1als_v7` VMs ran Ubuntu 26.04.1 LTS, `7.0.0-1024-azure`
and stock `ibverbs-providers` `61.0-2ubuntu3`. The x86-64 release binaries
were built on Ubuntu 24.04 at `8d3739c`. Each endpoint used one Tokio worker.
Load is connections x requests in flight per connection. CPU is client
microseconds per measured request, not total host CPU.

## Matched Ubuntu 24.04 and 26.04 runs

At 64 x 1, all six TLS workloads delivered 1.5-5.4% more requests/s with
0.7-2.5% less CPU per request. SEND/RECV stream echo was slightly slower.
These are separate deployments, not an isolated OS experiment: VM placement,
kernel, provider and background activity can all affect the results.

Both endpoints' binary hashes matched the archived Ubuntu 24.04 build at
`68e279d`. Shared FD, 64 B, 2 s warmup, 5 s measured. Values are medians
of three new runs and four old runs (three old runs for 64 x 1 echo).

| Workload | Transport | Load | 24.04 req/s | 26.04 req/s | 24.04 CPU/op | 26.04 CPU/op |
|---|---|---|---:|---:|---:|---:|
| Stream echo | SEND/RECV | 4 x 4 | 49,791 | 47,953 | 5.103 | 5.282 |
| Stream echo | SEND/RECV | 64 x 1 | 196,010 | 195,073 | 4.592 | 4.674 |
| gRPC | SEND/RECV | 64 x 1 | 82,314 | 83,830 | 12.051 | 11.905 |
| gRPC | Read-ring | 64 x 1 | 74,014 | 77,997 | 13.127 | 12.795 |
| gRPC | Credit-ring | 64 x 1 | 68,909 | 70,216 | 14.359 | 14.185 |
| gRPC | Credit-ring | 16 x 4 | 90,688 | 93,369 | 10.840 | 10.646 |
| HTTP/1.1 | SEND/RECV | 64 x 1 | 175,538 | 178,158 | 5.628 | 5.591 |
| HTTP/1.1 | Read-ring | 64 x 1 | 169,260 | 173,434 | 5.863 | 5.731 |
| HTTP/1.1 | Credit-ring | 64 x 1 | 148,523 | 151,326 | 6.639 | 6.582 |

Three more runs of read-ring stream echo at 64 x 1 gave 193,468 req/s
and 4.828 CPU/op. The earlier comparison used different binaries (`950e143`),
so it is excluded from the table.

## Selected loads versus the historical scoreboard

The other 49 runs used a 3 s warmup and 10 s measurement. The table compares
the fastest sample tested here with the fastest [historical sample](../../../../archive/v1/bench/azure-mana-rocev2-small/scoreboard.md)
for each workload, using the CPU cost of those exact samples. This was not
a full sweep. The earlier implementation used raw echo rather than a byte
stream and pinned workers for the 64 B echo and HTTP/1.1 winners. The gaps
below are **not** attributable to the OS alone.

| Workload | Payload | New Shared FD transport | Load | Old req/s | New req/s | Old CPU/op | New CPU/op |
|---|---:|---|---|---:|---:|---:|---:|
| gRPC | 64 B | SEND/RECV | 2 x 64 | 130,121 | 141,402 | 7.601 | 7.030 |
| gRPC | 8 KiB | Read-ring | 8 x 4 | 44,024 | 49,450 | 22.192 | 20.081 |
| HTTP/1.1 | 64 B | SEND/RECV | 64 x 1 | 187,506 | 180,338 | 5.301 | 5.512 |
| HTTP/1.1 | 8 KiB | SEND/RECV | 64 x 1 | 98,549 | 144,517 | 10.066 | 6.864 |
| Echo | 64 B | SEND/RECV | 8 x 64 | 1,439,615 | 834,013 | 0.688 | 1.199 |
| Echo | 8 KiB | SEND/RECV | 8 x 16 | 300,427 | 343,194 | 3.309 | 2.780 |

For 64 B SEND/RECV gRPC, **2 x 64** beat 8 x 64 on both median throughput
(140,101 vs 133,500 req/s) and median p99 (1,146 vs 36,319 microseconds).
The 8 KiB runs varied more: HTTP/1.1 SEND/RECV ranged from 62,184 to
144,517 req/s across five runs, including a dip during VM extension
provisioning. Its median was 143,389 req/s.

To reproduce the fastest gRPC load after `just deploy-bench`:

```sh
just BENCH_OUT="$PWD/build/grpc-2x64/pass1" run-bench mode=rh2 \
    transport=send-recv completion_mode=shared-fd connections=2 in_flight=64 \
    threads=1 payload=64 warmup=3 duration=10 min_available_mb=256 save_logs=true
```

Use a fresh output directory per run. Set `ring_max_msg=9216` for framed
8 KiB ring workloads and `ring_queue_depth=7` for credit-ring. Each load
ran three times, with two extra passes for 8 KiB loads and 64 B HTTP/1.1
read-ring. All used shared FD except the 8 x 256 read-ring stream echo
check, which used dedicated FD.
