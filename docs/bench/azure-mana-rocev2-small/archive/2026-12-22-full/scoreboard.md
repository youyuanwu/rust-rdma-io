# Single-core Azure MANA: v3 streams vs TCP

**All 1,860 scheduled samples completed** on 2026-12-21–22 UTC: 810 dedicated FD, 780 SharedFd and 270 TCP. One connection timeout required a recovery reboot of both VMs and a retry.

[Environment, grid and exclusions](README.md) · [Previous scoreboard](../../../../archive/v1/bench/azure-mana-rocev2-small/scoreboard.md)

Ubuntu 26.04.1 LTS, `ba1e3d7`, one worker per host. The clients recorded 1,581,702,904 measured requests with zero request errors in accepted samples. See [TCP echo shutdown warnings](echo/message-rate-64b.md#tcp-echo-shutdown) and the [rejected attempt](#rejected-attempts). The fixed CPU board reuses gRPC samples.

## Findings

SharedFd recorded the highest throughput in all six sweeps. SEND/RECV
led five; read-ring led 8 KiB gRPC. These are the fastest samples in
this grid, not hardware ceilings.

| Workload | Winning SharedFd path | Load | RDMA req/s | TCP req/s | RDMA / TCP | RDMA CPU/op (µs) |
|---|---|---|---:|---:|---:|---:|
| Stream echo, 64 B | SEND/RECV | 2×256 | 897,776 | 167,405 | 5.36× | 1.107 |
| Stream echo, 8 KiB | SEND/RECV | 8×16 | 332,954 | 75,645 | 4.40× | 2.805 |
| gRPC, 64 B | SEND/RECV | 2×64 | 148,818 | 60,872 | 2.44× | 6.659 |
| gRPC, 8 KiB | Read-ring | 8×4 | 50,906 | 17,185 | 2.96× | 19.447 |
| HTTP/1.1, 64 B | SEND/RECV | 64×1 | 183,059 | 64,094 | 2.86× | 5.408 |
| HTTP/1.1, 8 KiB | SEND/RECV | 64×1 | 148,401 | 33,308 | 4.46× | 6.705 |

For **64 B gRPC**, SEND/RECV SharedFd at 2×64 delivered 147,590–148,818
requests/s with a p99 of 1,064–1,112 µs across three passes. Increasing to
8×64 reduced throughput to 138,764–139,673 requests/s and raised p99 to
34,431–34,655 µs.

For **64 B HTTP/1.1**, sharing queues at the same SEND/RECV load of 64×1
raised median throughput from 105,577 to 182,606 requests/s and reduced
median client CPU/op from 9.424 to 5.432 µs. Both modes used nearly the
whole client core.

## Reading the tables

Load = connections × in-flight per connection. Rates are requests/s. Client CPU/op and latency are in µs. Cores = client CPU seconds / 10. RSS is the client high-water mark. Gbps counts one direction of application payload.

Each peak uses one clean sample and its own metrics. Summary throughput compares peaks; CPU-eff× (TCP CPU/op ÷ RDMA CPU/op) and p99× (RDMA ÷ TCP) use the fastest TCP sample at the same load. Missing measurements are n/r.

## Coverage

Clean / eligible samples. Each RDMA transport includes both completion modes. TCP is measured once per load per pass.

| Workload | SEND/RECV | Read-ring | Credit-ring | TCP |
|---|---:|---:|---:|---:|
| [Stream echo, 64 B](echo/message-rate-64b.md) | 129/129 | 129/129 | 144/144 | 72/72 |
| [Stream echo, 8 KiB](echo/large-payload-8kib.md) | 96/96 | 96/96 | 96/96 | 48/48 |
| [gRPC, 64 B](grpc/throughput-64b.md) | 144/144 | 144/144 | 144/144 | 72/72 |
| [gRPC, 8 KiB](grpc/payload.md) | 72/72 | 72/72 | 72/72 | 36/36 |
| [HTTP/1.1, 64 B](h1/throughput-64b.md) | 42/42 | 42/42 | 42/42 | 21/21 |
| [HTTP/1.1, 8 KiB](h1/large-payload-8kib.md) | 42/42 | 42/42 | 42/42 | 21/21 |

## [Stream echo, 64 B](echo/message-rate-64b.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 872,263.6 | 1.140 | 0.994 | 661 | 8.7× | 0.1× | 521% |
| send-recv shared-fd | 897,776.3 | 1.107 | 0.994 | 616 | 8.9× | 0.1× | 536% |
| read-ring fd | 752,789.4 | 1.320 | 0.994 | 1519 | 7.5× | 0.3× | 450% |
| read-ring shared-fd | 776,336.6 | 1.284 | 0.997 | 899 | 7.7× | 0.2× | 464% |
| credit-ring fd | 92,031.4 | 6.009 | 0.553 | 1008 | 1.6× | 0.1× | 55% |
| credit-ring shared-fd | 95,882.6 | 4.923 | 0.472 | 829 | 2.0× | 0.2× | 57% |
| tcp | 167,405.0 | 5.944 | 0.995 | 1004 | - | - | baseline |

Sources: send-recv fd 2×512 (2026-12-21 `00042-1`); send-recv shared-fd 2×256 (2026-12-22 `00035-2`); read-ring fd 8×64 (2026-12-22 `00078-3`); read-ring shared-fd 8×64 (2026-12-21 `00079-1`); credit-ring fd 8×512 (2026-12-22 `00142-2`); credit-ring shared-fd 8×64 (2026-12-21 `00127-1`); tcp 8×16 (2026-12-22 `00155-3`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 4×64 | shared-fd | 681,418.8 | 1.426 | 0.972 | 347 | 694 | 15.1 | 2026-12-22 `00077-3` |
| 8×64 | shared-fd | **776,336.6** | 1.284 | 0.997 | 563 | 899 | 18.2 | 2026-12-21 `00079-1` |

## [Stream echo, 8 KiB](echo/large-payload-8kib.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 310,983.6 | 3.203 | 0.996 | 509 | 4.1× | 0.2× | 411% |
| send-recv shared-fd | 332,953.9 | 2.805 | 0.934 | 454 | 4.7× | 0.2× | 440% |
| read-ring fd | 94,415.1 | 8.060 | 0.761 | 896 | 1.9× | 0.6× | 125% |
| read-ring shared-fd | 103,686.9 | 6.442 | 0.668 | 877 | 2.4× | 0.6× | 137% |
| credit-ring fd | 90,936.4 | 9.919 | 0.902 | 951 | 1.3× | 0.4× | 120% |
| credit-ring shared-fd | 96,296.0 | 7.591 | 0.731 | 869 | 2.1× | 0.6× | 127% |
| tcp | 75,645.1 | 13.087 | 0.990 | 2215 | - | - | baseline |

Sources: send-recv fd 8×16 (2026-12-22 `00198-2`); send-recv shared-fd 8×16 (2026-12-22 `00199-2`); read-ring fd 8×8 (2026-12-21 `00222-1`); read-ring shared-fd 8×8 (2026-12-21 `00223-1`); credit-ring fd 8×16 (2026-12-22 `00262-3`); credit-ring shared-fd 8×8 (2026-12-21 `00255-1`); tcp 8×16 (2026-12-22 `00279-3`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 4×8 | shared-fd | 51,231.2 | 8.549 | 0.438 | 400 | 785 | 14.6 | 2026-12-21 `00221-1` |
| 8×8 | shared-fd | **103,686.9** | 6.442 | 0.668 | 399 | 877 | 17.5 | 2026-12-21 `00223-1` |

## [gRPC, 64 B](grpc/throughput-64b.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 142,526.7 | 6.785 | 0.967 | 683 | 2.5× | 0.4× | 234% |
| send-recv shared-fd | 148,818.4 | 6.659 | 0.991 | 1084 | 2.5× | 0.3× | 244% |
| read-ring fd | 132,810.4 | 7.462 | 0.991 | 10711 | 2.2× | 0.4× | 218% |
| read-ring shared-fd | 134,012.6 | 7.432 | 0.996 | 8447 | 2.2× | 0.3× | 220% |
| credit-ring fd | 139,105.7 | 7.110 | 0.989 | 8599 | 2.4× | 0.1× | 229% |
| credit-ring shared-fd | 144,418.3 | 6.834 | 0.987 | 8231 | 2.5× | 0.1× | 237% |
| tcp | 60,871.9 | 16.247 | 0.989 | 24319 | - | - | baseline |

Sources: send-recv fd 1×64 (2026-12-22 `00320-2`); send-recv shared-fd 2×64 (2026-12-22 `00323-3`); read-ring fd 4×64 (2026-12-22 `00372-3`); read-ring shared-fd 4×64 (2026-12-21 `00373-1`); credit-ring fd 8×64 (2026-12-22 `00422-3`); credit-ring shared-fd 8×64 (2026-12-22 `00423-3`); tcp 4×64 (2026-12-22 `00446-3`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 2×64 | shared-fd | 130,670.0 | 7.446 | 0.973 | 952 | 1593 | 37.8 | 2026-12-22 `00371-3` |
| 4×64 | shared-fd | **134,012.6** | 7.432 | 0.996 | 1770 | 8447 | 58.5 | 2026-12-21 `00373-1` |
| 8×64 | shared-fd | 129,765.3 | 7.668 | 0.995 | 1843 | 37983 | 100.4 | 2026-12-22 `00375-3` |

## [gRPC, 8 KiB](grpc/payload.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 33,088.5 | 28.560 | 0.945 | 1400 | 2.0× | 0.5× | 193% |
| send-recv shared-fd | 38,551.1 | 23.346 | 0.900 | 997 | 2.5× | 0.3× | 224% |
| read-ring fd | 44,891.2 | 21.964 | 0.986 | 1454 | 2.6× | 0.5× | 261% |
| read-ring shared-fd | 50,906.3 | 19.447 | 0.990 | 1157 | 3.0× | 0.4× | 296% |
| credit-ring fd | 27,980.4 | 32.809 | 0.918 | 1975 | 1.8× | 0.7× | 163% |
| credit-ring shared-fd | 31,183.8 | 27.354 | 0.853 | 1595 | 2.1× | 0.6× | 181% |
| tcp | 17,185.4 | 57.607 | 0.990 | 2881 | - | - | baseline |

Sources: send-recv fd 8×4 (2026-12-22 `00470-2`); send-recv shared-fd 8×4 (2026-12-22 `00471-3`); read-ring fd 8×4 (2026-12-22 `00494-3`); read-ring shared-fd 8×4 (2026-12-21 `00495-1`); credit-ring fd 8×4 (2026-12-21 `00518-1`); credit-ring shared-fd 8×4 (2026-12-21 `00519-1`); tcp 8×4 (2026-12-21 `00531-1`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 4×4 | shared-fd | 30,998.8 | 25.646 | 0.795 | 455 | 932 | 22.5 | 2026-12-21 `00493-2` |
| 8×4 | shared-fd | **50,906.3** | 19.447 | 0.990 | 569 | 1157 | 28.3 | 2026-12-21 `00495-1` |

## [gRPC client CPU and memory](grpc/cpu-memory.md)

Fixed at one connection, depth one, first pass. The detail page also shows the complete 64 B gRPC sweep.

| Transport and completion | req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 2,897.7 | 28.643 | 0.083 | 356 | 0.9× | 0.9× | 109% |
| send-recv shared-fd | 2,892.0 | 28.700 | 0.083 | 358 | 0.9× | 0.9× | 109% |
| read-ring fd | 3,038.2 | 29.623 | 0.090 | 340 | 0.8× | 0.8× | 114% |
| read-ring shared-fd | 2,871.0 | 29.258 | 0.084 | 359 | 0.8× | 0.9× | 108% |
| credit-ring fd | 3,245.3 | 37.285 | 0.121 | 325 | 0.7× | 0.8× | 122% |
| credit-ring shared-fd | 2,636.7 | 37.547 | 0.099 | 423 | 0.7× | 1.0× | 99% |
| tcp | 2,655.2 | 24.480 | 0.065 | 406 | - | - | baseline |

Sources: send-recv fd 1×1 (2026-12-21 `00280-1`); send-recv shared-fd 1×1 (2026-12-21 `00281-1`); read-ring fd 1×1 (2026-12-21 `00328-1`); read-ring shared-fd 1×1 (2026-12-21 `00329-1`); credit-ring fd 1×1 (2026-12-21 `00376-1`); credit-ring shared-fd 1×1 (2026-12-21 `00377-1`); tcp 1×1 (2026-12-21 `00424-1`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1×1 | fd | **3,038.2** | 29.623 | 0.090 | 328 | 340 | 17.4 | 2026-12-21 `00328-1` |

## [HTTP/1.1, 64 B](h1/throughput-64b.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 105,763.7 | 9.398 | 0.994 | 846 | 1.7× | 0.5× | 165% |
| send-recv shared-fd | 183,059.0 | 5.408 | 0.990 | 472 | 2.9× | 0.3× | 286% |
| read-ring fd | 102,453.6 | 9.721 | 0.996 | 865 | 1.6× | 0.5× | 160% |
| read-ring shared-fd | 178,420.6 | 5.577 | 0.995 | 454 | 2.8× | 0.3× | 278% |
| credit-ring fd | 92,779.5 | 10.714 | 0.994 | 971 | 1.5× | 0.6× | 145% |
| credit-ring shared-fd | 155,775.7 | 6.394 | 0.996 | 519 | 2.4× | 0.3× | 243% |
| tcp | 64,094.4 | 15.446 | 0.990 | 627 | - | - | baseline |

Sources: send-recv fd 64×1 (2026-12-22 `00544-3`); send-recv shared-fd 64×1 (2026-12-21 `00545-1`); read-ring fd 64×1 (2026-12-22 `00558-3`); read-ring shared-fd 64×1 (2026-12-22 `00559-2`); credit-ring fd 64×1 (2026-12-21 `00572-1`); credit-ring shared-fd 64×1 (2026-12-22 `00573-3`); tcp 32×1 (2026-12-22 `00579-2`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 32×1 | shared-fd | 96,690.3 | 8.677 | 0.839 | 320 | 419 | 36.4 | 2026-12-22 `00557-2` |
| 64×1 | shared-fd | **178,420.6** | 5.577 | 0.995 | 355 | 454 | 58.0 | 2026-12-22 `00559-2` |

## [HTTP/1.1, 8 KiB](h1/large-payload-8kib.md)

| Transport and completion | Peak req/s | CPU/op | Cores | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv fd | 89,285.8 | 11.144 | 0.995 | 1035 | 2.7× | 0.4× | 268% |
| send-recv shared-fd | 148,401.1 | 6.705 | 0.995 | 550 | 4.5× | 0.2× | 446% |
| read-ring fd | 82,630.5 | 12.042 | 0.995 | 1141 | 2.5× | 0.5× | 248% |
| read-ring shared-fd | 130,452.2 | 7.627 | 0.995 | 669 | 3.9× | 0.3× | 392% |
| credit-ring fd | 79,976.5 | 12.404 | 0.992 | 1161 | 2.4× | 0.5× | 240% |
| credit-ring shared-fd | 117,480.5 | 8.478 | 0.996 | 721 | 3.5× | 0.3× | 353% |
| tcp | 33,307.7 | 29.693 | 0.989 | 1217 | - | - | baseline |

Sources: send-recv fd 64×1 (2026-12-22 `00593-2`); send-recv shared-fd 64×1 (2026-12-22 `00594-3`); read-ring fd 64×1 (2026-12-22 `00607-2`); read-ring shared-fd 64×1 (2026-12-21 `00608-1`); credit-ring fd 64×1 (2026-12-21 `00621-1`); credit-ring shared-fd 64×1 (2026-12-21 `00622-1`); tcp 32×1 (2026-12-22 `00628-2`).

| Read-ring load | FD mode | req/s | CPU/op | Cores | p50 | p99 | RSS MiB | Sample |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 32×1 | shared-fd | 86,628.6 | 10.366 | 0.898 | 374 | 443 | 37.0 | 2026-12-22 `00606-2` |
| 64×1 | shared-fd | **130,452.2** | 7.627 | 0.995 | 482 | 669 | 54.7 | 2026-12-21 `00608-1` |

## Rejected attempts

Rejected attempts do not contribute measurements. A successful retry counts once under the original sample ID.

| Sample | UTC | Mode | Path | Bytes | Load | Reason | Final sample |
|---|---|---|---|---:|---|---|---|
| `00572-3` | 2026-12-22T03:18:16 | rh1 | credit-ring fd | 64 | 64×1 | 15 s connection timeout before warmup | accepted on retry |
