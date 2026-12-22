# Echo, 8 KiB

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

[Scenario](../../../../../bench/scenarios/echo.md) · [Scoreboard](../scoreboard.md)

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md#hardware-exclusions).

## Comparison

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 300,427.4 | 3.309 | 0.994 | 523 | 3.7× | 0.2× | 381% |
| read-ring | 101,895.6 | 6.899 | 0.703 | 854 | 2.0× | 0.4× | 129% |
| credit-ring | 149,703.9 | 6.159 | 0.922 | 1067 | 2.0× | 0.5× | 190% |
| tcp | 78,932.9 | 12.403 | 0.979 | 2231 | - | - | baseline |

Peak configs: send-recv 8x16 (2026-12-17, 00159-1); read-ring 8x8 (2026-12-17, 00171-1); credit-ring 8x16 (2026-12-17, 00191-1); tcp 8x16 (2026-12-17, 00207-2).

## send-recv sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo | 2,871.4 | 12.537 | 0.036 | 345 | 439 | 10.3 | 0.1882 | 2026-12-16 `00144-1` |
| 1x1 | echo | 3,624.6 | 12.415 | 0.045 | 272 | 300 | 9.9 | 0.2375 | 2026-12-17 `00144-2` |
| 1x1 | echo | 2,597.4 | 12.705 | 0.033 | 381 | 427 | 9.9 | 0.1702 | 2026-12-17 `00144-3` |
| 1x4 | echo | 12,749.5 | 11.844 | 0.151 | 310 | 335 | 10.6 | 0.8356 | 2026-12-16 `00148-1` |
| 1x4 | echo | 10,438.0 | 11.784 | 0.123 | 380 | 414 | 9.9 | 0.6841 | 2026-12-17 `00148-2` |
| 1x4 | echo | 9,990.1 | 11.912 | 0.119 | 399 | 422 | 9.9 | 0.6547 | 2026-12-17 `00148-3` |
| 1x8 | echo | 20,807.3 | 10.814 | 0.225 | 381 | 452 | 10.1 | 1.3636 | 2026-12-17 `00152-1` |
| 1x8 | echo | 20,646.2 | 10.946 | 0.226 | 382 | 420 | 10.0 | 1.3531 | 2026-12-17 `00152-2` |
| 1x8 | echo | 24,262.0 | 11.417 | 0.277 | 327 | 355 | 10.1 | 1.5900 | 2026-12-17 `00152-3` |
| 1x16 | echo | 36,583.7 | 9.567 | 0.350 | 435 | 491 | 10.3 | 2.3975 | 2026-12-17 `00156-1` |
| 1x16 | echo | 39,029.8 | 8.968 | 0.350 | 405 | 444 | 10.2 | 2.5579 | 2026-12-17 `00156-2` |
| 1x16 | echo | 39,090.3 | 8.800 | 0.344 | 405 | 445 | 10.2 | 2.5618 | 2026-12-17 `00156-3` |
| 2x1 | echo | 5,780.7 | 11.936 | 0.069 | 340 | 378 | 11.0 | 0.3788 | 2026-12-16 `00145-1` |
| 2x1 | echo | 5,734.9 | 12.032 | 0.069 | 318 | 409 | 10.1 | 0.3758 | 2026-12-17 `00145-2` |
| 2x1 | echo | 6,073.8 | 11.690 | 0.071 | 287 | 416 | 10.2 | 0.3981 | 2026-12-17 `00145-3` |
| 2x4 | echo | 23,700.2 | 10.675 | 0.253 | 337 | 365 | 11.0 | 1.5532 | 2026-12-17 `00149-1` |
| 2x4 | echo | 19,804.9 | 10.654 | 0.211 | 400 | 449 | 10.2 | 1.2979 | 2026-12-17 `00149-2` |
| 2x4 | echo | 22,772.1 | 10.539 | 0.240 | 320 | 418 | 10.3 | 1.4924 | 2026-12-17 `00149-3` |
| 2x8 | echo | 47,095.6 | 9.449 | 0.445 | 331 | 394 | 10.5 | 3.0865 | 2026-12-17 `00153-1` |
| 2x8 | echo | 40,870.4 | 9.665 | 0.395 | 390 | 425 | 10.5 | 2.6785 | 2026-12-17 `00153-2` |
| 2x8 | echo | 42,633.6 | 9.546 | 0.407 | 366 | 448 | 10.5 | 2.7940 | 2026-12-17 `00153-3` |
| 2x16 | echo | 83,620.4 | 7.187 | 0.601 | 379 | 423 | 10.6 | 5.4801 | 2026-12-17 `00157-1` |
| 2x16 | echo | 81,854.9 | 7.171 | 0.587 | 384 | 603 | 10.7 | 5.3644 | 2026-12-17 `00157-2` |
| 2x16 | echo | 86,890.3 | 7.078 | 0.615 | 364 | 421 | 10.8 | 5.6944 | 2026-12-17 `00157-3` |
| 4x1 | echo | 10,981.4 | 11.201 | 0.123 | 360 | 398 | 11.3 | 0.7197 | 2026-12-16 `00146-1` |
| 4x1 | echo | 10,515.2 | 11.317 | 0.119 | 388 | 413 | 10.6 | 0.6891 | 2026-12-17 `00146-2` |
| 4x1 | echo | 11,190.2 | 11.170 | 0.125 | 360 | 414 | 10.5 | 0.7334 | 2026-12-17 `00146-3` |
| 4x4 | echo | 43,396.8 | 9.286 | 0.403 | 362 | 419 | 10.7 | 2.8441 | 2026-12-17 `00150-1` |
| 4x4 | echo | 43,668.2 | 9.297 | 0.406 | 353 | 439 | 10.8 | 2.8618 | 2026-12-17 `00150-2` |
| 4x4 | echo | 45,045.9 | 9.302 | 0.419 | 355 | 425 | 10.9 | 2.9521 | 2026-12-17 `00150-3` |
| 4x8 | echo | 85,871.6 | 7.604 | 0.653 | 379 | 422 | 11.0 | 5.6277 | 2026-12-17 `00154-1` |
| 4x8 | echo | 88,024.8 | 7.532 | 0.663 | 362 | 415 | 11.3 | 5.7688 | 2026-12-17 `00154-2` |
| 4x8 | echo | 91,781.4 | 7.496 | 0.688 | 324 | 650 | 11.0 | 6.0150 | 2026-12-17 `00154-3` |
| 4x16 | echo | 172,554.2 | 5.534 | 0.955 | 370 | 443 | 11.4 | 11.3085 | 2026-12-17 `00158-1` |
| 4x16 | echo | 158,647.5 | 5.553 | 0.881 | 393 | 814 | 11.5 | 10.3971 | 2026-12-17 `00158-2` |
| 4x16 | echo | 155,660.3 | 5.975 | 0.930 | 406 | 473 | 11.6 | 10.2014 | 2026-12-17 `00158-3` |
| 8x1 | echo | 23,298.7 | 10.129 | 0.236 | 332 | 408 | 12.1 | 1.5269 | 2026-12-16 `00147-1` |
| 8x1 | echo | 22,952.9 | 10.238 | 0.235 | 347 | 427 | 11.6 | 1.5042 | 2026-12-17 `00147-2` |
| 8x1 | echo | 24,421.1 | 9.909 | 0.242 | 327 | 372 | 11.6 | 1.6005 | 2026-12-17 `00147-3` |
| 8x4 | echo | 79,851.8 | 7.501 | 0.599 | 366 | 1367 | 11.7 | 5.2332 | 2026-12-17 `00151-1` |
| 8x4 | echo | 92,048.1 | 7.583 | 0.698 | 346 | 418 | 11.8 | 6.0325 | 2026-12-17 `00151-2` |
| 8x4 | echo | 84,453.3 | 7.685 | 0.649 | 373 | 622 | 11.9 | 5.5347 | 2026-12-17 `00151-3` |
| 8x8 | echo | 169,899.5 | 5.656 | 0.961 | 374 | 456 | 12.3 | 11.1345 | 2026-12-17 `00155-1` |
| 8x8 | echo | 176,008.5 | 5.522 | 0.972 | 364 | 443 | 12.5 | 11.5349 | 2026-12-17 `00155-2` |
| 8x8 | echo | 161,628.0 | 5.661 | 0.915 | 381 | 988 | 12.5 | 10.5925 | 2026-12-17 `00155-3` |
| 8x16 | echo | **300,427.4** | 3.309 | 0.994 | 429 | 523 | 13.4 | 19.6888 | 2026-12-17 `00159-1` |
| 8x16 | echo | 292,210.9 | 3.357 | 0.981 | 430 | 547 | 13.3 | 19.1503 | 2026-12-17 `00159-2` |
| 8x16 | echo | 275,218.4 | 3.459 | 0.952 | 454 | 941 | 13.5 | 18.0367 | 2026-12-17 `00159-3` |

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo | 3,579.4 | 12.572 | 0.045 | 273 | 387 | 10.7 | 0.2346 | 2026-12-16 `00160-1` |
| 1x1 | echo | 2,870.5 | 12.890 | 0.037 | 344 | 440 | 10.2 | 0.1881 | 2026-12-17 `00160-2` |
| 1x1 | echo | 2,611.9 | 12.634 | 0.033 | 377 | 441 | 10.1 | 0.1712 | 2026-12-17 `00160-3` |
| 1x4 | echo | 10,262.1 | 11.401 | 0.117 | 331 | 583 | 10.6 | 0.6725 | 2026-12-17 `00164-1` |
| 1x4 | echo | 11,431.1 | 11.460 | 0.131 | 299 | 522 | 10.1 | 0.7491 | 2026-12-17 `00164-2` |
| 1x4 | echo | 9,775.1 | 11.151 | 0.109 | 348 | 612 | 10.2 | 0.6406 | 2026-12-17 `00164-3` |
| 1x8 | echo | 11,868.5 | 10.869 | 0.129 | 490 | 886 | 10.3 | 0.7778 | 2026-12-17 `00168-1` |
| 1x8 | echo | 14,009.0 | 11.136 | 0.156 | 420 | 746 | 10.1 | 0.9181 | 2026-12-17 `00168-2` |
| 1x8 | echo | 14,045.2 | 10.965 | 0.154 | 422 | 741 | 10.2 | 0.9205 | 2026-12-17 `00168-3` |
| 1x16 | echo | 13,480.3 | 10.608 | 0.143 | 693 | 1301 | 10.2 | 0.8834 | 2026-12-17 `00172-1` |
| 1x16 | echo | 11,841.4 | 10.725 | 0.127 | 838 | 1602 | 10.1 | 0.7760 | 2026-12-17 `00172-2` |
| 1x16 | echo | 11,968.8 | 10.611 | 0.127 | 790 | 1427 | 10.2 | 0.7844 | 2026-12-17 `00172-3` |
| 2x1 | echo | 5,150.0 | 12.427 | 0.064 | 372 | 432 | 11.1 | 0.3375 | 2026-12-16 `00161-1` |
| 2x1 | echo | 5,503.9 | 12.355 | 0.068 | 355 | 400 | 10.4 | 0.3607 | 2026-12-17 `00161-2` |
| 2x1 | echo | 6,053.7 | 11.894 | 0.072 | 326 | 369 | 10.5 | 0.3967 | 2026-12-17 `00161-3` |
| 2x4 | echo | 17,597.0 | 10.684 | 0.188 | 386 | 714 | 10.9 | 1.1532 | 2026-12-17 `00165-1` |
| 2x4 | echo | 17,256.4 | 10.605 | 0.183 | 400 | 748 | 10.7 | 1.1309 | 2026-12-17 `00165-2` |
| 2x4 | echo | 16,893.3 | 10.714 | 0.181 | 415 | 790 | 10.6 | 1.1071 | 2026-12-17 `00165-3` |
| 2x8 | echo | 24,626.1 | 9.908 | 0.244 | 474 | 869 | 10.5 | 1.6139 | 2026-12-17 `00169-1` |
| 2x8 | echo | 24,992.6 | 10.043 | 0.251 | 465 | 841 | 10.6 | 1.6379 | 2026-12-17 `00169-2` |
| 2x8 | echo | 24,245.9 | 10.022 | 0.243 | 479 | 909 | 10.3 | 1.5890 | 2026-12-17 `00169-3` |
| 2x16 | echo | 25,830.7 | 9.756 | 0.252 | 726 | 1397 | 10.5 | 1.6928 | 2026-12-17 `00173-1` |
| 2x16 | echo | 26,873.3 | 9.712 | 0.261 | 661 | 1347 | 10.6 | 1.7612 | 2026-12-17 `00173-2` |
| 2x16 | echo | 25,672.1 | 9.933 | 0.255 | 1009 | 1549 | 10.5 | 1.6824 | 2026-12-17 `00173-3` |
| 4x1 | echo | 11,875.2 | 11.452 | 0.136 | 335 | 379 | 11.5 | 0.7783 | 2026-12-16 `00162-1` |
| 4x1 | echo | 11,419.4 | 11.472 | 0.131 | 352 | 404 | 11.1 | 0.7484 | 2026-12-17 `00162-2` |
| 4x1 | echo | 10,898.6 | 11.745 | 0.128 | 367 | 436 | 11.1 | 0.7143 | 2026-12-17 `00162-3` |
| 4x4 | echo | 33,833.7 | 9.635 | 0.326 | 401 | 736 | 11.1 | 2.2173 | 2026-12-17 `00166-1` |
| 4x4 | echo | 34,303.0 | 9.620 | 0.330 | 396 | 722 | 11.1 | 2.2481 | 2026-12-17 `00166-2` |
| 4x4 | echo | 41,807.1 | 9.352 | 0.391 | 329 | 592 | 11.1 | 2.7399 | 2026-12-17 `00166-3` |
| 4x8 | echo | 49,763.9 | 8.560 | 0.426 | 454 | 1190 | 11.2 | 3.2613 | 2026-12-17 `00170-1` |
| 4x8 | echo | 47,625.7 | 8.714 | 0.415 | 478 | 1131 | 11.0 | 3.1212 | 2026-12-17 `00170-2` |
| 4x8 | echo | 51,029.8 | 8.779 | 0.448 | 454 | 901 | 11.0 | 3.3443 | 2026-12-17 `00170-3` |
| 4x16 | echo | 53,965.3 | 8.635 | 0.466 | 707 | 1386 | 11.2 | 3.5367 | 2026-12-17 `00174-1` |
| 4x16 | echo | 57,334.8 | 8.285 | 0.475 | 594 | 1291 | 11.0 | 3.7575 | 2026-12-17 `00174-2` |
| 4x16 | echo | 54,202.1 | 8.321 | 0.451 | 718 | 1365 | 10.8 | 3.5522 | 2026-12-17 `00174-3` |
| 8x1 | echo | 21,612.9 | 10.503 | 0.227 | 369 | 413 | 12.9 | 1.4164 | 2026-12-16 `00163-1` |
| 8x1 | echo | 22,673.4 | 10.409 | 0.236 | 352 | 420 | 12.4 | 1.4859 | 2026-12-17 `00163-2` |
| 8x1 | echo | 21,360.7 | 10.440 | 0.223 | 378 | 414 | 12.4 | 1.3999 | 2026-12-17 `00163-3` |
| 8x4 | echo | 74,125.5 | 8.040 | 0.596 | 377 | 729 | 12.9 | 4.8579 | 2026-12-17 `00167-1` |
| 8x4 | echo | 72,313.7 | 8.159 | 0.590 | 381 | 722 | 12.4 | 4.7392 | 2026-12-17 `00167-2` |
| 8x4 | echo | 73,865.8 | 8.028 | 0.593 | 382 | 727 | 12.4 | 4.8409 | 2026-12-17 `00167-3` |
| 8x8 | echo | **101,895.6** | 6.899 | 0.703 | 457 | 854 | 12.3 | 6.6778 | 2026-12-17 `00171-1` |
| 8x8 | echo | 97,952.2 | 7.034 | 0.689 | 473 | 899 | 12.3 | 6.4194 | 2026-12-17 `00171-2` |
| 8x8 | echo | 99,460.1 | 7.149 | 0.711 | 462 | 853 | 12.5 | 6.5182 | 2026-12-17 `00171-3` |
| 8x16 | echo | 101,553.6 | 6.785 | 0.689 | 697 | 1915 | 12.4 | 6.6554 | 2026-12-17 `00175-1` |
| 8x16 | echo | 97,478.2 | 7.037 | 0.686 | 745 | 1606 | 12.5 | 6.3883 | 2026-12-17 `00175-2` |
| 8x16 | echo | 97,444.0 | 7.112 | 0.693 | 792 | 1556 | 12.3 | 6.3861 | 2026-12-17 `00175-3` |

## credit-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo | 2,726.8 | 11.002 | 0.030 | 364 | 394 | 11.0 | 0.1787 | 2026-12-16 `00176-1` |
| 1x1 | echo | 2,438.1 | 11.484 | 0.028 | 407 | 438 | 10.2 | 0.1598 | 2026-12-17 `00176-2` |
| 1x1 | echo | 3,119.7 | 11.860 | 0.037 | 316 | 357 | 10.2 | 0.2045 | 2026-12-17 `00176-3` |
| 1x4 | echo | 11,119.5 | 11.242 | 0.125 | 358 | 390 | 10.9 | 0.7287 | 2026-12-17 `00180-1` |
| 1x4 | echo | 11,008.8 | 11.264 | 0.124 | 356 | 500 | 10.2 | 0.7215 | 2026-12-17 `00180-2` |
| 1x4 | echo | 11,146.9 | 11.124 | 0.124 | 354 | 453 | 10.2 | 0.7305 | 2026-12-17 `00180-3` |
| 1x8 | echo | 21,651.1 | 10.762 | 0.233 | 337 | 481 | 10.3 | 1.4189 | 2026-12-17 `00184-1` |
| 1x8 | echo | 1,258.2 | 10.332 | 0.013 | 435 | 683 | 10.2 | 0.0825 | 2026-12-17 `00184-2` |
| 1x8 | echo | 17,708.7 | 10.786 | 0.191 | 408 | 617 | 10.2 | 1.1606 | 2026-12-17 `00184-3` |
| 1x16 | echo | 18,044.3 | 11.416 | 0.206 | 777 | 1013 | 10.3 | 1.1826 | 2026-12-17 `00188-1` |
| 1x16 | echo | 16,968.6 | 11.020 | 0.187 | 846 | 1113 | 10.2 | 1.1121 | 2026-12-17 `00188-2` |
| 1x16 | echo | 19,708.5 | 11.315 | 0.223 | 668 | 907 | 10.1 | 1.2916 | 2026-12-17 `00188-3` |
| 2x1 | echo | 5,552.4 | 11.707 | 0.065 | 359 | 484 | 11.2 | 0.3639 | 2026-12-16 `00177-1` |
| 2x1 | echo | 6,056.5 | 11.228 | 0.068 | 327 | 363 | 10.6 | 0.3969 | 2026-12-17 `00177-2` |
| 2x1 | echo | 5,941.8 | 11.276 | 0.067 | 329 | 410 | 10.5 | 0.3894 | 2026-12-17 `00177-3` |
| 2x4 | echo | 20,829.5 | 10.658 | 0.222 | 381 | 420 | 11.0 | 1.3651 | 2026-12-17 `00181-1` |
| 2x4 | echo | 22,378.7 | 10.233 | 0.229 | 354 | 391 | 10.5 | 1.4666 | 2026-12-17 `00181-2` |
| 2x4 | echo | 27,404.7 | 10.473 | 0.287 | 290 | 337 | 10.4 | 1.7960 | 2026-12-17 `00181-3` |
| 2x8 | echo | 36,533.1 | 9.881 | 0.361 | 399 | 594 | 10.4 | 2.3942 | 2026-12-17 `00185-1` |
| 2x8 | echo | 36,629.2 | 9.910 | 0.363 | 413 | 676 | 10.6 | 2.4005 | 2026-12-17 `00185-2` |
| 2x8 | echo | 39,083.8 | 9.723 | 0.380 | 370 | 538 | 10.5 | 2.5614 | 2026-12-17 `00185-3` |
| 2x16 | echo | 39,748.1 | 10.139 | 0.403 | 601 | 862 | 10.5 | 2.6049 | 2026-12-17 `00189-1` |
| 2x16 | echo | 39,614.3 | 9.996 | 0.396 | 700 | 1020 | 10.6 | 2.5962 | 2026-12-17 `00189-2` |
| 2x16 | echo | 37,748.3 | 10.120 | 0.382 | 721 | 969 | 10.5 | 2.4739 | 2026-12-17 `00189-3` |
| 4x1 | echo | 11,389.0 | 10.800 | 0.123 | 332 | 436 | 11.6 | 0.7464 | 2026-12-16 `00178-1` |
| 4x1 | echo | 11,570.6 | 10.890 | 0.126 | 329 | 410 | 11.1 | 0.7583 | 2026-12-17 `00178-2` |
| 4x1 | echo | 11,944.6 | 10.716 | 0.128 | 327 | 559 | 11.2 | 0.7828 | 2026-12-17 `00178-3` |
| 4x4 | echo | 46,633.9 | 9.371 | 0.437 | 338 | 390 | 11.2 | 3.0562 | 2026-12-17 `00182-1` |
| 4x4 | echo | 43,888.5 | 9.524 | 0.418 | 353 | 431 | 11.2 | 2.8763 | 2026-12-17 `00182-2` |
| 4x4 | echo | 44,604.9 | 9.528 | 0.425 | 358 | 417 | 11.2 | 2.9232 | 2026-12-17 `00182-3` |
| 4x8 | echo | 75,580.4 | 8.296 | 0.627 | 385 | 567 | 11.0 | 4.9532 | 2026-12-17 `00186-1` |
| 4x8 | echo | 55,753.5 | 8.807 | 0.491 | 383 | 659 | 11.0 | 3.6539 | 2026-12-17 `00186-2` |
| 4x8 | echo | 69,554.8 | 8.511 | 0.592 | 419 | 637 | 11.2 | 4.5583 | 2026-12-17 `00186-3` |
| 4x16 | echo | 70,739.4 | 8.651 | 0.612 | 698 | 1054 | 11.0 | 4.6360 | 2026-12-17 `00190-1` |
| 4x16 | echo | 72,515.5 | 8.467 | 0.614 | 721 | 1026 | 11.1 | 4.7524 | 2026-12-17 `00190-2` |
| 4x16 | echo | 73,117.9 | 8.520 | 0.623 | 732 | 1029 | 11.1 | 4.7919 | 2026-12-17 `00190-3` |
| 8x1 | echo | 23,990.0 | 10.129 | 0.243 | 321 | 430 | 13.0 | 1.5722 | 2026-12-16 `00179-1` |
| 8x1 | echo | 21,666.2 | 10.200 | 0.221 | 370 | 432 | 12.3 | 1.4199 | 2026-12-17 `00179-2` |
| 8x1 | echo | 22,623.7 | 10.299 | 0.233 | 351 | 430 | 12.3 | 1.4827 | 2026-12-17 `00179-3` |
| 8x4 | echo | 89,128.3 | 7.843 | 0.699 | 353 | 434 | 12.9 | 5.8411 | 2026-12-17 `00183-1` |
| 8x4 | echo | 92,512.0 | 7.772 | 0.719 | 335 | 427 | 12.5 | 6.0629 | 2026-12-17 `00183-2` |
| 8x4 | echo | 97,258.2 | 7.660 | 0.745 | 329 | 417 | 12.3 | 6.3739 | 2026-12-17 `00183-3` |
| 8x8 | echo | 89,744.9 | 7.566 | 0.679 | 386 | 579 | 12.3 | 5.8815 | 2026-12-17 `00187-1` |
| 8x8 | echo | 140,288.2 | 6.251 | 0.877 | 404 | 648 | 12.3 | 9.1939 | 2026-12-17 `00187-2` |
| 8x8 | echo | 118,736.8 | 6.914 | 0.821 | 399 | 667 | 12.3 | 7.7815 | 2026-12-17 `00187-3` |
| 8x16 | echo | **149,703.9** | 6.159 | 0.922 | 719 | 1067 | 12.3 | 9.8110 | 2026-12-17 `00191-1` |
| 8x16 | echo | 127,993.4 | 6.547 | 0.838 | 696 | 1509 | 12.4 | 8.3882 | 2026-12-17 `00191-2` |
| 8x16 | echo | 148,791.3 | 6.150 | 0.915 | 738 | 1123 | 12.3 | 9.7512 | 2026-12-17 `00191-3` |

## tcp sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo | 3,390.5 | 15.927 | 0.054 | 292 | 316 | 9.4 | 0.2222 | 2026-12-16 `00192-1` |
| 1x1 | echo | 2,390.1 | 16.317 | 0.039 | 414 | 452 | 8.8 | 0.1566 | 2026-12-17 `00192-2` |
| 1x1 | echo | 2,722.8 | 16.160 | 0.044 | 362 | 402 | 8.7 | 0.1784 | 2026-12-17 `00192-3` |
| 1x4 | echo | 9,609.3 | 17.899 | 0.172 | 411 | 453 | 9.2 | 0.6298 | 2026-12-17 `00196-1` |
| 1x4 | echo | 9,552.8 | 17.796 | 0.170 | 412 | 469 | 8.6 | 0.6261 | 2026-12-17 `00196-2` |
| 1x4 | echo | 11,504.2 | 17.733 | 0.204 | 342 | 389 | 8.9 | 0.7539 | 2026-12-17 `00196-3` |
| 1x8 | echo | 21,651.9 | 18.890 | 0.409 | 348 | 980 | 8.7 | 1.4190 | 2026-12-17 `00200-1` |
| 1x8 | echo | 16,599.6 | 18.675 | 0.310 | 455 | 1104 | 8.8 | 1.0879 | 2026-12-17 `00200-2` |
| 1x8 | echo | 17,839.9 | 19.058 | 0.340 | 433 | 700 | 8.7 | 1.1692 | 2026-12-17 `00200-3` |
| 1x16 | echo | 36,912.5 | 17.284 | 0.638 | 391 | 813 | 8.7 | 2.4191 | 2026-12-17 `00204-1` |
| 1x16 | echo | 36,418.6 | 19.139 | 0.697 | 411 | 704 | 8.8 | 2.3867 | 2026-12-17 `00204-2` |
| 1x16 | echo | 35,364.2 | 20.077 | 0.710 | 436 | 574 | 8.8 | 2.3176 | 2026-12-17 `00204-3` |
| 2x1 | echo | 4,763.7 | 16.584 | 0.079 | 426 | 524 | 9.6 | 0.3122 | 2026-12-16 `00193-1` |
| 2x1 | echo | 5,243.9 | 16.400 | 0.086 | 363 | 449 | 8.9 | 0.3437 | 2026-12-17 `00193-2` |
| 2x1 | echo | 5,293.8 | 16.434 | 0.087 | 369 | 461 | 8.9 | 0.3469 | 2026-12-17 `00193-3` |
| 2x4 | echo | 18,222.4 | 18.164 | 0.331 | 430 | 521 | 9.5 | 1.1942 | 2026-12-17 `00197-1` |
| 2x4 | echo | 21,561.9 | 18.644 | 0.402 | 364 | 500 | 8.9 | 1.4131 | 2026-12-17 `00197-2` |
| 2x4 | echo | 18,988.5 | 18.432 | 0.350 | 417 | 544 | 9.0 | 1.2444 | 2026-12-17 `00197-3` |
| 2x8 | echo | 35,239.5 | 17.934 | 0.632 | 426 | 630 | 8.9 | 2.3095 | 2026-12-17 `00201-1` |
| 2x8 | echo | 35,394.7 | 17.262 | 0.611 | 422 | 630 | 8.9 | 2.3196 | 2026-12-17 `00201-2` |
| 2x8 | echo | 31,570.3 | 17.675 | 0.558 | 472 | 693 | 9.0 | 2.0690 | 2026-12-17 `00201-3` |
| 2x16 | echo | 49,569.5 | 13.758 | 0.682 | 597 | 873 | 9.0 | 3.2486 | 2026-12-17 `00205-1` |
| 2x16 | echo | 50,318.4 | 12.719 | 0.640 | 588 | 833 | 8.9 | 3.2977 | 2026-12-17 `00205-2` |
| 2x16 | echo | 49,231.4 | 14.990 | 0.738 | 595 | 899 | 8.9 | 3.2264 | 2026-12-17 `00205-3` |
| 4x1 | echo | 9,762.3 | 17.004 | 0.166 | 404 | 485 | 9.6 | 0.6398 | 2026-12-16 `00194-1` |
| 4x1 | echo | 10,745.8 | 17.309 | 0.186 | 361 | 465 | 9.3 | 0.7042 | 2026-12-17 `00194-2` |
| 4x1 | echo | 10,667.5 | 17.717 | 0.189 | 360 | 705 | 9.2 | 0.6991 | 2026-12-17 `00194-3` |
| 4x4 | echo | 33,929.5 | 18.126 | 0.615 | 451 | 688 | 9.3 | 2.2236 | 2026-12-17 `00198-1` |
| 4x4 | echo | 34,314.9 | 18.010 | 0.618 | 442 | 653 | 9.4 | 2.2489 | 2026-12-17 `00198-2` |
| 4x4 | echo | 32,976.3 | 17.679 | 0.583 | 451 | 1035 | 9.2 | 2.1611 | 2026-12-17 `00198-3` |
| 4x8 | echo | 50,280.0 | 14.877 | 0.748 | 592 | 931 | 9.3 | 3.2952 | 2026-12-17 `00202-1` |
| 4x8 | echo | 49,942.7 | 14.777 | 0.738 | 592 | 1095 | 9.0 | 3.2730 | 2026-12-17 `00202-2` |
| 4x8 | echo | 49,660.0 | 14.660 | 0.728 | 593 | 1270 | 9.2 | 3.2545 | 2026-12-17 `00202-3` |
| 4x16 | echo | 71,840.8 | 12.639 | 0.908 | 756 | 1776 | 9.1 | 4.7082 | 2026-12-17 `00206-1` |
| 4x16 | echo | 74,224.2 | 12.759 | 0.947 | 751 | 1368 | 9.1 | 4.8644 | 2026-12-17 `00206-2` |
| 4x16 | echo | 71,558.2 | 12.829 | 0.918 | 770 | 1702 | 9.4 | 4.6896 | 2026-12-17 `00206-3` |
| 8x1 | echo | 20,396.0 | 19.318 | 0.394 | 379 | 546 | 10.5 | 1.3367 | 2026-12-16 `00195-1` |
| 8x1 | echo | 20,850.5 | 19.136 | 0.399 | 378 | 510 | 9.8 | 1.3665 | 2026-12-17 `00195-2` |
| 8x1 | echo | 19,969.8 | 18.979 | 0.379 | 395 | 525 | 9.9 | 1.3087 | 2026-12-17 `00195-3` |
| 8x4 | echo | 51,887.8 | 17.673 | 0.917 | 587 | 921 | 10.4 | 3.4005 | 2026-12-17 `00199-1` |
| 8x4 | echo | 51,116.1 | 17.548 | 0.897 | 596 | 945 | 9.8 | 3.3499 | 2026-12-17 `00199-2` |
| 8x4 | echo | 51,087.3 | 17.499 | 0.894 | 597 | 933 | 9.7 | 3.3481 | 2026-12-17 `00199-3` |
| 8x8 | echo | 65,384.5 | 14.025 | 0.917 | 952 | 1980 | 9.8 | 4.2850 | 2026-12-17 `00203-1` |
| 8x8 | echo | 65,273.7 | 14.432 | 0.942 | 962 | 1833 | 9.9 | 4.2778 | 2026-12-17 `00203-2` |
| 8x8 | echo | 64,708.1 | 14.079 | 0.911 | 961 | 2018 | 9.7 | 4.2407 | 2026-12-17 `00203-3` |
| 8x16 | echo | 78,305.7 | 12.566 | 0.984 | 1633 | 2205 | 10.0 | 5.1318 | 2026-12-17 `00207-1` |
| 8x16 | echo | **78,932.9** | 12.403 | 0.979 | 1617 | 2231 | 9.9 | 5.1729 | 2026-12-17 `00207-2` |
| 8x16 | echo | 78,527.1 | 12.569 | 0.987 | 1631 | 2191 | 9.8 | 5.1464 | 2026-12-17 `00207-3` |

## Results

### 2026-12-17 — full profile

- **Date:** 2026-12-17 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 175 clean samples; 86,474,865 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00144-2` | 3,624.6 | 12.415 | 0.045 | 272 | 300 | 9.9 | 1.3× · 0.7× · 133% |
| read-ring `00160-2` | 2,870.5 | 12.890 | 0.037 | 344 | 440 | 10.2 | 1.3× · 1.1× · 105% |
| credit-ring `00176-3` | 3,119.7 | 11.860 | 0.037 | 316 | 357 | 10.2 | 1.4× · 0.9× · 115% |
| tcp `00192-3` | 2,722.8 | 16.160 | 0.044 | 362 | 402 | 8.7 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00148-2` | 10,438.0 | 11.784 | 0.123 | 380 | 414 | 9.9 | 1.5× · 1.1× · 91% |
| read-ring `00164-2` | 11,431.1 | 11.460 | 0.131 | 299 | 522 | 10.1 | 1.5× · 1.3× · 99% |
| credit-ring `00180-3` | 11,146.9 | 11.124 | 0.124 | 354 | 453 | 10.2 | 1.6× · 1.2× · 97% |
| tcp `00196-3` | 11,504.2 | 17.733 | 0.204 | 342 | 389 | 8.9 | baseline |

#### 1 connection(s), depth 8

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00152-3` | 24,262.0 | 11.417 | 0.277 | 327 | 355 | 10.1 | 1.7× · 0.4× · 112% |
| read-ring `00168-3` | 14,045.2 | 10.965 | 0.154 | 422 | 741 | 10.2 | 1.7× · 0.8× · 65% |
| credit-ring `00184-1` | 21,651.1 | 10.762 | 0.233 | 337 | 481 | 10.3 | 1.8× · 0.5× · 100% |
| tcp `00200-1` | 21,651.9 | 18.890 | 0.409 | 348 | 980 | 8.7 | baseline |

#### 1 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00156-3` | 39,090.3 | 8.800 | 0.344 | 405 | 445 | 10.2 | 2.0× · 0.5× · 106% |
| read-ring `00172-1` | 13,480.3 | 10.608 | 0.143 | 693 | 1301 | 10.2 | 1.6× · 1.6× · 37% |
| credit-ring `00188-3` | 19,708.5 | 11.315 | 0.223 | 668 | 907 | 10.1 | 1.5× · 1.1× · 53% |
| tcp `00204-1` | 36,912.5 | 17.284 | 0.638 | 391 | 813 | 8.7 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00145-3` | 6,073.8 | 11.690 | 0.071 | 287 | 416 | 10.2 | 1.4× · 0.9× · 115% |
| read-ring `00161-3` | 6,053.7 | 11.894 | 0.072 | 326 | 369 | 10.5 | 1.4× · 0.8× · 114% |
| credit-ring `00177-2` | 6,056.5 | 11.228 | 0.068 | 327 | 363 | 10.6 | 1.5× · 0.8× · 114% |
| tcp `00193-3` | 5,293.8 | 16.434 | 0.087 | 369 | 461 | 8.9 | baseline |

#### 2 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00149-1` | 23,700.2 | 10.675 | 0.253 | 337 | 365 | 11.0 | 1.7× · 0.7× · 110% |
| read-ring `00165-1` | 17,597.0 | 10.684 | 0.188 | 386 | 714 | 10.9 | 1.7× · 1.4× · 82% |
| credit-ring `00181-3` | 27,404.7 | 10.473 | 0.287 | 290 | 337 | 10.4 | 1.8× · 0.7× · 127% |
| tcp `00197-2` | 21,561.9 | 18.644 | 0.402 | 364 | 500 | 8.9 | baseline |

#### 2 connection(s), depth 8

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00153-1` | 47,095.6 | 9.449 | 0.445 | 331 | 394 | 10.5 | 1.8× · 0.6× · 133% |
| read-ring `00169-2` | 24,992.6 | 10.043 | 0.251 | 465 | 841 | 10.6 | 1.7× · 1.3× · 71% |
| credit-ring `00185-3` | 39,083.8 | 9.723 | 0.380 | 370 | 538 | 10.5 | 1.8× · 0.9× · 110% |
| tcp `00201-2` | 35,394.7 | 17.262 | 0.611 | 422 | 630 | 8.9 | baseline |

#### 2 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00157-3` | 86,890.3 | 7.078 | 0.615 | 364 | 421 | 10.8 | 1.8× · 0.5× · 173% |
| read-ring `00173-2` | 26,873.3 | 9.712 | 0.261 | 661 | 1347 | 10.6 | 1.3× · 1.6× · 53% |
| credit-ring `00189-1` | 39,748.1 | 10.139 | 0.403 | 601 | 862 | 10.5 | 1.3× · 1.0× · 79% |
| tcp `00205-2` | 50,318.4 | 12.719 | 0.640 | 588 | 833 | 8.9 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00146-3` | 11,190.2 | 11.170 | 0.125 | 360 | 414 | 10.5 | 1.5× · 0.9× · 104% |
| read-ring `00162-2` | 11,419.4 | 11.472 | 0.131 | 352 | 404 | 11.1 | 1.5× · 0.9× · 106% |
| credit-ring `00178-3` | 11,944.6 | 10.716 | 0.128 | 327 | 559 | 11.2 | 1.6× · 1.2× · 111% |
| tcp `00194-2` | 10,745.8 | 17.309 | 0.186 | 361 | 465 | 9.3 | baseline |

#### 4 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00150-3` | 45,045.9 | 9.302 | 0.419 | 355 | 425 | 10.9 | 1.9× · 0.7× · 131% |
| read-ring `00166-3` | 41,807.1 | 9.352 | 0.391 | 329 | 592 | 11.1 | 1.9× · 0.9× · 122% |
| credit-ring `00182-1` | 46,633.9 | 9.371 | 0.437 | 338 | 390 | 11.2 | 1.9× · 0.6× · 136% |
| tcp `00198-2` | 34,314.9 | 18.010 | 0.618 | 442 | 653 | 9.4 | baseline |

#### 4 connection(s), depth 8

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00154-3` | 91,781.4 | 7.496 | 0.688 | 324 | 650 | 11.0 | 2.0× · 0.7× · 183% |
| read-ring `00170-3` | 51,029.8 | 8.779 | 0.448 | 454 | 901 | 11.0 | 1.7× · 1.0× · 101% |
| credit-ring `00186-1` | 75,580.4 | 8.296 | 0.627 | 385 | 567 | 11.0 | 1.8× · 0.6× · 150% |
| tcp `00202-1` | 50,280.0 | 14.877 | 0.748 | 592 | 931 | 9.3 | baseline |

#### 4 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00158-1` | 172,554.2 | 5.534 | 0.955 | 370 | 443 | 11.4 | 2.3× · 0.3× · 232% |
| read-ring `00174-2` | 57,334.8 | 8.285 | 0.475 | 594 | 1291 | 11.0 | 1.5× · 0.9× · 77% |
| credit-ring `00190-3` | 73,117.9 | 8.520 | 0.623 | 732 | 1029 | 11.1 | 1.5× · 0.8× · 99% |
| tcp `00206-2` | 74,224.2 | 12.759 | 0.947 | 751 | 1368 | 9.1 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00147-3` | 24,421.1 | 9.909 | 0.242 | 327 | 372 | 11.6 | 1.9× · 0.7× · 117% |
| read-ring `00163-2` | 22,673.4 | 10.409 | 0.236 | 352 | 420 | 12.4 | 1.8× · 0.8× · 109% |
| credit-ring `00179-3` | 22,623.7 | 10.299 | 0.233 | 351 | 430 | 12.3 | 1.9× · 0.8× · 109% |
| tcp `00195-2` | 20,850.5 | 19.136 | 0.399 | 378 | 510 | 9.8 | baseline |

#### 8 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00151-2` | 92,048.1 | 7.583 | 0.698 | 346 | 418 | 11.8 | 2.3× · 0.5× · 177% |
| read-ring `00167-1` | 74,125.5 | 8.040 | 0.596 | 377 | 729 | 12.9 | 2.2× · 0.8× · 143% |
| credit-ring `00183-3` | 97,258.2 | 7.660 | 0.745 | 329 | 417 | 12.3 | 2.3× · 0.5× · 187% |
| tcp `00199-1` | 51,887.8 | 17.673 | 0.917 | 587 | 921 | 10.4 | baseline |

#### 8 connection(s), depth 8

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00155-2` | 176,008.5 | 5.522 | 0.972 | 364 | 443 | 12.5 | 2.5× · 0.2× · 269% |
| read-ring `00171-1` | 101,895.6 | 6.899 | 0.703 | 457 | 854 | 12.3 | 2.0× · 0.4× · 156% |
| credit-ring `00187-2` | 140,288.2 | 6.251 | 0.877 | 404 | 648 | 12.3 | 2.2× · 0.3× · 215% |
| tcp `00203-1` | 65,384.5 | 14.025 | 0.917 | 952 | 1980 | 9.8 | baseline |

#### 8 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00159-1` | 300,427.4 | 3.309 | 0.994 | 429 | 523 | 13.4 | 3.7× · 0.2× · 381% |
| read-ring `00175-1` | 101,553.6 | 6.785 | 0.689 | 697 | 1915 | 12.4 | 1.8× · 0.9× · 129% |
| credit-ring `00191-1` | 149,703.9 | 6.159 | 0.922 | 719 | 1067 | 12.3 | 2.0× · 0.5× · 190% |
| tcp `00207-2` | 78,932.9 | 12.403 | 0.979 | 1617 | 2231 | 9.9 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00164-1, 00164-2, 00164-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00180-1, 00180-2, 00180-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00196-1, 00196-2, 00196-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00149-1, 00149-2, 00149-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00165-1, 00165-2, 00165-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00181-1, 00181-2, 00181-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00197-1, 00197-2, 00197-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00150-1, 00150-2, 00150-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00166-1, 00166-2, 00166-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00182-1, 00182-2, 00182-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00198-1, 00198-2, 00198-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00151-1, 00151-2, 00151-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00167-1, 00167-2, 00167-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00183-1, 00183-2, 00183-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00199-1, 00199-2, 00199-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00152-1, 00152-2, 00152-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00168-1, 00168-2, 00168-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00184-1, 00184-2, 00184-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=1 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00200-1, 00200-2, 00200-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=1 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00153-1, 00153-2, 00153-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=2 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00169-1, 00169-2, 00169-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00185-1, 00185-2, 00185-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=2 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00201-1, 00201-2, 00201-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=2 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00154-1, 00154-2, 00154-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=4 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00170-1, 00170-2, 00170-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00186-1, 00186-2, 00186-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=4 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00202-1, 00202-2, 00202-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=4 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00155-1, 00155-2, 00155-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=8 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00171-1, 00171-2, 00171-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00187-1, 00187-2, 00187-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=8 in_flight=8 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00203-1, 00203-2, 00203-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=8 in_flight=8 duration=10 warmup=3 min_available_mb=256`
- 00156-1, 00156-2, 00156-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00172-1, 00172-2, 00172-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00188-1, 00188-2, 00188-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00204-1, 00204-2, 00204-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=1 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00157-1, 00157-2, 00157-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=2 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00173-1, 00173-2, 00173-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00189-1, 00189-2, 00189-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00205-1, 00205-2, 00205-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=2 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00158-1, 00158-2, 00158-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=4 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00174-1, 00174-2, 00174-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00190-1, 00190-2, 00190-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00206-1, 00206-2, 00206-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=4 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00159-1, 00159-2, 00159-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=8 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00175-1, 00175-2, 00175-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00191-1, 00191-2, 00191-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00207-1, 00207-2, 00207-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=8 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00144-2, 00144-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00160-2, 00160-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00176-2, 00176-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00192-2, 00192-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00145-2, 00145-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00161-2, 00161-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00177-2, 00177-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00193-2, 00193-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00146-2, 00146-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00162-2, 00162-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00178-2, 00178-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00194-2, 00194-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00147-2, 00147-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00163-2, 00163-3: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00179-2, 00179-3: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00195-2, 00195-3: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00148-2, 00148-3: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256` (first sample; full list below)
- 17 clean samples; 1,798,699 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00144-1` | 2,871.4 | 12.537 | 0.036 | 345 | 439 | 10.3 | 1.3× · 1.4× · 85% |
| read-ring `00160-1` | 3,579.4 | 12.572 | 0.045 | 273 | 387 | 10.7 | 1.3× · 1.2× · 106% |
| credit-ring `00176-1` | 2,726.8 | 11.002 | 0.030 | 364 | 394 | 11.0 | 1.4× · 1.2× · 80% |
| tcp `00192-1` | 3,390.5 | 15.927 | 0.054 | 292 | 316 | 9.4 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00148-1` | 12,749.5 | 11.844 | 0.151 | 310 | 335 | 10.6 | n/r · n/r · n/r |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring n/r | — | — | — | — | — | — | — |
| tcp n/r | — | — | — | — | — | — | — |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00145-1` | 5,780.7 | 11.936 | 0.069 | 340 | 378 | 11.0 | 1.4× · 0.7× · 121% |
| read-ring `00161-1` | 5,150.0 | 12.427 | 0.064 | 372 | 432 | 11.1 | 1.3× · 0.8× · 108% |
| credit-ring `00177-1` | 5,552.4 | 11.707 | 0.065 | 359 | 484 | 11.2 | 1.4× · 0.9× · 117% |
| tcp `00193-1` | 4,763.7 | 16.584 | 0.079 | 426 | 524 | 9.6 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00146-1` | 10,981.4 | 11.201 | 0.123 | 360 | 398 | 11.3 | 1.5× · 0.8× · 112% |
| read-ring `00162-1` | 11,875.2 | 11.452 | 0.136 | 335 | 379 | 11.5 | 1.5× · 0.8× · 122% |
| credit-ring `00178-1` | 11,389.0 | 10.800 | 0.123 | 332 | 436 | 11.6 | 1.6× · 0.9× · 117% |
| tcp `00194-1` | 9,762.3 | 17.004 | 0.166 | 404 | 485 | 9.6 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00147-1` | 23,298.7 | 10.129 | 0.236 | 332 | 408 | 12.1 | 1.9× · 0.7× · 114% |
| read-ring `00163-1` | 21,612.9 | 10.503 | 0.227 | 369 | 413 | 12.9 | 1.8× · 0.8× · 106% |
| credit-ring `00179-1` | 23,990.0 | 10.129 | 0.243 | 321 | 430 | 13.0 | 1.9× · 0.8× · 118% |
| tcp `00195-1` | 20,396.0 | 19.318 | 0.394 | 379 | 546 | 10.5 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00144-1: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00160-1: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00176-1: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00192-1: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00145-1: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00161-1: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00177-1: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00193-1: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00146-1: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00162-1: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00178-1: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00194-1: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00147-1: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00163-1: `just run-bench mode=echo transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00179-1: `just run-bench mode=echo transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=8192 ring_queue_depth=0 min_available_mb=256`
- 00195-1: `just run-bench mode=echo transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00148-1: `just run-bench mode=echo transport=send-recv payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>
