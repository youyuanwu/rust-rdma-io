# HTTP/1.1, 8 KiB

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

[Scenario](../../../../../bench/scenarios/h1.md) · [Scoreboard](../scoreboard.md)

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md#hardware-exclusions).

## Comparison

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 97,387.1 | 10.094 | 0.983 | 1436 | 2.9× | 0.6× | 294% |
| read-ring | 98,548.5 | 10.066 | 0.992 | 951 | 3.0× | 0.4× | 297% |
| credit-ring | 89,726.6 | 11.056 | 0.992 | 1151 | 2.7× | 0.5× | 271% |
| tcp1 | 33,167.3 | 29.758 | 0.987 | 2479 | - | - | baseline |

Peak configs: send-recv 64x1 (2026-12-17, 00400-3); read-ring 64x1 (2026-12-17, 00407-2); credit-ring 64x1 (2026-12-17, 00414-3); tcp1 64x1 (2026-12-16, 00421-1).

## send-recv sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh1 | 2,616.5 | 16.052 | 0.042 | 380 | 414 | 16.8 | 0.1715 | 2026-12-16 `00394-1` |
| 1x1 | rh1 | 2,508.9 | 16.342 | 0.041 | 397 | 428 | 15.6 | 0.1644 | 2026-12-17 `00394-2` |
| 1x1 | rh1 | 3,349.3 | 16.123 | 0.054 | 292 | 401 | 15.7 | 0.2195 | 2026-12-17 `00394-3` |
| 2x1 | rh1 | 5,688.2 | 15.295 | 0.087 | 340 | 401 | 17.5 | 0.3728 | 2026-12-16 `00395-1` |
| 2x1 | rh1 | 6,077.9 | 15.137 | 0.092 | 303 | 398 | 16.7 | 0.3983 | 2026-12-17 `00395-2` |
| 2x1 | rh1 | 5,767.9 | 14.910 | 0.086 | 304 | 441 | 16.5 | 0.3780 | 2026-12-17 `00395-3` |
| 4x1 | rh1 | 10,829.1 | 14.313 | 0.155 | 373 | 418 | 19.0 | 0.7097 | 2026-12-16 `00396-1` |
| 4x1 | rh1 | 10,631.2 | 14.486 | 0.154 | 372 | 436 | 18.2 | 0.6967 | 2026-12-17 `00396-2` |
| 4x1 | rh1 | 9,766.0 | 14.131 | 0.138 | 409 | 467 | 18.4 | 0.6400 | 2026-12-17 `00396-3` |
| 8x1 | rh1 | 21,429.8 | 13.719 | 0.294 | 377 | 448 | 22.9 | 1.4044 | 2026-12-16 `00397-1` |
| 8x1 | rh1 | 20,000.1 | 13.700 | 0.274 | 404 | 464 | 22.0 | 1.3107 | 2026-12-17 `00397-2` |
| 8x1 | rh1 | 21,613.1 | 13.649 | 0.295 | 368 | 457 | 21.9 | 1.4164 | 2026-12-17 `00397-3` |
| 16x1 | rh1 | 42,097.6 | 12.471 | 0.525 | 379 | 464 | 29.6 | 2.7589 | 2026-12-16 `00398-1` |
| 16x1 | rh1 | 43,749.2 | 12.366 | 0.541 | 378 | 444 | 28.8 | 2.8671 | 2026-12-17 `00398-2` |
| 16x1 | rh1 | 41,174.5 | 12.459 | 0.513 | 391 | 468 | 28.9 | 2.6984 | 2026-12-17 `00398-3` |
| 32x1 | rh1 | 79,173.3 | 10.913 | 0.864 | 394 | 947 | 43.7 | 5.1887 | 2026-12-16 `00399-1` |
| 32x1 | rh1 | 82,190.0 | 10.792 | 0.887 | 388 | 486 | 42.9 | 5.3864 | 2026-12-17 `00399-2` |
| 32x1 | rh1 | 80,652.0 | 10.923 | 0.881 | 399 | 542 | 42.9 | 5.2856 | 2026-12-17 `00399-3` |
| 64x1 | rh1 | 92,335.0 | 10.245 | 0.946 | 668 | 1820 | 72.3 | 6.0513 | 2026-12-16 `00400-1` |
| 64x1 | rh1 | 94,423.5 | 10.125 | 0.956 | 659 | 1752 | 71.3 | 6.1881 | 2026-12-17 `00400-2` |
| 64x1 | rh1 | **97,387.1** | 10.094 | 0.983 | 652 | 1436 | 71.3 | 6.3824 | 2026-12-17 `00400-3` |

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh1 | 2,618.3 | 14.513 | 0.038 | 380 | 411 | 15.9 | 0.1716 | 2026-12-16 `00401-1` |
| 1x1 | rh1 | 2,394.8 | 14.615 | 0.035 | 416 | 445 | 15.5 | 0.1569 | 2026-12-17 `00401-2` |
| 1x1 | rh1 | 2,576.3 | 14.362 | 0.037 | 383 | 440 | 15.4 | 0.1688 | 2026-12-17 `00401-3` |
| 2x1 | rh1 | 5,399.2 | 14.632 | 0.079 | 364 | 421 | 16.5 | 0.3538 | 2026-12-16 `00402-1` |
| 2x1 | rh1 | 4,752.5 | 14.308 | 0.068 | 421 | 472 | 15.6 | 0.3115 | 2026-12-17 `00402-2` |
| 2x1 | rh1 | 5,477.0 | 14.241 | 0.078 | 348 | 439 | 15.7 | 0.3589 | 2026-12-17 `00402-3` |
| 4x1 | rh1 | 10,451.6 | 13.969 | 0.146 | 375 | 455 | 17.3 | 0.6850 | 2026-12-16 `00403-1` |
| 4x1 | rh1 | 11,482.2 | 13.673 | 0.157 | 361 | 404 | 16.4 | 0.7525 | 2026-12-17 `00403-2` |
| 4x1 | rh1 | 9,670.9 | 13.856 | 0.134 | 409 | 465 | 16.4 | 0.6338 | 2026-12-17 `00403-3` |
| 8x1 | rh1 | 22,263.1 | 12.891 | 0.287 | 356 | 502 | 18.6 | 1.4590 | 2026-12-16 `00404-1` |
| 8x1 | rh1 | 19,710.2 | 12.836 | 0.253 | 354 | 1638 | 18.2 | 1.2917 | 2026-12-17 `00404-2` |
| 8x1 | rh1 | 21,459.1 | 13.141 | 0.282 | 362 | 460 | 17.9 | 1.4063 | 2026-12-17 `00404-3` |
| 16x1 | rh1 | 43,886.0 | 12.259 | 0.538 | 357 | 452 | 21.7 | 2.8761 | 2026-12-16 `00405-1` |
| 16x1 | rh1 | 40,422.1 | 12.394 | 0.501 | 393 | 465 | 20.9 | 2.6491 | 2026-12-17 `00405-2` |
| 16x1 | rh1 | 42,543.9 | 12.152 | 0.517 | 375 | 471 | 21.2 | 2.7882 | 2026-12-17 `00405-3` |
| 32x1 | rh1 | 78,981.1 | 10.939 | 0.864 | 406 | 523 | 28.0 | 5.1761 | 2026-12-16 `00406-1` |
| 32x1 | rh1 | 78,891.7 | 10.914 | 0.861 | 403 | 523 | 27.4 | 5.1702 | 2026-12-17 `00406-2` |
| 32x1 | rh1 | 81,037.8 | 10.896 | 0.883 | 393 | 522 | 27.4 | 5.3109 | 2026-12-17 `00406-3` |
| 64x1 | rh1 | 96,613.4 | 10.185 | 0.984 | 634 | 1018 | 40.9 | 6.3317 | 2026-12-16 `00407-1` |
| 64x1 | rh1 | **98,548.5** | 10.066 | 0.992 | 625 | 951 | 40.1 | 6.4585 | 2026-12-17 `00407-2` |
| 64x1 | rh1 | 98,240.3 | 10.047 | 0.987 | 626 | 969 | 40.0 | 6.4383 | 2026-12-17 `00407-3` |

## credit-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh1 | 2,668.6 | 19.486 | 0.052 | 371 | 405 | 16.2 | 0.1749 | 2026-12-16 `00408-1` |
| 1x1 | rh1 | 2,912.1 | 19.574 | 0.057 | 340 | 373 | 15.1 | 0.1908 | 2026-12-17 `00408-2` |
| 1x1 | rh1 | 2,737.1 | 19.729 | 0.054 | 363 | 417 | 15.4 | 0.1794 | 2026-12-17 `00408-3` |
| 2x1 | rh1 | 5,161.0 | 18.989 | 0.098 | 386 | 422 | 16.8 | 0.3382 | 2026-12-16 `00409-1` |
| 2x1 | rh1 | 5,333.5 | 18.749 | 0.100 | 359 | 438 | 15.5 | 0.3495 | 2026-12-17 `00409-2` |
| 2x1 | rh1 | 5,496.3 | 18.376 | 0.101 | 360 | 419 | 15.6 | 0.3602 | 2026-12-17 `00409-3` |
| 4x1 | rh1 | 11,119.6 | 17.896 | 0.199 | 351 | 503 | 17.4 | 0.7287 | 2026-12-16 `00410-1` |
| 4x1 | rh1 | 11,645.0 | 17.862 | 0.208 | 303 | 444 | 16.3 | 0.7632 | 2026-12-17 `00410-2` |
| 4x1 | rh1 | 10,136.7 | 18.053 | 0.183 | 399 | 459 | 16.3 | 0.6643 | 2026-12-17 `00410-3` |
| 8x1 | rh1 | 21,745.0 | 16.785 | 0.365 | 373 | 430 | 18.6 | 1.4251 | 2026-12-16 `00411-1` |
| 8x1 | rh1 | 20,146.5 | 16.430 | 0.331 | 363 | 1473 | 17.9 | 1.3203 | 2026-12-17 `00411-2` |
| 8x1 | rh1 | 22,173.0 | 16.822 | 0.373 | 366 | 453 | 17.9 | 1.4531 | 2026-12-17 `00411-3` |
| 16x1 | rh1 | 42,717.5 | 14.912 | 0.637 | 372 | 451 | 22.3 | 2.7995 | 2026-12-16 `00412-1` |
| 16x1 | rh1 | 41,641.3 | 14.937 | 0.622 | 379 | 472 | 21.2 | 2.7290 | 2026-12-17 `00412-2` |
| 16x1 | rh1 | 42,390.6 | 14.815 | 0.628 | 378 | 480 | 21.0 | 2.7781 | 2026-12-17 `00412-3` |
| 32x1 | rh1 | 80,206.0 | 12.056 | 0.967 | 393 | 554 | 28.1 | 5.2564 | 2026-12-16 `00413-1` |
| 32x1 | rh1 | 80,813.9 | 11.867 | 0.959 | 391 | 697 | 27.6 | 5.2962 | 2026-12-17 `00413-2` |
| 32x1 | rh1 | 79,571.9 | 12.014 | 0.956 | 400 | 516 | 27.2 | 5.2148 | 2026-12-17 `00413-3` |
| 64x1 | rh1 | 89,296.3 | 11.098 | 0.991 | 653 | 1162 | 40.6 | 5.8521 | 2026-12-16 `00414-1` |
| 64x1 | rh1 | 87,836.0 | 11.237 | 0.987 | 665 | 1194 | 40.1 | 5.7564 | 2026-12-17 `00414-2` |
| 64x1 | rh1 | **89,726.6** | 11.056 | 0.992 | 651 | 1151 | 39.8 | 5.8803 | 2026-12-17 `00414-3` |

## tcp sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | tcp1 | 2,542.0 | 20.850 | 0.053 | 391 | 414 | 14.9 | 0.1666 | 2026-12-16 `00415-1` |
| 1x1 | tcp1 | 2,512.5 | 20.697 | 0.052 | 395 | 431 | 14.1 | 0.1647 | 2026-12-17 `00415-2` |
| 1x1 | tcp1 | 2,192.9 | 21.433 | 0.047 | 452 | 514 | 14.0 | 0.1437 | 2026-12-17 `00415-3` |
| 2x1 | tcp1 | 4,642.2 | 22.188 | 0.103 | 427 | 574 | 15.3 | 0.3042 | 2026-12-16 `00416-1` |
| 2x1 | tcp1 | 5,424.3 | 21.754 | 0.118 | 370 | 425 | 14.1 | 0.3555 | 2026-12-17 `00416-2` |
| 2x1 | tcp1 | 4,916.1 | 21.358 | 0.105 | 408 | 488 | 14.2 | 0.3222 | 2026-12-17 `00416-3` |
| 4x1 | tcp1 | 10,003.3 | 22.992 | 0.230 | 405 | 479 | 15.6 | 0.6556 | 2026-12-16 `00417-1` |
| 4x1 | tcp1 | 10,141.4 | 23.863 | 0.242 | 388 | 484 | 14.5 | 0.6646 | 2026-12-17 `00417-2` |
| 4x1 | tcp1 | 10,518.4 | 23.197 | 0.244 | 365 | 482 | 14.5 | 0.6893 | 2026-12-17 `00417-3` |
| 8x1 | tcp1 | 18,816.5 | 25.456 | 0.479 | 423 | 559 | 16.3 | 1.2332 | 2026-12-16 `00418-1` |
| 8x1 | tcp1 | 18,619.1 | 25.458 | 0.474 | 425 | 545 | 15.5 | 1.2202 | 2026-12-17 `00418-2` |
| 8x1 | tcp1 | 19,318.5 | 25.571 | 0.494 | 401 | 585 | 15.5 | 1.2661 | 2026-12-17 `00418-3` |
| 16x1 | tcp1 | 31,698.9 | 29.212 | 0.926 | 496 | 803 | 18.1 | 2.0774 | 2026-12-16 `00419-1` |
| 16x1 | tcp1 | 31,563.9 | 29.179 | 0.921 | 498 | 758 | 17.2 | 2.0686 | 2026-12-17 `00419-2` |
| 16x1 | tcp1 | 31,911.0 | 29.238 | 0.933 | 497 | 693 | 17.1 | 2.0913 | 2026-12-17 `00419-3` |
| 32x1 | tcp1 | 32,965.6 | 29.849 | 0.984 | 993 | 1281 | 21.7 | 2.1604 | 2026-12-16 `00420-1` |
| 32x1 | tcp1 | 32,737.4 | 29.569 | 0.968 | 987 | 1840 | 20.9 | 2.1455 | 2026-12-17 `00420-2` |
| 32x1 | tcp1 | 32,620.9 | 30.287 | 0.988 | 1007 | 1205 | 20.5 | 2.1378 | 2026-12-17 `00420-3` |
| 64x1 | tcp1 | **33,167.3** | 29.758 | 0.987 | 1966 | 2479 | 28.6 | 2.1737 | 2026-12-16 `00421-1` |
| 64x1 | tcp1 | 32,743.7 | 29.899 | 0.979 | 1976 | 3011 | 27.6 | 2.1459 | 2026-12-17 `00421-2` |
| 64x1 | tcp1 | 32,772.6 | 29.873 | 0.979 | 1975 | 3017 | 27.6 | 2.1478 | 2026-12-17 `00421-3` |

## Results

### 2026-12-17 — full profile

- **Date:** 2026-12-17 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256` (first sample; full list below)
- 56 clean samples; 18,070,512 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00394-3` | 3,349.3 | 16.123 | 0.054 | 292 | 401 | 15.7 | 1.3× · 0.9× · 133% |
| read-ring `00401-3` | 2,576.3 | 14.362 | 0.037 | 383 | 440 | 15.4 | 1.4× · 1.0× · 103% |
| credit-ring `00408-2` | 2,912.1 | 19.574 | 0.057 | 340 | 373 | 15.1 | 1.1× · 0.9× · 116% |
| tcp1 `00415-2` | 2,512.5 | 20.697 | 0.052 | 395 | 431 | 14.1 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00395-2` | 6,077.9 | 15.137 | 0.092 | 303 | 398 | 16.7 | 1.4× · 0.9× · 112% |
| read-ring `00402-3` | 5,477.0 | 14.241 | 0.078 | 348 | 439 | 15.7 | 1.5× · 1.0× · 101% |
| credit-ring `00409-3` | 5,496.3 | 18.376 | 0.101 | 360 | 419 | 15.6 | 1.2× · 1.0× · 101% |
| tcp1 `00416-2` | 5,424.3 | 21.754 | 0.118 | 370 | 425 | 14.1 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00396-2` | 10,631.2 | 14.486 | 0.154 | 372 | 436 | 18.2 | 1.6× · 0.9× · 101% |
| read-ring `00403-2` | 11,482.2 | 13.673 | 0.157 | 361 | 404 | 16.4 | 1.7× · 0.8× · 109% |
| credit-ring `00410-2` | 11,645.0 | 17.862 | 0.208 | 303 | 444 | 16.3 | 1.3× · 0.9× · 111% |
| tcp1 `00417-3` | 10,518.4 | 23.197 | 0.244 | 365 | 482 | 14.5 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00397-3` | 21,613.1 | 13.649 | 0.295 | 368 | 457 | 21.9 | 1.9× · 0.8× · 112% |
| read-ring `00404-3` | 21,459.1 | 13.141 | 0.282 | 362 | 460 | 17.9 | 1.9× · 0.8× · 111% |
| credit-ring `00411-3` | 22,173.0 | 16.822 | 0.373 | 366 | 453 | 17.9 | 1.5× · 0.8× · 115% |
| tcp1 `00418-3` | 19,318.5 | 25.571 | 0.494 | 401 | 585 | 15.5 | baseline |

#### 16 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00398-2` | 43,749.2 | 12.366 | 0.541 | 378 | 444 | 28.8 | 2.4× · 0.6× · 137% |
| read-ring `00405-3` | 42,543.9 | 12.152 | 0.517 | 375 | 471 | 21.2 | 2.4× · 0.7× · 133% |
| credit-ring `00412-3` | 42,390.6 | 14.815 | 0.628 | 378 | 480 | 21.0 | 2.0× · 0.7× · 133% |
| tcp1 `00419-3` | 31,911.0 | 29.238 | 0.933 | 497 | 693 | 17.1 | baseline |

#### 32 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00399-2` | 82,190.0 | 10.792 | 0.887 | 388 | 486 | 42.9 | 2.7× · 0.3× · 251% |
| read-ring `00406-3` | 81,037.8 | 10.896 | 0.883 | 393 | 522 | 27.4 | 2.7× · 0.3× · 248% |
| credit-ring `00413-2` | 80,813.9 | 11.867 | 0.959 | 391 | 697 | 27.6 | 2.5× · 0.4× · 247% |
| tcp1 `00420-2` | 32,737.4 | 29.569 | 0.968 | 987 | 1840 | 20.9 | baseline |

#### 64 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00400-3` | 97,387.1 | 10.094 | 0.983 | 652 | 1436 | 71.3 | 3.0× · 0.5× · 297% |
| read-ring `00407-2` | 98,548.5 | 10.066 | 0.992 | 625 | 951 | 40.1 | 3.0× · 0.3× · 301% |
| credit-ring `00414-3` | 89,726.6 | 11.056 | 0.992 | 651 | 1151 | 39.8 | 2.7× · 0.4× · 274% |
| tcp1 `00421-3` | 32,772.6 | 29.873 | 0.979 | 1975 | 3017 | 27.6 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00394-2, 00394-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00401-2, 00401-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00408-2, 00408-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00415-2, 00415-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00395-2, 00395-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00402-2, 00402-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00409-2, 00409-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00416-2, 00416-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00396-2, 00396-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00403-2, 00403-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00410-2, 00410-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00417-2, 00417-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00397-2, 00397-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00404-2, 00404-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00411-2, 00411-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00418-2, 00418-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00398-2, 00398-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00405-2, 00405-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00412-2, 00412-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00419-2, 00419-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00399-2, 00399-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00406-2, 00406-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00413-2, 00413-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00420-2, 00420-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00400-2, 00400-3: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00407-2, 00407-3: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00414-2, 00414-3: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00421-2, 00421-3: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256` (first sample; full list below)
- 28 clean samples; 9,011,320 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00394-1` | 2,616.5 | 16.052 | 0.042 | 380 | 414 | 16.8 | 1.3× · 1.0× · 103% |
| read-ring `00401-1` | 2,618.3 | 14.513 | 0.038 | 380 | 411 | 15.9 | 1.4× · 1.0× · 103% |
| credit-ring `00408-1` | 2,668.6 | 19.486 | 0.052 | 371 | 405 | 16.2 | 1.1× · 1.0× · 105% |
| tcp1 `00415-1` | 2,542.0 | 20.850 | 0.053 | 391 | 414 | 14.9 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00395-1` | 5,688.2 | 15.295 | 0.087 | 340 | 401 | 17.5 | 1.5× · 0.7× · 123% |
| read-ring `00402-1` | 5,399.2 | 14.632 | 0.079 | 364 | 421 | 16.5 | 1.5× · 0.7× · 116% |
| credit-ring `00409-1` | 5,161.0 | 18.989 | 0.098 | 386 | 422 | 16.8 | 1.2× · 0.7× · 111% |
| tcp1 `00416-1` | 4,642.2 | 22.188 | 0.103 | 427 | 574 | 15.3 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00396-1` | 10,829.1 | 14.313 | 0.155 | 373 | 418 | 19.0 | 1.6× · 0.9× · 108% |
| read-ring `00403-1` | 10,451.6 | 13.969 | 0.146 | 375 | 455 | 17.3 | 1.6× · 0.9× · 104% |
| credit-ring `00410-1` | 11,119.6 | 17.896 | 0.199 | 351 | 503 | 17.4 | 1.3× · 1.1× · 111% |
| tcp1 `00417-1` | 10,003.3 | 22.992 | 0.230 | 405 | 479 | 15.6 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00397-1` | 21,429.8 | 13.719 | 0.294 | 377 | 448 | 22.9 | 1.9× · 0.8× · 114% |
| read-ring `00404-1` | 22,263.1 | 12.891 | 0.287 | 356 | 502 | 18.6 | 2.0× · 0.9× · 118% |
| credit-ring `00411-1` | 21,745.0 | 16.785 | 0.365 | 373 | 430 | 18.6 | 1.5× · 0.8× · 116% |
| tcp1 `00418-1` | 18,816.5 | 25.456 | 0.479 | 423 | 559 | 16.3 | baseline |

#### 16 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00398-1` | 42,097.6 | 12.471 | 0.525 | 379 | 464 | 29.6 | 2.3× · 0.6× · 133% |
| read-ring `00405-1` | 43,886.0 | 12.259 | 0.538 | 357 | 452 | 21.7 | 2.4× · 0.6× · 138% |
| credit-ring `00412-1` | 42,717.5 | 14.912 | 0.637 | 372 | 451 | 22.3 | 2.0× · 0.6× · 135% |
| tcp1 `00419-1` | 31,698.9 | 29.212 | 0.926 | 496 | 803 | 18.1 | baseline |

#### 32 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00399-1` | 79,173.3 | 10.913 | 0.864 | 394 | 947 | 43.7 | 2.7× · 0.7× · 240% |
| read-ring `00406-1` | 78,981.1 | 10.939 | 0.864 | 406 | 523 | 28.0 | 2.7× · 0.4× · 240% |
| credit-ring `00413-1` | 80,206.0 | 12.056 | 0.967 | 393 | 554 | 28.1 | 2.5× · 0.4× · 243% |
| tcp1 `00420-1` | 32,965.6 | 29.849 | 0.984 | 993 | 1281 | 21.7 | baseline |

#### 64 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00400-1` | 92,335.0 | 10.245 | 0.946 | 668 | 1820 | 72.3 | 2.9× · 0.7× · 278% |
| read-ring `00407-1` | 96,613.4 | 10.185 | 0.984 | 634 | 1018 | 40.9 | 2.9× · 0.4× · 291% |
| credit-ring `00414-1` | 89,296.3 | 11.098 | 0.991 | 653 | 1162 | 40.6 | 2.7× · 0.5× · 269% |
| tcp1 `00421-1` | 33,167.3 | 29.758 | 0.987 | 1966 | 2479 | 28.6 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00394-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00401-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00408-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00415-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00395-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00402-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00409-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00416-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00396-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00403-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00410-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00417-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00397-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00404-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00411-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00418-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00398-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00405-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00412-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00419-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=16 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00399-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00406-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00413-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00420-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=32 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00400-1: `just run-bench mode=rh1 transport=send-recv payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00407-1: `just run-bench mode=rh1 transport=read-ring payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00414-1: `just run-bench mode=rh1 transport=credit-ring payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00421-1: `just run-bench mode=tcp1 transport=tcp payload=8192 threads=1 connections=64 in_flight=1 duration=10 warmup=3 min_available_mb=256`

</details>
