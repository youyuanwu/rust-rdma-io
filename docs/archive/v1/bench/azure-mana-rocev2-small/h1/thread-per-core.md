# HTTP/1.1 pinned workers

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

Folded into [HTTP/1.1, 64 B](throughput-64b.md). Read-ring only, with the one-worker TCP baseline.

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md)#hardware-exclusions).

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh1-busy | 3,083.9 | 322.643 | 0.995 | 315 | 531 | 16.5 | 0.0016 | 2026-12-16 `00366-1` |
| 1x1 | rh1-busy | 3,518.9 | 282.475 | 0.994 | 280 | 295 | 15.5 | 0.0018 | 2026-12-17 `00366-2` |
| 1x1 | rh1-busy | 2,689.5 | 355.456 | 0.956 | 351 | 1278 | 15.4 | 0.0014 | 2026-12-17 `00366-3` |
| 2x1 | rh1-busy | 6,676.8 | 149.023 | 0.995 | 284 | 328 | 16.4 | 0.0034 | 2026-12-16 `00367-1` |
| 2x1 | rh1-busy | 6,176.9 | 160.922 | 0.994 | 300 | 357 | 15.7 | 0.0032 | 2026-12-17 `00367-2` |
| 2x1 | rh1-busy | 6,884.3 | 144.532 | 0.995 | 248 | 356 | 15.6 | 0.0035 | 2026-12-17 `00367-3` |
| 4x1 | rh1-busy | 11,768.0 | 84.466 | 0.994 | 334 | 393 | 17.2 | 0.0060 | 2026-12-16 `00368-1` |
| 4x1 | rh1-busy | 11,138.7 | 86.994 | 0.969 | 354 | 1029 | 16.5 | 0.0057 | 2026-12-17 `00368-2` |
| 4x1 | rh1-busy | 11,916.7 | 83.412 | 0.994 | 350 | 373 | 16.5 | 0.0061 | 2026-12-17 `00368-3` |
| 8x1 | rh1-busy | 24,038.6 | 41.309 | 0.993 | 348 | 394 | 18.8 | 0.0123 | 2026-12-16 `00369-1` |
| 8x1 | rh1-busy | 23,910.4 | 41.488 | 0.992 | 331 | 391 | 17.9 | 0.0122 | 2026-12-17 `00369-2` |
| 8x1 | rh1-busy | 24,468.6 | 40.583 | 0.993 | 318 | 391 | 17.9 | 0.0125 | 2026-12-17 `00369-3` |
| 16x1 | rh1-busy | 48,558.8 | 20.285 | 0.985 | 318 | 405 | 21.8 | 0.0249 | 2026-12-16 `00370-1` |
| 16x1 | rh1-busy | 48,728.6 | 20.378 | 0.993 | 318 | 382 | 21.0 | 0.0249 | 2026-12-17 `00370-2` |
| 16x1 | rh1-busy | 52,123.9 | 19.108 | 0.996 | 298 | 390 | 21.0 | 0.0267 | 2026-12-17 `00370-3` |
| 32x1 | rh1-busy | 95,857.8 | 10.338 | 0.991 | 333 | 397 | 27.7 | 0.0491 | 2026-12-16 `00371-1` |
| 32x1 | rh1-busy | 99,014.0 | 10.029 | 0.993 | 317 | 394 | 26.5 | 0.0507 | 2026-12-17 `00371-2` |
| 32x1 | rh1-busy | 96,640.3 | 10.286 | 0.994 | 333 | 399 | 26.5 | 0.0495 | 2026-12-17 `00371-3` |
| 64x1 | rh1-busy | 182,464.7 | 5.442 | 0.993 | 353 | 434 | 38.7 | 0.0934 | 2026-12-16 `00372-1` |
| 64x1 | rh1-busy | **187,506.1** | 5.301 | 0.994 | 342 | 426 | 38.2 | 0.0960 | 2026-12-17 `00372-2` |
| 64x1 | rh1-busy | 185,195.0 | 5.367 | 0.994 | 347 | 431 | 38.0 | 0.0948 | 2026-12-17 `00372-3` |
| 1x1 | rh1-park | 2,434.6 | 9.858 | 0.024 | 408 | 434 | 16.2 | 0.0012 | 2026-12-16 `00373-1` |
| 1x1 | rh1-park | 2,714.3 | 9.947 | 0.027 | 367 | 377 | 15.3 | 0.0014 | 2026-12-17 `00373-2` |
| 1x1 | rh1-park | 3,301.6 | 9.692 | 0.032 | 300 | 334 | 15.3 | 0.0017 | 2026-12-17 `00373-3` |
| 2x1 | rh1-park | 5,728.0 | 9.427 | 0.054 | 319 | 394 | 16.5 | 0.0029 | 2026-12-16 `00374-1` |
| 2x1 | rh1-park | 6,136.6 | 9.451 | 0.058 | 322 | 341 | 15.7 | 0.0031 | 2026-12-17 `00374-2` |
| 2x1 | rh1-park | 5,574.0 | 9.329 | 0.052 | 353 | 538 | 15.5 | 0.0029 | 2026-12-17 `00374-3` |
| 4x1 | rh1-park | 12,314.3 | 9.176 | 0.113 | 305 | 397 | 17.2 | 0.0063 | 2026-12-16 `00375-1` |
| 4x1 | rh1-park | 11,668.4 | 8.742 | 0.102 | 351 | 379 | 16.5 | 0.0060 | 2026-12-17 `00375-2` |
| 4x1 | rh1-park | 10,655.9 | 8.446 | 0.090 | 366 | 443 | 16.5 | 0.0055 | 2026-12-17 `00375-3` |
| 8x1 | rh1-park | 23,226.1 | 8.697 | 0.202 | 350 | 426 | 18.7 | 0.0119 | 2026-12-16 `00376-1` |
| 8x1 | rh1-park | 22,906.3 | 8.600 | 0.197 | 357 | 396 | 17.9 | 0.0117 | 2026-12-17 `00376-2` |
| 8x1 | rh1-park | 24,111.4 | 8.461 | 0.204 | 324 | 394 | 17.8 | 0.0123 | 2026-12-17 `00376-3` |
| 16x1 | rh1-park | 47,030.6 | 8.356 | 0.393 | 347 | 414 | 21.6 | 0.0241 | 2026-12-16 `00377-1` |
| 16x1 | rh1-park | 45,462.9 | 8.336 | 0.379 | 358 | 412 | 20.8 | 0.0233 | 2026-12-17 `00377-2` |
| 16x1 | rh1-park | 46,007.6 | 8.303 | 0.382 | 341 | 404 | 20.7 | 0.0236 | 2026-12-17 `00377-3` |
| 32x1 | rh1-park | 91,668.2 | 7.767 | 0.712 | 348 | 456 | 27.2 | 0.0469 | 2026-12-16 `00378-1` |
| 32x1 | rh1-park | 88,871.7 | 7.764 | 0.690 | 357 | 457 | 26.5 | 0.0455 | 2026-12-17 `00378-2` |
| 32x1 | rh1-park | 92,760.6 | 7.676 | 0.712 | 334 | 690 | 26.5 | 0.0475 | 2026-12-17 `00378-3` |
| 64x1 | rh1-park | 138,807.2 | 7.132 | 0.990 | 456 | 591 | 39.3 | 0.0711 | 2026-12-16 `00379-1` |
| 64x1 | rh1-park | 139,653.3 | 7.060 | 0.986 | 451 | 596 | 38.1 | 0.0715 | 2026-12-17 `00379-2` |
| 64x1 | rh1-park | 138,527.0 | 7.132 | 0.988 | 459 | 605 | 38.5 | 0.0709 | 2026-12-17 `00379-3` |

## tcp sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | tcp1 | 2,321.6 | 13.353 | 0.031 | 425 | 469 | 14.9 | 0.0012 | 2026-12-16 `00387-1` |
| 1x1 | tcp1 | 2,839.5 | 13.030 | 0.037 | 350 | 370 | 13.9 | 0.0015 | 2026-12-17 `00387-2` |
| 1x1 | tcp1 | 2,968.2 | 12.802 | 0.038 | 332 | 395 | 13.8 | 0.0015 | 2026-12-17 `00387-3` |
| 2x1 | tcp1 | 5,584.7 | 12.713 | 0.071 | 328 | 432 | 15.2 | 0.0029 | 2026-12-16 `00388-1` |
| 2x1 | tcp1 | 5,954.3 | 12.596 | 0.075 | 326 | 386 | 14.2 | 0.0030 | 2026-12-17 `00388-2` |
| 2x1 | tcp1 | 6,347.7 | 12.761 | 0.081 | 301 | 471 | 14.0 | 0.0033 | 2026-12-17 `00388-3` |
| 4x1 | tcp1 | 10,576.7 | 13.142 | 0.139 | 366 | 443 | 15.2 | 0.0054 | 2026-12-16 `00389-1` |
| 4x1 | tcp1 | 11,668.5 | 13.027 | 0.152 | 319 | 443 | 14.4 | 0.0060 | 2026-12-17 `00389-2` |
| 4x1 | tcp1 | 11,881.1 | 13.130 | 0.156 | 326 | 421 | 14.4 | 0.0061 | 2026-12-17 `00389-3` |
| 8x1 | tcp1 | 22,820.1 | 13.365 | 0.305 | 347 | 439 | 15.9 | 0.0117 | 2026-12-16 `00390-1` |
| 8x1 | tcp1 | 21,683.9 | 13.374 | 0.290 | 366 | 466 | 15.2 | 0.0111 | 2026-12-17 `00390-2` |
| 8x1 | tcp1 | 22,846.2 | 13.481 | 0.308 | 337 | 442 | 15.2 | 0.0117 | 2026-12-17 `00390-3` |
| 16x1 | tcp1 | 41,508.3 | 14.599 | 0.606 | 373 | 503 | 17.9 | 0.0213 | 2026-12-16 `00391-1` |
| 16x1 | tcp1 | 40,074.7 | 14.598 | 0.585 | 391 | 894 | 16.8 | 0.0205 | 2026-12-17 `00391-2` |
| 16x1 | tcp1 | 43,250.8 | 14.636 | 0.633 | 367 | 481 | 16.8 | 0.0221 | 2026-12-17 `00391-3` |
| 32x1 | tcp1 | **64,284.4** | 15.307 | 0.984 | 497 | 650 | 20.8 | 0.0329 | 2026-12-16 `00392-1` |
| 32x1 | tcp1 | 63,575.6 | 15.446 | 0.982 | 503 | 665 | 19.8 | 0.0326 | 2026-12-17 `00392-2` |
| 32x1 | tcp1 | 63,306.9 | 15.543 | 0.984 | 507 | 671 | 19.8 | 0.0324 | 2026-12-17 `00392-3` |
| 64x1 | tcp1 | 63,122.5 | 15.636 | 0.987 | 1026 | 1329 | 27.0 | 0.0323 | 2026-12-16 `00393-1` |
| 64x1 | tcp1 | 63,450.2 | 15.619 | 0.991 | 1018 | 1332 | 26.2 | 0.0325 | 2026-12-17 `00393-2` |
| 64x1 | tcp1 | 63,437.1 | 15.527 | 0.985 | 1016 | 1309 | 26.1 | 0.0325 | 2026-12-17 `00393-3` |

## Results

### 2026-12-17 — full profile

- **Date:** 2026-12-17 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 42 clean samples; 18,215,482 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00366-2` | 3,518.9 | 282.475 | 0.994 | 280 | 295 | 15.5 | 0.05× · 0.7× · 119% |
| rh1-park `00373-3` | 3,301.6 | 9.692 | 0.032 | 300 | 334 | 15.3 | 1.3× · 0.8× · 111% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00387-3` | 2,968.2 | 12.802 | 0.038 | 332 | 395 | 13.8 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00367-3` | 6,884.3 | 144.532 | 0.995 | 248 | 356 | 15.6 | 0.09× · 0.8× · 108% |
| rh1-park `00374-2` | 6,136.6 | 9.451 | 0.058 | 322 | 341 | 15.7 | 1.4× · 0.7× · 97% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00388-3` | 6,347.7 | 12.761 | 0.081 | 301 | 471 | 14.0 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00368-3` | 11,916.7 | 83.412 | 0.994 | 350 | 373 | 16.5 | 0.2× · 0.9× · 100% |
| rh1-park `00375-2` | 11,668.4 | 8.742 | 0.102 | 351 | 379 | 16.5 | 1.5× · 0.9× · 98% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00389-3` | 11,881.1 | 13.130 | 0.156 | 326 | 421 | 14.4 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00369-3` | 24,468.6 | 40.583 | 0.993 | 318 | 391 | 17.9 | 0.3× · 0.9× · 107% |
| rh1-park `00376-3` | 24,111.4 | 8.461 | 0.204 | 324 | 394 | 17.8 | 1.6× · 0.9× · 106% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00390-3` | 22,846.2 | 13.481 | 0.308 | 337 | 442 | 15.2 | baseline |

#### 16 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00370-3` | 52,123.9 | 19.108 | 0.996 | 298 | 390 | 21.0 | 0.8× · 0.8× · 121% |
| rh1-park `00377-3` | 46,007.6 | 8.303 | 0.382 | 341 | 404 | 20.7 | 1.8× · 0.8× · 106% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00391-3` | 43,250.8 | 14.636 | 0.633 | 367 | 481 | 16.8 | baseline |

#### 32 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00371-2` | 99,014.0 | 10.029 | 0.993 | 317 | 394 | 26.5 | 1.5× · 0.6× · 156% |
| rh1-park `00378-3` | 92,760.6 | 7.676 | 0.712 | 334 | 690 | 26.5 | 2.0× · 1.0× · 146% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00392-2` | 63,575.6 | 15.446 | 0.982 | 503 | 665 | 19.8 | baseline |

#### 64 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00372-2` | 187,506.1 | 5.301 | 0.994 | 342 | 426 | 38.2 | 2.9× · 0.3× · 296% |
| rh1-park `00379-2` | 139,653.3 | 7.060 | 0.986 | 451 | 596 | 38.1 | 2.2× · 0.4× · 220% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00393-2` | 63,450.2 | 15.619 | 0.991 | 1018 | 1332 | 26.2 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00366-2, 00366-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00373-2, 00373-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00387-2, 00387-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00367-2, 00367-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00374-2, 00374-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00388-2, 00388-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00368-2, 00368-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00375-2, 00375-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00389-2, 00389-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00369-2, 00369-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00376-2, 00376-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00390-2, 00390-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00370-2, 00370-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00377-2, 00377-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00391-2, 00391-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00371-2, 00371-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00378-2, 00378-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00392-2, 00392-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00372-2, 00372-3: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00379-2, 00379-3: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00393-2, 00393-3: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 21 clean samples; 9,038,759 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00366-1` | 3,083.9 | 322.643 | 0.995 | 315 | 531 | 16.5 | 0.04× · 1.1× · 133% |
| rh1-park `00373-1` | 2,434.6 | 9.858 | 0.024 | 408 | 434 | 16.2 | 1.4× · 0.9× · 105% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00387-1` | 2,321.6 | 13.353 | 0.031 | 425 | 469 | 14.9 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00367-1` | 6,676.8 | 149.023 | 0.995 | 284 | 328 | 16.4 | 0.09× · 0.8× · 120% |
| rh1-park `00374-1` | 5,728.0 | 9.427 | 0.054 | 319 | 394 | 16.5 | 1.3× · 0.9× · 103% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00388-1` | 5,584.7 | 12.713 | 0.071 | 328 | 432 | 15.2 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00368-1` | 11,768.0 | 84.466 | 0.994 | 334 | 393 | 17.2 | 0.2× · 0.9× · 111% |
| rh1-park `00375-1` | 12,314.3 | 9.176 | 0.113 | 305 | 397 | 17.2 | 1.4× · 0.9× · 116% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00389-1` | 10,576.7 | 13.142 | 0.139 | 366 | 443 | 15.2 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00369-1` | 24,038.6 | 41.309 | 0.993 | 348 | 394 | 18.8 | 0.3× · 0.9× · 105% |
| rh1-park `00376-1` | 23,226.1 | 8.697 | 0.202 | 350 | 426 | 18.7 | 1.5× · 1.0× · 102% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00390-1` | 22,820.1 | 13.365 | 0.305 | 347 | 439 | 15.9 | baseline |

#### 16 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00370-1` | 48,558.8 | 20.285 | 0.985 | 318 | 405 | 21.8 | 0.7× · 0.8× · 117% |
| rh1-park `00377-1` | 47,030.6 | 8.356 | 0.393 | 347 | 414 | 21.6 | 1.7× · 0.8× · 113% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00391-1` | 41,508.3 | 14.599 | 0.606 | 373 | 503 | 17.9 | baseline |

#### 32 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00371-1` | 95,857.8 | 10.338 | 0.991 | 333 | 397 | 27.7 | 1.5× · 0.6× · 149% |
| rh1-park `00378-1` | 91,668.2 | 7.767 | 0.712 | 348 | 456 | 27.2 | 2.0× · 0.7× · 143% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00392-1` | 64,284.4 | 15.307 | 0.984 | 497 | 650 | 20.8 | baseline |

#### 64 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| rh1-busy `00372-1` | 182,464.7 | 5.442 | 0.993 | 353 | 434 | 38.7 | 2.9× · 0.3× · 289% |
| rh1-park `00379-1` | 138,807.2 | 7.132 | 0.990 | 456 | 591 | 39.3 | 2.2× · 0.4× · 220% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp1 `00393-1` | 63,122.5 | 15.636 | 0.987 | 1026 | 1329 | 27.0 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00366-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00373-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00387-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00367-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00374-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00388-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00368-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00375-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00389-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00369-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00376-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00390-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00370-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00377-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00391-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00371-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00378-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00392-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00372-1: `just run-bench mode=rh1-busy transport=read-ring payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00379-1: `just run-bench mode=rh1-park transport=read-ring payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00393-1: `just run-bench mode=tcp1 transport=tcp payload=64 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`

</details>
