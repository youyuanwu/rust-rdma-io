# Single-core Azure MANA: RDMA vs TCP

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](README.md#hardware-exclusions).

Each peak uses the metrics of that exact sample. The read-ring excerpts show adjacent connection counts at the winning mode and depth. Use the detail pages for all repeats. Do not compare absolute rates with other hardware environments.

## Findings

On this one-core pair, an RDMA path recorded the highest throughput in all six
throughput sweeps. The winning path depended on the workload. Pinned read-ring
park led 64 B echo at 1.44 million requests/s (8.5× the TCP peak), while
send-recv led 8 KiB echo at 300,427 requests/s (3.8× TCP). Both echo winners
were at the largest eligible connection count for their depth, so these are
measured bests, not established ceilings.

For gRPC, read-ring reached 2.18× TCP throughput at 64 B and 2.54× at 8 KiB.
The highest rate was not always the best latency choice. At 64 B and depth 64,
two connections delivered 128,822 requests/s with 1,387 µs p99, within 1% of
the four-connection peak of 130,121 requests/s with 10,055 µs p99. The tail
latency difference held across all three repeats: 1,387–1,571 µs versus
9,383–10,191 µs.

HTTP/1.1 gained the most from pinned busy-poll at 64 B: 187,506 requests/s
at 64 connections, using essentially the whole client core. At 8 KiB the
best read-ring and send-recv samples were within 1.2% of each other.

## [Echo, 64 B](echo/message-rate-64b.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 1,103,014.4 | 0.897 | 0.989 | 604 | 10.8× | 0.1× | 654% |
| echo-park | 1,439,614.7 | 0.688 | 0.991 | 2919 | 14.1× | 0.2× | 853% |
| credit-ring | 796,821.2 | 1.242 | 0.990 | 1996 | 7.8× | 0.2× | 472% |
| tcp | 168,697.3 | 5.868 | 0.990 | 1033 | - | - | baseline |

Peak configs: send-recv 8x64 (2026-12-17, 00015-2); echo-park 8x256 (2026-12-17, 00091-1); credit-ring 4x256 (2026-12-17, 00114-3); tcp 8x16 (2026-12-17, 00131-2).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 2x256 | echo-park | 1,021,144.4 | 0.835 | 0.853 | 394 | 893 | 11.0 | 0.5228 | 2026-12-17 `00089-1` |
| 4x256 | echo-park | 1,402,678.7 | 0.705 | 0.989 | 579 | 1381 | 12.6 | 0.7182 | 2026-12-17 `00090-1` |
| 8x256 | echo-park | **1,439,614.7** | 0.688 | 0.991 | 1205 | 2919 | 14.9 | 0.7371 | 2026-12-17 `00091-1` |

## [Echo, 8 KiB](echo/large-payload-8kib.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 300,427.4 | 3.309 | 0.994 | 523 | 3.7× | 0.2× | 381% |
| read-ring | 101,895.6 | 6.899 | 0.703 | 854 | 2.0× | 0.4× | 129% |
| credit-ring | 149,703.9 | 6.159 | 0.922 | 1067 | 2.0× | 0.5× | 190% |
| tcp | 78,932.9 | 12.403 | 0.979 | 2231 | - | - | baseline |

Peak configs: send-recv 8x16 (2026-12-17, 00159-1); read-ring 8x8 (2026-12-17, 00171-1); credit-ring 8x16 (2026-12-17, 00191-1); tcp 8x16 (2026-12-17, 00207-2).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 2x8 | echo | 24,992.6 | 10.043 | 0.251 | 465 | 841 | 10.6 | 1.6379 | 2026-12-17 `00169-2` |
| 4x8 | echo | 51,029.8 | 8.779 | 0.448 | 454 | 901 | 11.0 | 3.3443 | 2026-12-17 `00170-3` |
| 8x8 | echo | **101,895.6** | 6.899 | 0.703 | 457 | 854 | 12.3 | 6.6778 | 2026-12-17 `00171-1` |

## [gRPC, 64 B](grpc/throughput-64b.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 103,526.5 | 8.935 | 0.925 | 17759 | 1.9× | 0.3× | 173% |
| read-ring | 130,121.3 | 7.601 | 0.989 | 10055 | 2.2× | 0.4× | 218% |
| credit-ring | 118,744.3 | 8.144 | 0.967 | 4883 | 2.0× | 0.2× | 199% |
| tcp | 59,730.9 | 16.457 | 0.983 | 22511 | - | - | baseline |

Peak configs: send-recv 8x64 (2026-12-17, 00231-3); read-ring 4x64 (2026-12-17, 00254-3); credit-ring 4x64 (2026-12-17, 00278-3); tcp 4x64 (2026-12-17, 00302-1).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x64 | rh2 | 118,699.9 | 8.265 | 0.981 | 531 | 768 | 25.5 | 0.0608 | 2026-12-17 `00252-1` |
| 2x64 | rh2 | 128,821.7 | 7.638 | 0.984 | 985 | 1387 | 35.7 | 0.0660 | 2026-12-17 `00253-1` |
| 4x64 | rh2 | **130,121.3** | 7.601 | 0.989 | 1725 | 10055 | 55.4 | 0.0666 | 2026-12-17 `00254-3` |
| 8x64 | rh2 | 129,101.0 | 7.676 | 0.991 | 1743 | 34239 | 95.7 | 0.0661 | 2026-12-17 `00255-3` |

## [gRPC, 8 KiB](grpc/payload.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 21,333.9 | 33.796 | 0.721 | 1421 | 1.7× | 0.5× | 123% |
| read-ring | 44,024.1 | 22.192 | 0.977 | 1325 | 2.6× | 0.4× | 254% |
| credit-ring | 35,572.1 | 26.847 | 0.955 | 579 | 2.3× | 0.4× | 205% |
| tcp | 17,343.5 | 56.621 | 0.982 | 2999 | - | - | baseline |

Peak configs: send-recv 8x4 (2026-12-17, 00315-1); read-ring 8x4 (2026-12-17, 00327-1); credit-ring 8x2 (2026-12-17, 00335-3); tcp 8x4 (2026-12-17, 00351-1).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 2x4 | rh2 | 14,252.0 | 34.451 | 0.491 | 444 | 741 | 17.4 | 0.9340 | 2026-12-17 `00325-3` |
| 4x4 | rh2 | 31,264.7 | 27.763 | 0.868 | 463 | 806 | 19.1 | 2.0490 | 2026-12-17 `00326-3` |
| 8x4 | rh2 | **44,024.1** | 22.192 | 0.977 | 629 | 1325 | 23.7 | 2.8852 | 2026-12-17 `00327-1` |

## [gRPC client CPU and memory](grpc/cpu-memory.md)

The comparison is fixed at one connection, depth one, first pass. The tuning tables retain all depths and RSS measurements.

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 2,888.0 | 21.814 | 0.063 | 354 | 1.1× | 0.8× | 110% |
| read-ring | 2,739.2 | 17.158 | 0.047 | 498 | 1.4× | 1.2× | 104% |
| credit-ring | 2,932.5 | 22.506 | 0.066 | 390 | 1.1× | 0.9× | 112% |
| tcp | 2,621.9 | 24.410 | 0.064 | 420 | - | - | baseline |

Fixed configuration: send-recv 1x1 (2026-12-16, 00208-1); read-ring 1x1 (2026-12-16, 00232-1); credit-ring 1x1 (2026-12-16, 00256-1); tcp 1x1 (2026-12-16, 00280-1).

Client peak RSS (MiB): send-recv 16.5, read-ring 16.3, credit-ring 16.3, tcp 15.2.

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh2 | **2,739.2** | 17.158 | 0.047 | 361 | 498 | 16.3 | 0.0014 | 2026-12-16 `00232-1` |

## [HTTP/1.1, 64 B](h1/throughput-64b.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 118,112.0 | 8.356 | 0.987 | 721 | 1.9× | 0.5× | 184% |
| rh1-busy | 187,506.1 | 5.301 | 0.994 | 426 | 2.9× | 0.3× | 292% |
| credit-ring | 106,824.8 | 9.239 | 0.987 | 1025 | 1.7× | 0.8× | 166% |
| tcp1 | 64,284.4 | 15.307 | 0.984 | 650 | - | - | baseline |

Peak configs: send-recv 64x1 (2026-12-17, 00358-3); rh1-busy 64x1 (2026-12-17, 00372-2); credit-ring 64x1 (2026-12-17, 00386-3); tcp1 32x1 (2026-12-16, 00392-1).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 16x1 | rh1-busy | 52,123.9 | 19.108 | 0.996 | 298 | 390 | 21.0 | 0.0267 | 2026-12-17 `00370-3` |
| 32x1 | rh1-busy | 99,014.0 | 10.029 | 0.993 | 317 | 394 | 26.5 | 0.0507 | 2026-12-17 `00371-2` |
| 64x1 | rh1-busy | **187,506.1** | 5.301 | 0.994 | 342 | 426 | 38.2 | 0.0960 | 2026-12-17 `00372-2` |

## [HTTP/1.1, 8 KiB](h1/large-payload-8kib.md)

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 97,387.1 | 10.094 | 0.983 | 1436 | 2.9× | 0.6× | 294% |
| read-ring | 98,548.5 | 10.066 | 0.992 | 951 | 3.0× | 0.4× | 297% |
| credit-ring | 89,726.6 | 11.056 | 0.992 | 1151 | 2.7× | 0.5× | 271% |
| tcp1 | 33,167.3 | 29.758 | 0.987 | 2479 | - | - | baseline |

Peak configs: send-recv 64x1 (2026-12-17, 00400-3); read-ring 64x1 (2026-12-17, 00407-2); credit-ring 64x1 (2026-12-17, 00414-3); tcp1 64x1 (2026-12-16, 00421-1).

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 16x1 | rh1 | 43,886.0 | 12.259 | 0.538 | 357 | 452 | 21.7 | 2.8761 | 2026-12-16 `00405-1` |
| 32x1 | rh1 | 81,037.8 | 10.896 | 0.883 | 393 | 522 | 27.4 | 5.3109 | 2026-12-17 `00406-3` |
| 64x1 | rh1 | **98,548.5** | 10.066 | 0.992 | 625 | 951 | 40.1 | 6.4585 | 2026-12-17 `00407-2` |

## Coverage

Collected means at least one clean sample, not a completed sweep. Pending means no clean sample yet. N/A means the transport has no such mode.

| workload | send-recv | read-ring | credit-ring | TCP |
|---|:---:|:---:|:---:|:---:|
| Echo, 64 B | ✅ | ✅ | ✅ | ✅ |
| Echo busy-poll | — N/A | ✅ | — N/A | ✅ |
| Echo pinned park | — N/A | ✅ | — N/A | ✅ |
| Echo, 8 KiB | ✅ | ✅ | ✅ | ✅ |
| gRPC, 64 B | ✅ | ✅ | ✅ | ✅ |
| gRPC, 8 KiB | ✅ | ✅ | ✅ | ✅ |
| gRPC client CPU and memory | ✅ | ✅ | ✅ | ✅ |
| HTTP/1.1, 64 B | ✅ | ✅ | ✅ | ✅ |
| HTTP/1.1 pinned workers | — N/A | ✅ | — N/A | ✅ |
| HTTP/1.1, 8 KiB | ✅ | ✅ | ✅ | ✅ |

Total completed requests in clean samples: **1,552,240,898**.

## Missing measurements and recovery

Of 412 eligible configurations, 401 had three clean repeats, five had two,
three had one and three had none. The three with **no clean repeat** were all
gRPC credit-ring: 64 B at 8×8 and 8 KiB at 4×4 and 8×4. Missing samples are
not zero-throughput observations.

Of 29 first-attempt timeouts, 10 succeeded after reboot. The other 19 retries
all used gRPC credit-ring: 18 timed out again and one failed to connect.
The deadlines alone do not distinguish a connection stall from a data-path
hang. One additional send-recv echo sample reported a request error and was
excluded. The controller also resumed once after SSH stalled **before** a
sample started; that interruption did not require a reboot.

### Unsuccessful samples

- 2026-12-17T00:40:45 UTC: failure for `00338-1` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T02:42:56 UTC: failure for `00339-1` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T02:57:57 UTC: failure for `00265-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:06:32 UTC: failure for `00266-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:15:31 UTC: failure for `00267-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:53:11 UTC: failure for `00270-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T07:59:33 UTC: failure for `00337-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:16:16 UTC: failure for `00338-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:33:14 UTC: failure for `00339-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:05:33 UTC: failure for `00267-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:19:04 UTC: failure for `00268-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:54:54 UTC: failure for `00271-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T15:29:15 UTC: invalid for `00017-2` (`just run-bench mode=echo transport=send-recv payload=64 threads=1 connections=2 in_flight=256 duration=10 warmup=3 min_available_mb=256`).
- 2026-12-17T18:31:28 UTC: failure for `00337-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T18:48:54 UTC: failure for `00338-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:06:22 UTC: failure for `00339-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:24:45 UTC: failure for `00265-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:43:24 UTC: failure for `00267-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T20:07:41 UTC: failure for `00269-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T20:21:55 UTC: failure for `00270-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T00:22:24 UTC: reboot for `00337-1` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T00:38:41 UTC: reboot for `00338-1` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T02:40:46 UTC: reboot for `00339-1` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T02:55:51 UTC: reboot for `00265-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:04:27 UTC: reboot for `00266-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:13:17 UTC: reboot for `00267-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:26:54 UTC: reboot for `00268-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T03:50:58 UTC: reboot for `00270-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T04:04:30 UTC: reboot for `00271-1` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T07:40:57 UTC: reboot for `00336-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T07:57:23 UTC: reboot for `00337-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:13:55 UTC: reboot for `00338-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:30:50 UTC: reboot for `00339-2` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:46:03 UTC: reboot for `00265-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T08:54:34 UTC: reboot for `00266-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:03:16 UTC: reboot for `00267-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:16:52 UTC: reboot for `00268-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T09:52:30 UTC: reboot for `00271-2` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T15:11:20 UTC: reboot for `00230-2` (`just run-bench mode=rh2 transport=send-recv payload=64 threads=1 connections=4 in_flight=64 duration=10 warmup=3 min_available_mb=256`).
- 2026-12-17T18:11:55 UTC: reboot for `00336-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T18:28:48 UTC: reboot for `00337-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T18:46:09 UTC: reboot for `00338-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:03:34 UTC: reboot for `00339-3` (`just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:12:50 UTC: reboot for `00264-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=1 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:22:06 UTC: reboot for `00265-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:31:20 UTC: reboot for `00266-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T19:40:28 UTC: reboot for `00267-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T20:05:34 UTC: reboot for `00269-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
- 2026-12-17T20:18:52 UTC: reboot for `00270-3` (`just run-bench mode=rh2 transport=credit-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`).
