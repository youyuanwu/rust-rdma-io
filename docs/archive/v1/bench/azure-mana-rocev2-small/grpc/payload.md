# gRPC, 8 KiB

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

[Scenario](../../../../../bench/scenarios/grpc.md) · [Scoreboard](../scoreboard.md)

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md#hardware-exclusions).

## Comparison

| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-eff× | p99× | tput% |
|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | 21,333.9 | 33.796 | 0.721 | 1421 | 1.7× | 0.5× | 123% |
| read-ring | 44,024.1 | 22.192 | 0.977 | 1325 | 2.6× | 0.4× | 254% |
| credit-ring | 35,572.1 | 26.847 | 0.955 | 579 | 2.3× | 0.4× | 205% |
| tcp | 17,343.5 | 56.621 | 0.982 | 2999 | - | - | baseline |

Peak configs: send-recv 8x4 (2026-12-17, 00315-1); read-ring 8x4 (2026-12-17, 00327-1); credit-ring 8x2 (2026-12-17, 00335-3); tcp 8x4 (2026-12-17, 00351-1).

## send-recv sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh2 | 1,268.4 | 55.188 | 0.070 | 780 | 887 | 16.9 | 0.0831 | 2026-12-16 `00304-1` |
| 1x1 | rh2 | 1,009.6 | 54.477 | 0.055 | 985 | 1081 | 16.2 | 0.0662 | 2026-12-17 `00304-2` |
| 1x1 | rh2 | 1,267.7 | 55.218 | 0.070 | 779 | 1012 | 16.2 | 0.0831 | 2026-12-17 `00304-3` |
| 1x2 | rh2 | 2,154.7 | 52.443 | 0.113 | 859 | 1214 | 17.1 | 0.1412 | 2026-12-16 `00308-1` |
| 1x2 | rh2 | 2,354.4 | 51.818 | 0.122 | 798 | 1111 | 16.7 | 0.1543 | 2026-12-17 `00308-2` |
| 1x2 | rh2 | 2,353.2 | 52.269 | 0.123 | 797 | 1109 | 16.4 | 0.1542 | 2026-12-17 `00308-3` |
| 1x4 | rh2 | 3,091.1 | 49.497 | 0.153 | 892 | 1059 | 17.2 | 0.2026 | 2026-12-17 `00312-1` |
| 1x4 | rh2 | 2,431.2 | 48.124 | 0.117 | 846 | 1050 | 16.8 | 0.1593 | 2026-12-17 `00312-2` |
| 1x4 | rh2 | 4,216.7 | 46.956 | 0.198 | 767 | 893 | 17.1 | 0.2763 | 2026-12-17 `00312-3` |
| 2x1 | rh2 | 2,128.4 | 53.092 | 0.113 | 899 | 1085 | 18.0 | 0.1395 | 2026-12-16 `00305-1` |
| 2x1 | rh2 | 1,871.4 | 53.436 | 0.100 | 1006 | 1220 | 17.3 | 0.1226 | 2026-12-17 `00305-2` |
| 2x1 | rh2 | 2,011.9 | 52.687 | 0.106 | 905 | 1267 | 17.2 | 0.1319 | 2026-12-17 `00305-3` |
| 2x2 | rh2 | 5,322.1 | 50.356 | 0.268 | 747 | 1071 | 18.0 | 0.3488 | 2026-12-16 `00309-1` |
| 2x2 | rh2 | 5,165.2 | 49.756 | 0.257 | 762 | 1063 | 17.7 | 0.3385 | 2026-12-17 `00309-2` |
| 2x2 | rh2 | 5,148.6 | 50.111 | 0.258 | 765 | 1065 | 17.8 | 0.3374 | 2026-12-17 `00309-3` |
| 2x4 | rh2 | 8,547.9 | 44.689 | 0.382 | 673 | 899 | 19.1 | 0.5602 | 2026-12-17 `00313-1` |
| 2x4 | rh2 | 4,922.9 | 45.908 | 0.226 | 778 | 1134 | 18.6 | 0.3226 | 2026-12-17 `00313-2` |
| 2x4 | rh2 | 7,132.0 | 45.149 | 0.322 | 748 | 1119 | 18.5 | 0.4674 | 2026-12-17 `00313-3` |
| 4x1 | rh2 | 4,009.2 | 51.132 | 0.205 | 990 | 1167 | 20.0 | 0.2627 | 2026-12-16 `00306-1` |
| 4x1 | rh2 | 4,366.2 | 51.074 | 0.223 | 895 | 1121 | 19.0 | 0.2861 | 2026-12-17 `00306-2` |
| 4x1 | rh2 | 3,903.9 | 51.231 | 0.200 | 1096 | 1233 | 19.2 | 0.2558 | 2026-12-17 `00306-3` |
| 4x2 | rh2 | 10,396.9 | 46.745 | 0.486 | 761 | 1117 | 20.6 | 0.6814 | 2026-12-16 `00310-1` |
| 4x2 | rh2 | 9,556.8 | 46.982 | 0.449 | 807 | 1174 | 20.1 | 0.6263 | 2026-12-17 `00310-2` |
| 4x2 | rh2 | 9,240.2 | 46.319 | 0.428 | 775 | 2010 | 20.0 | 0.6056 | 2026-12-17 `00310-3` |
| 4x4 | rh2 | 15,302.5 | 41.235 | 0.631 | 803 | 1036 | 21.9 | 1.0029 | 2026-12-17 `00314-1` |
| 4x4 | rh2 | 13,029.9 | 41.597 | 0.542 | 816 | 1076 | 21.8 | 0.8539 | 2026-12-17 `00314-2` |
| 4x4 | rh2 | 11,967.9 | 41.695 | 0.499 | 867 | 1068 | 21.7 | 0.7843 | 2026-12-17 `00314-3` |
| 8x1 | rh2 | 7,954.4 | 48.778 | 0.388 | 992 | 1180 | 23.4 | 0.5213 | 2026-12-16 `00307-1` |
| 8x1 | rh2 | 8,372.5 | 48.612 | 0.407 | 961 | 1088 | 23.1 | 0.5487 | 2026-12-17 `00307-2` |
| 8x1 | rh2 | 7,965.9 | 48.582 | 0.387 | 1004 | 1318 | 22.9 | 0.5221 | 2026-12-17 `00307-3` |
| 8x2 | rh2 | 20,102.8 | 41.039 | 0.825 | 777 | 1105 | 25.3 | 1.3175 | 2026-12-16 `00311-1` |
| 8x2 | rh2 | 20,322.7 | 40.546 | 0.824 | 767 | 1159 | 24.8 | 1.3319 | 2026-12-17 `00311-2` |
| 8x2 | rh2 | 19,665.4 | 41.240 | 0.811 | 795 | 1200 | 25.0 | 1.2888 | 2026-12-17 `00311-3` |
| 8x4 | rh2 | **21,333.9** | 33.796 | 0.721 | 882 | 1421 | 29.0 | 1.3981 | 2026-12-17 `00315-1` |
| 8x4 | rh2 | 20,443.1 | 35.073 | 0.717 | 915 | 1465 | 28.6 | 1.3398 | 2026-12-17 `00315-2` |
| 8x4 | rh2 | 17,452.4 | 35.296 | 0.616 | 873 | 1425 | 28.3 | 1.1438 | 2026-12-17 `00315-3` |

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh2 | 2,444.8 | 29.859 | 0.073 | 404 | 452 | 16.4 | 0.1602 | 2026-12-16 `00316-1` |
| 1x1 | rh2 | 2,826.6 | 29.364 | 0.083 | 352 | 385 | 15.7 | 0.1852 | 2026-12-17 `00316-2` |
| 1x1 | rh2 | 2,922.0 | 29.774 | 0.087 | 333 | 515 | 15.7 | 0.1915 | 2026-12-17 `00316-3` |
| 1x2 | rh2 | 5,407.2 | 30.885 | 0.167 | 358 | 647 | 16.2 | 0.3544 | 2026-12-16 `00320-1` |
| 1x2 | rh2 | 4,788.9 | 30.905 | 0.148 | 405 | 728 | 16.0 | 0.3138 | 2026-12-17 `00320-2` |
| 1x2 | rh2 | 4,590.4 | 30.716 | 0.141 | 427 | 754 | 15.8 | 0.3008 | 2026-12-17 `00320-3` |
| 1x4 | rh2 | 7,019.0 | 37.470 | 0.263 | 453 | 746 | 16.6 | 0.4600 | 2026-12-17 `00324-1` |
| 1x4 | rh2 | 7,626.0 | 36.848 | 0.281 | 375 | 617 | 16.3 | 0.4998 | 2026-12-17 `00324-2` |
| 1x4 | rh2 | 8,492.2 | 36.857 | 0.313 | 337 | 540 | 16.2 | 0.5565 | 2026-12-17 `00324-3` |
| 2x1 | rh2 | 5,182.9 | 28.748 | 0.149 | 372 | 454 | 16.7 | 0.3397 | 2026-12-16 `00317-1` |
| 2x1 | rh2 | 5,307.0 | 28.453 | 0.151 | 356 | 456 | 16.3 | 0.3478 | 2026-12-17 `00317-2` |
| 2x1 | rh2 | 4,849.4 | 28.457 | 0.138 | 406 | 505 | 16.3 | 0.3178 | 2026-12-17 `00317-3` |
| 2x2 | rh2 | 10,978.6 | 29.694 | 0.326 | 354 | 622 | 17.3 | 0.7195 | 2026-12-16 `00321-1` |
| 2x2 | rh2 | 9,262.6 | 30.121 | 0.279 | 420 | 744 | 16.5 | 0.6070 | 2026-12-17 `00321-2` |
| 2x2 | rh2 | 10,111.7 | 30.361 | 0.307 | 386 | 674 | 16.7 | 0.6627 | 2026-12-17 `00321-3` |
| 2x4 | rh2 | 13,914.2 | 35.360 | 0.492 | 494 | 821 | 17.8 | 0.9119 | 2026-12-17 `00325-1` |
| 2x4 | rh2 | 14,069.7 | 34.400 | 0.484 | 420 | 719 | 17.3 | 0.9221 | 2026-12-17 `00325-2` |
| 2x4 | rh2 | 14,252.0 | 34.451 | 0.491 | 444 | 741 | 17.4 | 0.9340 | 2026-12-17 `00325-3` |
| 4x1 | rh2 | 10,478.7 | 28.057 | 0.294 | 373 | 469 | 17.3 | 0.6867 | 2026-12-16 `00318-1` |
| 4x1 | rh2 | 11,120.8 | 27.696 | 0.308 | 352 | 539 | 17.1 | 0.7288 | 2026-12-17 `00318-2` |
| 4x1 | rh2 | 9,975.3 | 28.270 | 0.282 | 405 | 483 | 17.2 | 0.6537 | 2026-12-17 `00318-3` |
| 4x2 | rh2 | 20,165.6 | 28.216 | 0.569 | 397 | 700 | 18.1 | 1.3216 | 2026-12-16 `00322-1` |
| 4x2 | rh2 | 18,884.4 | 28.330 | 0.535 | 425 | 748 | 17.7 | 1.2376 | 2026-12-17 `00322-2` |
| 4x2 | rh2 | 18,960.7 | 28.533 | 0.541 | 417 | 744 | 17.8 | 1.2426 | 2026-12-17 `00322-3` |
| 4x4 | rh2 | 21,876.2 | 29.027 | 0.635 | 469 | 857 | 19.4 | 1.4337 | 2026-12-17 `00326-1` |
| 4x4 | rh2 | 27,015.3 | 29.613 | 0.800 | 490 | 863 | 19.2 | 1.7705 | 2026-12-17 `00326-2` |
| 4x4 | rh2 | 31,264.7 | 27.763 | 0.868 | 463 | 806 | 19.1 | 2.0490 | 2026-12-17 `00326-3` |
| 8x1 | rh2 | 19,354.7 | 26.867 | 0.520 | 407 | 525 | 19.2 | 1.2684 | 2026-12-16 `00319-1` |
| 8x1 | rh2 | 21,124.5 | 26.510 | 0.560 | 370 | 579 | 18.7 | 1.3844 | 2026-12-17 `00319-2` |
| 8x1 | rh2 | 21,102.2 | 26.443 | 0.558 | 369 | 499 | 18.7 | 1.3830 | 2026-12-17 `00319-3` |
| 8x2 | rh2 | 35,387.8 | 25.235 | 0.893 | 440 | 802 | 20.7 | 2.3192 | 2026-12-16 `00323-1` |
| 8x2 | rh2 | 34,134.9 | 25.604 | 0.874 | 454 | 865 | 20.3 | 2.2371 | 2026-12-17 `00323-2` |
| 8x2 | rh2 | 35,589.6 | 25.204 | 0.897 | 436 | 819 | 20.1 | 2.3324 | 2026-12-17 `00323-3` |
| 8x4 | rh2 | **44,024.1** | 22.192 | 0.977 | 629 | 1325 | 23.7 | 2.8852 | 2026-12-17 `00327-1` |
| 8x4 | rh2 | 43,870.6 | 22.407 | 0.983 | 645 | 1374 | 22.9 | 2.8751 | 2026-12-17 `00327-2` |
| 8x4 | rh2 | 39,390.8 | 22.543 | 0.888 | 617 | 1452 | 23.1 | 2.5815 | 2026-12-17 `00327-3` |

## credit-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | rh2 | 2,667.5 | 42.737 | 0.114 | 371 | 406 | 16.4 | 0.1748 | 2026-12-16 `00328-1` |
| 1x1 | rh2 | 2,852.4 | 41.369 | 0.118 | 348 | 384 | 15.7 | 0.1869 | 2026-12-17 `00328-2` |
| 1x1 | rh2 | 2,978.6 | 41.630 | 0.124 | 331 | 372 | 15.7 | 0.1952 | 2026-12-17 `00328-3` |
| 1x2 | rh2 | 6,600.2 | 39.393 | 0.260 | 299 | 354 | 16.5 | 0.4326 | 2026-12-16 `00332-1` |
| 1x2 | rh2 | 5,115.3 | 39.685 | 0.203 | 388 | 443 | 15.8 | 0.3352 | 2026-12-17 `00332-2` |
| 1x2 | rh2 | 5,086.2 | 40.502 | 0.206 | 392 | 437 | 15.9 | 0.3333 | 2026-12-17 `00332-3` |
| 1x4 | rh2 | 3,376.2 | 39.986 | 0.135 | 592 | 729 | 16.8 | 0.2213 | 2026-12-17 `00336-1` |
| 1x4 | rh2 | 973.1 | 40.078 | 0.039 | 575 | 782 | 16.3 | 0.0638 | 2026-12-17 `00336-2` |
| 1x4 | rh2 | 2,418.7 | 38.864 | 0.094 | 600 | 735 | 16.4 | 0.1585 | 2026-12-17 `00336-3` |
| 2x1 | rh2 | 5,170.0 | 40.619 | 0.210 | 370 | 456 | 16.8 | 0.3388 | 2026-12-16 `00329-1` |
| 2x1 | rh2 | 5,776.5 | 39.643 | 0.229 | 314 | 437 | 16.1 | 0.3786 | 2026-12-17 `00329-2` |
| 2x1 | rh2 | 5,338.3 | 40.275 | 0.215 | 370 | 476 | 16.2 | 0.3499 | 2026-12-17 `00329-3` |
| 2x2 | rh2 | 11,175.4 | 37.225 | 0.416 | 355 | 410 | 16.9 | 0.7324 | 2026-12-16 `00333-1` |
| 2x2 | rh2 | 9,882.7 | 37.338 | 0.369 | 404 | 478 | 16.5 | 0.6477 | 2026-12-17 `00333-2` |
| 2x2 | rh2 | 9,503.6 | 36.407 | 0.346 | 398 | 1163 | 16.5 | 0.6228 | 2026-12-17 `00333-3` |
| 2x4 | rh2 | 2,656.9 | 36.885 | 0.098 | 600 | 798 | 17.3 | 0.1741 | 2026-12-17 `00337-1` |
| 4x1 | rh2 | 10,082.4 | 38.384 | 0.387 | 391 | 465 | 17.6 | 0.6608 | 2026-12-16 `00330-1` |
| 4x1 | rh2 | 10,537.4 | 37.201 | 0.392 | 389 | 473 | 17.0 | 0.6906 | 2026-12-17 `00330-2` |
| 4x1 | rh2 | 10,873.2 | 37.340 | 0.406 | 378 | 449 | 17.1 | 0.7126 | 2026-12-17 `00330-3` |
| 4x2 | rh2 | 19,580.1 | 33.554 | 0.657 | 405 | 528 | 18.2 | 1.2832 | 2026-12-16 `00334-1` |
| 4x2 | rh2 | 20,022.1 | 33.663 | 0.674 | 402 | 496 | 17.7 | 1.3122 | 2026-12-17 `00334-2` |
| 4x2 | rh2 | 20,043.6 | 32.878 | 0.659 | 365 | 826 | 17.9 | 1.3136 | 2026-12-17 `00334-3` |
| 8x1 | rh2 | 18,601.5 | 33.008 | 0.614 | 414 | 1041 | 19.5 | 1.2191 | 2026-12-16 `00331-1` |
| 8x1 | rh2 | 20,306.5 | 33.093 | 0.672 | 397 | 572 | 18.7 | 1.3308 | 2026-12-17 `00331-2` |
| 8x1 | rh2 | 19,872.7 | 33.362 | 0.663 | 399 | 500 | 18.8 | 1.3024 | 2026-12-17 `00331-3` |
| 8x2 | rh2 | 33,569.0 | 26.810 | 0.900 | 437 | 1312 | 20.5 | 2.2000 | 2026-12-16 `00335-1` |
| 8x2 | rh2 | 35,368.1 | 26.210 | 0.927 | 429 | 1186 | 20.1 | 2.3179 | 2026-12-17 `00335-2` |
| 8x2 | rh2 | **35,572.1** | 26.847 | 0.955 | 436 | 579 | 20.1 | 2.3313 | 2026-12-17 `00335-3` |

## tcp sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | tcp | 2,430.3 | 53.080 | 0.129 | 401 | 658 | 15.4 | 0.1593 | 2026-12-16 `00340-1` |
| 1x1 | tcp | 2,096.3 | 53.904 | 0.113 | 470 | 579 | 14.5 | 0.1374 | 2026-12-17 `00340-2` |
| 1x1 | tcp | 2,556.5 | 53.589 | 0.137 | 383 | 557 | 14.3 | 0.1675 | 2026-12-17 `00340-3` |
| 1x2 | tcp | 3,842.8 | 53.086 | 0.204 | 518 | 558 | 15.3 | 0.2518 | 2026-12-16 `00344-1` |
| 1x2 | tcp | 3,987.3 | 53.169 | 0.212 | 499 | 557 | 14.8 | 0.2613 | 2026-12-17 `00344-2` |
| 1x2 | tcp | 4,429.2 | 53.734 | 0.238 | 449 | 494 | 14.6 | 0.2903 | 2026-12-17 `00344-3` |
| 1x4 | tcp | 8,164.0 | 56.345 | 0.460 | 527 | 607 | 15.4 | 0.5350 | 2026-12-17 `00348-1` |
| 1x4 | tcp | 6,914.9 | 55.966 | 0.387 | 554 | 810 | 15.0 | 0.4532 | 2026-12-17 `00348-2` |
| 1x4 | tcp | 6,819.9 | 54.546 | 0.372 | 549 | 759 | 15.0 | 0.4469 | 2026-12-17 `00348-3` |
| 2x1 | tcp | 4,171.5 | 58.492 | 0.244 | 475 | 562 | 15.6 | 0.2734 | 2026-12-16 `00341-1` |
| 2x1 | tcp | 4,415.8 | 55.483 | 0.245 | 461 | 574 | 14.7 | 0.2894 | 2026-12-17 `00341-2` |
| 2x1 | tcp | 4,789.7 | 56.162 | 0.269 | 413 | 510 | 14.7 | 0.3139 | 2026-12-17 `00341-3` |
| 2x2 | tcp | 7,624.5 | 59.938 | 0.457 | 515 | 682 | 15.5 | 0.4997 | 2026-12-16 `00345-1` |
| 2x2 | tcp | 7,723.2 | 59.949 | 0.463 | 514 | 654 | 14.9 | 0.5061 | 2026-12-17 `00345-2` |
| 2x2 | tcp | 7,865.5 | 57.848 | 0.455 | 471 | 1166 | 15.1 | 0.5155 | 2026-12-17 `00345-3` |
| 2x4 | tcp | 13,764.0 | 62.119 | 0.855 | 560 | 899 | 15.7 | 0.9020 | 2026-12-17 `00349-1` |
| 2x4 | tcp | 12,855.6 | 61.374 | 0.789 | 574 | 1749 | 15.7 | 0.8425 | 2026-12-17 `00349-2` |
| 2x4 | tcp | 13,608.6 | 62.901 | 0.856 | 555 | 1313 | 15.8 | 0.8919 | 2026-12-17 `00349-3` |
| 4x1 | tcp | 7,866.8 | 59.745 | 0.470 | 501 | 817 | 16.0 | 0.5156 | 2026-12-16 `00342-1` |
| 4x1 | tcp | 8,071.7 | 59.715 | 0.482 | 482 | 689 | 15.2 | 0.5290 | 2026-12-17 `00342-2` |
| 4x1 | tcp | 9,064.8 | 60.233 | 0.546 | 433 | 596 | 15.3 | 0.5941 | 2026-12-17 `00342-3` |
| 4x2 | tcp | 14,208.6 | 64.046 | 0.910 | 555 | 820 | 16.5 | 0.9312 | 2026-12-16 `00346-1` |
| 4x2 | tcp | 14,118.7 | 65.303 | 0.922 | 557 | 769 | 15.9 | 0.9253 | 2026-12-17 `00346-2` |
| 4x2 | tcp | 13,676.4 | 63.028 | 0.862 | 567 | 880 | 16.0 | 0.8963 | 2026-12-17 `00346-3` |
| 4x4 | tcp | 15,924.5 | 59.908 | 0.954 | 963 | 2231 | 17.2 | 1.0436 | 2026-12-17 `00350-1` |
| 4x4 | tcp | 16,201.5 | 60.241 | 0.976 | 969 | 1599 | 17.3 | 1.0618 | 2026-12-17 `00350-2` |
| 4x4 | tcp | 16,585.7 | 59.027 | 0.979 | 950 | 1504 | 17.2 | 1.0870 | 2026-12-17 `00350-3` |
| 8x1 | tcp | 14,070.5 | 67.020 | 0.943 | 557 | 998 | 16.8 | 0.9221 | 2026-12-16 `00343-1` |
| 8x1 | tcp | 13,946.2 | 67.115 | 0.936 | 562 | 816 | 16.3 | 0.9140 | 2026-12-17 `00343-2` |
| 8x1 | tcp | 13,875.4 | 67.890 | 0.942 | 564 | 970 | 16.2 | 0.9093 | 2026-12-17 `00343-3` |
| 8x2 | tcp | 15,497.4 | 62.720 | 0.972 | 1019 | 1759 | 18.2 | 1.0156 | 2026-12-16 `00347-1` |
| 8x2 | tcp | 15,627.3 | 63.031 | 0.985 | 1019 | 1575 | 17.6 | 1.0242 | 2026-12-17 `00347-2` |
| 8x2 | tcp | 15,070.0 | 65.295 | 0.984 | 1061 | 1603 | 17.8 | 0.9876 | 2026-12-17 `00347-3` |
| 8x4 | tcp | **17,343.5** | 56.621 | 0.982 | 1807 | 2999 | 20.4 | 1.1366 | 2026-12-17 `00351-1` |
| 8x4 | tcp | 16,881.0 | 57.757 | 0.975 | 1847 | 3271 | 20.2 | 1.1063 | 2026-12-17 `00351-2` |
| 8x4 | tcp | 16,814.6 | 58.461 | 0.983 | 1875 | 3041 | 20.1 | 1.1020 | 2026-12-17 `00351-3` |

## Results

### 2026-12-17 — full profile

- **Date:** 2026-12-17 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256` (first sample; full list below)
- 104 clean samples; 12,545,589 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00304-3` | 1,267.7 | 55.218 | 0.070 | 779 | 1012 | 16.2 | 1.0× · 1.8× · 50% |
| read-ring `00316-3` | 2,922.0 | 29.774 | 0.087 | 333 | 515 | 15.7 | 1.8× · 0.9× · 114% |
| credit-ring `00328-3` | 2,978.6 | 41.630 | 0.124 | 331 | 372 | 15.7 | 1.3× · 0.7× · 117% |
| tcp `00340-3` | 2,556.5 | 53.589 | 0.137 | 383 | 557 | 14.3 | baseline |

#### 1 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00308-2` | 2,354.4 | 51.818 | 0.122 | 798 | 1111 | 16.7 | 1.0× · 2.2× · 53% |
| read-ring `00320-2` | 4,788.9 | 30.905 | 0.148 | 405 | 728 | 16.0 | 1.7× · 1.5× · 108% |
| credit-ring `00332-2` | 5,115.3 | 39.685 | 0.203 | 388 | 443 | 15.8 | 1.4× · 0.9× · 115% |
| tcp `00344-3` | 4,429.2 | 53.734 | 0.238 | 449 | 494 | 14.6 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00312-3` | 4,216.7 | 46.956 | 0.198 | 767 | 893 | 17.1 | 1.2× · 1.5× · 52% |
| read-ring `00324-3` | 8,492.2 | 36.857 | 0.313 | 337 | 540 | 16.2 | 1.5× · 0.9× · 104% |
| credit-ring `00336-1` | 3,376.2 | 39.986 | 0.135 | 592 | 729 | 16.8 | 1.4× · 1.2× · 41% |
| tcp `00348-1` | 8,164.0 | 56.345 | 0.460 | 527 | 607 | 15.4 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00305-3` | 2,011.9 | 52.687 | 0.106 | 905 | 1267 | 17.2 | 1.1× · 2.5× · 42% |
| read-ring `00317-2` | 5,307.0 | 28.453 | 0.151 | 356 | 456 | 16.3 | 2.0× · 0.9× · 111% |
| credit-ring `00329-2` | 5,776.5 | 39.643 | 0.229 | 314 | 437 | 16.1 | 1.4× · 0.9× · 121% |
| tcp `00341-3` | 4,789.7 | 56.162 | 0.269 | 413 | 510 | 14.7 | baseline |

#### 2 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00309-2` | 5,165.2 | 49.756 | 0.257 | 762 | 1063 | 17.7 | 1.2× · 0.9× · 66% |
| read-ring `00321-3` | 10,111.7 | 30.361 | 0.307 | 386 | 674 | 16.7 | 1.9× · 0.6× · 129% |
| credit-ring `00333-2` | 9,882.7 | 37.338 | 0.369 | 404 | 478 | 16.5 | 1.5× · 0.4× · 126% |
| tcp `00345-3` | 7,865.5 | 57.848 | 0.455 | 471 | 1166 | 15.1 | baseline |

#### 2 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00313-1` | 8,547.9 | 44.689 | 0.382 | 673 | 899 | 19.1 | 1.4× · 1.0× · 62% |
| read-ring `00325-3` | 14,252.0 | 34.451 | 0.491 | 444 | 741 | 17.4 | 1.8× · 0.8× · 104% |
| credit-ring `00337-1` | 2,656.9 | 36.885 | 0.098 | 600 | 798 | 17.3 | 1.7× · 0.9× · 19% |
| tcp `00349-1` | 13,764.0 | 62.119 | 0.855 | 560 | 899 | 15.7 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00306-2` | 4,366.2 | 51.074 | 0.223 | 895 | 1121 | 19.0 | 1.2× · 1.9× · 48% |
| read-ring `00318-2` | 11,120.8 | 27.696 | 0.308 | 352 | 539 | 17.1 | 2.2× · 0.9× · 123% |
| credit-ring `00330-3` | 10,873.2 | 37.340 | 0.406 | 378 | 449 | 17.1 | 1.6× · 0.8× · 120% |
| tcp `00342-3` | 9,064.8 | 60.233 | 0.546 | 433 | 596 | 15.3 | baseline |

#### 4 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00310-2` | 9,556.8 | 46.982 | 0.449 | 807 | 1174 | 20.1 | 1.4× · 1.5× · 68% |
| read-ring `00322-3` | 18,960.7 | 28.533 | 0.541 | 417 | 744 | 17.8 | 2.3× · 1.0× · 134% |
| credit-ring `00334-3` | 20,043.6 | 32.878 | 0.659 | 365 | 826 | 17.9 | 2.0× · 1.1× · 142% |
| tcp `00346-2` | 14,118.7 | 65.303 | 0.922 | 557 | 769 | 15.9 | baseline |

#### 4 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00314-1` | 15,302.5 | 41.235 | 0.631 | 803 | 1036 | 21.9 | 1.4× · 0.7× · 92% |
| read-ring `00326-3` | 31,264.7 | 27.763 | 0.868 | 463 | 806 | 19.1 | 2.1× · 0.5× · 189% |
| credit-ring n/r | — | — | — | — | — | — | — |
| tcp `00350-3` | 16,585.7 | 59.027 | 0.979 | 950 | 1504 | 17.2 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00307-2` | 8,372.5 | 48.612 | 0.407 | 961 | 1088 | 23.1 | 1.4× · 1.3× · 60% |
| read-ring `00319-2` | 21,124.5 | 26.510 | 0.560 | 370 | 579 | 18.7 | 2.5× · 0.7× · 151% |
| credit-ring `00331-2` | 20,306.5 | 33.093 | 0.672 | 397 | 572 | 18.7 | 2.0× · 0.7× · 146% |
| tcp `00343-2` | 13,946.2 | 67.115 | 0.936 | 562 | 816 | 16.3 | baseline |

#### 8 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00311-2` | 20,322.7 | 40.546 | 0.824 | 767 | 1159 | 24.8 | 1.6× · 0.7× · 130% |
| read-ring `00323-3` | 35,589.6 | 25.204 | 0.897 | 436 | 819 | 20.1 | 2.5× · 0.5× · 228% |
| credit-ring `00335-3` | 35,572.1 | 26.847 | 0.955 | 436 | 579 | 20.1 | 2.3× · 0.4× · 228% |
| tcp `00347-2` | 15,627.3 | 63.031 | 0.985 | 1019 | 1575 | 17.6 | baseline |

#### 8 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00315-1` | 21,333.9 | 33.796 | 0.721 | 882 | 1421 | 29.0 | 1.7× · 0.5× · 123% |
| read-ring `00327-1` | 44,024.1 | 22.192 | 0.977 | 629 | 1325 | 23.7 | 2.6× · 0.4× · 254% |
| credit-ring n/r | — | — | — | — | — | — | — |
| tcp `00351-1` | 17,343.5 | 56.621 | 0.982 | 1807 | 2999 | 20.4 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00312-1, 00312-2, 00312-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00324-1, 00324-2, 00324-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00336-1, 00336-2, 00336-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00348-1, 00348-2, 00348-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00313-1, 00313-2, 00313-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00325-1, 00325-2, 00325-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00337-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00349-1, 00349-2, 00349-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00314-1, 00314-2, 00314-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00326-1, 00326-2, 00326-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00350-1, 00350-2, 00350-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00315-1, 00315-2, 00315-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00327-1, 00327-2, 00327-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00351-1, 00351-2, 00351-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00304-2, 00304-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00316-2, 00316-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00328-2, 00328-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00340-2, 00340-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00305-2, 00305-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00317-2, 00317-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00329-2, 00329-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00341-2, 00341-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00306-2, 00306-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00318-2, 00318-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00330-2, 00330-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00342-2, 00342-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00307-2, 00307-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00319-2, 00319-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00331-2, 00331-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00343-2, 00343-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00308-2, 00308-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00320-2, 00320-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00332-2, 00332-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00344-2, 00344-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00309-2, 00309-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00321-2, 00321-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00333-2, 00333-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00345-2, 00345-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00310-2, 00310-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00322-2, 00322-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00334-2, 00334-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00346-2, 00346-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00311-2, 00311-3: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00323-2, 00323-3: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00335-2, 00335-3: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00347-2, 00347-3: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256` (first sample; full list below)
- 32 clean samples; 3,398,957 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00304-1` | 1,268.4 | 55.188 | 0.070 | 780 | 887 | 16.9 | 1.0× · 1.3× · 52% |
| read-ring `00316-1` | 2,444.8 | 29.859 | 0.073 | 404 | 452 | 16.4 | 1.8× · 0.7× · 101% |
| credit-ring `00328-1` | 2,667.5 | 42.737 | 0.114 | 371 | 406 | 16.4 | 1.2× · 0.6× · 110% |
| tcp `00340-1` | 2,430.3 | 53.080 | 0.129 | 401 | 658 | 15.4 | baseline |

#### 1 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00308-1` | 2,154.7 | 52.443 | 0.113 | 859 | 1214 | 17.1 | 1.0× · 2.2× · 56% |
| read-ring `00320-1` | 5,407.2 | 30.885 | 0.167 | 358 | 647 | 16.2 | 1.7× · 1.2× · 141% |
| credit-ring `00332-1` | 6,600.2 | 39.393 | 0.260 | 299 | 354 | 16.5 | 1.3× · 0.6× · 172% |
| tcp `00344-1` | 3,842.8 | 53.086 | 0.204 | 518 | 558 | 15.3 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00305-1` | 2,128.4 | 53.092 | 0.113 | 899 | 1085 | 18.0 | 1.1× · 1.9× · 51% |
| read-ring `00317-1` | 5,182.9 | 28.748 | 0.149 | 372 | 454 | 16.7 | 2.0× · 0.8× · 124% |
| credit-ring `00329-1` | 5,170.0 | 40.619 | 0.210 | 370 | 456 | 16.8 | 1.4× · 0.8× · 124% |
| tcp `00341-1` | 4,171.5 | 58.492 | 0.244 | 475 | 562 | 15.6 | baseline |

#### 2 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00309-1` | 5,322.1 | 50.356 | 0.268 | 747 | 1071 | 18.0 | 1.2× · 1.6× · 70% |
| read-ring `00321-1` | 10,978.6 | 29.694 | 0.326 | 354 | 622 | 17.3 | 2.0× · 0.9× · 144% |
| credit-ring `00333-1` | 11,175.4 | 37.225 | 0.416 | 355 | 410 | 16.9 | 1.6× · 0.6× · 147% |
| tcp `00345-1` | 7,624.5 | 59.938 | 0.457 | 515 | 682 | 15.5 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00306-1` | 4,009.2 | 51.132 | 0.205 | 990 | 1167 | 20.0 | 1.2× · 1.4× · 51% |
| read-ring `00318-1` | 10,478.7 | 28.057 | 0.294 | 373 | 469 | 17.3 | 2.1× · 0.6× · 133% |
| credit-ring `00330-1` | 10,082.4 | 38.384 | 0.387 | 391 | 465 | 17.6 | 1.6× · 0.6× · 128% |
| tcp `00342-1` | 7,866.8 | 59.745 | 0.470 | 501 | 817 | 16.0 | baseline |

#### 4 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00310-1` | 10,396.9 | 46.745 | 0.486 | 761 | 1117 | 20.6 | 1.4× · 1.4× · 73% |
| read-ring `00322-1` | 20,165.6 | 28.216 | 0.569 | 397 | 700 | 18.1 | 2.3× · 0.9× · 142% |
| credit-ring `00334-1` | 19,580.1 | 33.554 | 0.657 | 405 | 528 | 18.2 | 1.9× · 0.6× · 138% |
| tcp `00346-1` | 14,208.6 | 64.046 | 0.910 | 555 | 820 | 16.5 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00307-1` | 7,954.4 | 48.778 | 0.388 | 992 | 1180 | 23.4 | 1.4× · 1.2× · 57% |
| read-ring `00319-1` | 19,354.7 | 26.867 | 0.520 | 407 | 525 | 19.2 | 2.5× · 0.5× · 138% |
| credit-ring `00331-1` | 18,601.5 | 33.008 | 0.614 | 414 | 1041 | 19.5 | 2.0× · 1.0× · 132% |
| tcp `00343-1` | 14,070.5 | 67.020 | 0.943 | 557 | 998 | 16.8 | baseline |

#### 8 connection(s), depth 2

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv `00311-1` | 20,102.8 | 41.039 | 0.825 | 777 | 1105 | 25.3 | 1.5× · 0.6× · 130% |
| read-ring `00323-1` | 35,387.8 | 25.235 | 0.893 | 440 | 802 | 20.7 | 2.5× · 0.5× · 228% |
| credit-ring `00335-1` | 33,569.0 | 26.810 | 0.900 | 437 | 1312 | 20.5 | 2.3× · 0.7× · 217% |
| tcp `00347-1` | 15,497.4 | 62.720 | 0.972 | 1019 | 1759 | 18.2 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00304-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00316-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00328-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00340-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00305-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00317-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00329-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00341-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00306-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00318-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00330-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00342-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00307-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00319-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00331-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00343-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00308-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00320-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00332-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00344-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=1 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00309-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00321-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00333-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00345-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=2 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00310-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00322-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00334-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00346-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=4 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00311-1: `just run-bench mode=rh2 transport=send-recv payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 min_available_mb=256`
- 00323-1: `just run-bench mode=rh2 transport=read-ring payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00335-1: `just run-bench mode=rh2 transport=credit-ring payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 ring_max_msg=9216 ring_queue_depth=0 min_available_mb=256`
- 00347-1: `just run-bench mode=tcp transport=tcp payload=8192 threads=1 connections=8 in_flight=2 duration=10 warmup=3 min_available_mb=256`

</details>
