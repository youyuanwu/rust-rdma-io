# Echo pinned park

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

Folded into [Echo, 64 B](message-rate-64b.md). Read-ring only, with the one-worker TCP baseline.

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md)#hardware-exclusions).

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo-park | 2,937.3 | 11.235 | 0.033 | 338 | 350 | 11.1 | 0.0015 | 2026-12-16 `00072-1` |
| 1x1 | echo-park | 2,926.3 | 11.277 | 0.033 | 338 | 396 | 10.3 | 0.0015 | 2026-12-17 `00072-2` |
| 1x1 | echo-park | 3,081.4 | 11.034 | 0.034 | 321 | 349 | 10.3 | 0.0016 | 2026-12-17 `00072-3` |
| 1x4 | echo-park | 10,512.0 | 4.091 | 0.043 | 377 | 393 | 10.9 | 0.0054 | 2026-12-16 `00076-1` |
| 1x4 | echo-park | 13,426.5 | 4.171 | 0.056 | 290 | 450 | 10.5 | 0.0069 | 2026-12-17 `00076-2` |
| 1x4 | echo-park | 10,510.2 | 4.186 | 0.044 | 377 | 395 | 10.4 | 0.0054 | 2026-12-17 `00076-3` |
| 1x16 | echo-park | 44,635.1 | 1.591 | 0.071 | 342 | 700 | 10.4 | 0.0229 | 2026-12-17 `00080-1` |
| 1x16 | echo-park | 42,372.2 | 1.581 | 0.067 | 362 | 721 | 10.5 | 0.0217 | 2026-12-17 `00080-2` |
| 1x16 | echo-park | 45,643.5 | 1.556 | 0.071 | 342 | 511 | 10.2 | 0.0234 | 2026-12-17 `00080-3` |
| 1x64 | echo-park | 149,526.8 | 1.090 | 0.163 | 399 | 793 | 10.5 | 0.0766 | 2026-12-17 `00084-1` |
| 1x64 | echo-park | 201,890.7 | 1.090 | 0.220 | 293 | 583 | 10.3 | 0.1034 | 2026-12-17 `00084-2` |
| 1x64 | echo-park | 173,245.0 | 1.091 | 0.189 | 344 | 684 | 10.5 | 0.0887 | 2026-12-17 `00084-3` |
| 1x256 | echo-park | 645,779.6 | 0.948 | 0.612 | 303 | 662 | 10.6 | 0.3306 | 2026-12-17 `00088-1` |
| 1x256 | echo-park | 547,277.2 | 0.954 | 0.522 | 368 | 802 | 10.5 | 0.2802 | 2026-12-17 `00088-2` |
| 1x256 | echo-park | 647,899.6 | 0.945 | 0.612 | 302 | 673 | 10.4 | 0.3317 | 2026-12-17 `00088-3` |
| 1x512 | echo-park | 784,630.6 | 0.887 | 0.696 | 540 | 845 | 10.7 | 0.4017 | 2026-12-17 `00092-1` |
| 1x512 | echo-park | 724,926.1 | 0.888 | 0.644 | 572 | 916 | 10.9 | 0.3712 | 2026-12-17 `00092-2` |
| 1x512 | echo-park | 775,139.4 | 0.888 | 0.688 | 540 | 1139 | 10.9 | 0.3969 | 2026-12-17 `00092-3` |
| 2x1 | echo-park | 6,564.5 | 11.120 | 0.073 | 258 | 384 | 11.5 | 0.0034 | 2026-12-16 `00073-1` |
| 2x1 | echo-park | 6,099.7 | 11.312 | 0.069 | 293 | 384 | 10.6 | 0.0031 | 2026-12-17 `00073-2` |
| 2x1 | echo-park | 5,880.1 | 11.224 | 0.066 | 311 | 411 | 10.6 | 0.0030 | 2026-12-17 `00073-3` |
| 2x4 | echo-park | 23,521.4 | 3.996 | 0.094 | 311 | 383 | 11.0 | 0.0120 | 2026-12-17 `00077-1` |
| 2x4 | echo-park | 20,451.5 | 3.912 | 0.080 | 386 | 416 | 10.6 | 0.0105 | 2026-12-17 `00077-2` |
| 2x4 | echo-park | 25,682.2 | 3.777 | 0.097 | 306 | 333 | 10.6 | 0.0131 | 2026-12-17 `00077-3` |
| 2x16 | echo-park | 82,969.0 | 1.507 | 0.125 | 378 | 492 | 10.5 | 0.0425 | 2026-12-17 `00081-1` |
| 2x16 | echo-park | 94,326.1 | 1.590 | 0.150 | 297 | 570 | 10.8 | 0.0483 | 2026-12-17 `00081-2` |
| 2x16 | echo-park | 88,596.6 | 1.535 | 0.136 | 356 | 548 | 10.8 | 0.0454 | 2026-12-17 `00081-3` |
| 2x64 | echo-park | 356,904.0 | 1.068 | 0.381 | 342 | 683 | 10.7 | 0.1827 | 2026-12-17 `00085-1` |
| 2x64 | echo-park | 363,398.3 | 1.070 | 0.389 | 327 | 658 | 10.7 | 0.1861 | 2026-12-17 `00085-2` |
| 2x64 | echo-park | 347,935.2 | 1.084 | 0.377 | 343 | 682 | 10.9 | 0.1781 | 2026-12-17 `00085-3` |
| 2x256 | echo-park | 1,021,144.4 | 0.835 | 0.853 | 394 | 893 | 11.0 | 0.5228 | 2026-12-17 `00089-1` |
| 2x256 | echo-park | 981,464.6 | 0.865 | 0.849 | 400 | 854 | 11.1 | 0.5025 | 2026-12-17 `00089-2` |
| 2x256 | echo-park | 1,016,616.9 | 0.833 | 0.847 | 373 | 1309 | 11.2 | 0.5205 | 2026-12-17 `00089-3` |
| 2x512 | echo-park | 1,191,713.3 | 0.734 | 0.875 | 670 | 1173 | 11.9 | 0.6102 | 2026-12-17 `00093-1` |
| 2x512 | echo-park | 1,155,421.6 | 0.756 | 0.874 | 684 | 1256 | 11.8 | 0.5916 | 2026-12-17 `00093-2` |
| 2x512 | echo-park | 1,176,266.5 | 0.761 | 0.895 | 624 | 1332 | 11.8 | 0.6022 | 2026-12-17 `00093-3` |
| 4x1 | echo-park | 12,329.2 | 10.706 | 0.132 | 329 | 426 | 11.8 | 0.0063 | 2026-12-16 `00074-1` |
| 4x1 | echo-park | 11,910.4 | 10.831 | 0.129 | 344 | 367 | 11.2 | 0.0061 | 2026-12-17 `00074-2` |
| 4x1 | echo-park | 13,343.5 | 10.567 | 0.141 | 293 | 368 | 11.3 | 0.0068 | 2026-12-17 `00074-3` |
| 4x4 | echo-park | 47,823.2 | 3.722 | 0.178 | 325 | 384 | 11.3 | 0.0245 | 2026-12-17 `00078-1` |
| 4x4 | echo-park | 45,502.8 | 3.648 | 0.166 | 339 | 441 | 11.2 | 0.0233 | 2026-12-17 `00078-2` |
| 4x4 | echo-park | 52,736.8 | 3.736 | 0.197 | 292 | 351 | 11.2 | 0.0270 | 2026-12-17 `00078-3` |
| 4x16 | echo-park | 185,309.0 | 1.479 | 0.274 | 316 | 416 | 11.1 | 0.0949 | 2026-12-17 `00082-1` |
| 4x16 | echo-park | 182,779.9 | 1.488 | 0.272 | 342 | 444 | 11.1 | 0.0936 | 2026-12-17 `00082-2` |
| 4x16 | echo-park | 202,437.3 | 1.467 | 0.297 | 296 | 388 | 11.2 | 0.1036 | 2026-12-17 `00082-3` |
| 4x64 | echo-park | 629,848.3 | 1.027 | 0.647 | 381 | 758 | 11.5 | 0.3225 | 2026-12-17 `00086-1` |
| 4x64 | echo-park | 639,612.0 | 0.938 | 0.600 | 379 | 766 | 11.5 | 0.3275 | 2026-12-17 `00086-2` |
| 4x64 | echo-park | 648,158.7 | 0.972 | 0.630 | 378 | 760 | 11.4 | 0.3319 | 2026-12-17 `00086-3` |
| 4x256 | echo-park | 1,402,678.7 | 0.705 | 0.989 | 579 | 1381 | 12.6 | 0.7182 | 2026-12-17 `00090-1` |
| 4x256 | echo-park | 1,381,947.1 | 0.713 | 0.986 | 583 | 1309 | 12.5 | 0.7076 | 2026-12-17 `00090-2` |
| 4x256 | echo-park | 1,270,580.5 | 0.711 | 0.904 | 586 | 2681 | 12.7 | 0.6505 | 2026-12-17 `00090-3` |
| 4x512 | echo-park | 1,424,407.9 | 0.690 | 0.983 | 993 | 2365 | 13.7 | 0.7293 | 2026-12-17 `00094-1` |
| 4x512 | echo-park | 1,392,600.8 | 0.694 | 0.966 | 1027 | 2757 | 13.7 | 0.7130 | 2026-12-17 `00094-2` |
| 4x512 | echo-park | 1,411,257.2 | 0.692 | 0.977 | 1016 | 2569 | 14.1 | 0.7226 | 2026-12-17 `00094-3` |
| 8x1 | echo-park | 25,438.6 | 9.277 | 0.236 | 323 | 346 | 13.2 | 0.0130 | 2026-12-16 `00075-1` |
| 8x1 | echo-park | 23,466.7 | 9.119 | 0.214 | 342 | 383 | 12.4 | 0.0120 | 2026-12-17 `00075-2` |
| 8x1 | echo-park | 22,951.8 | 9.629 | 0.221 | 356 | 403 | 12.5 | 0.0118 | 2026-12-17 `00075-3` |
| 8x4 | echo-park | 89,591.0 | 3.326 | 0.298 | 327 | 820 | 12.4 | 0.0459 | 2026-12-17 `00079-1` |
| 8x4 | echo-park | 90,652.2 | 3.376 | 0.306 | 337 | 949 | 12.3 | 0.0464 | 2026-12-17 `00079-2` |
| 8x4 | echo-park | 92,196.5 | 3.482 | 0.321 | 343 | 387 | 12.6 | 0.0472 | 2026-12-17 `00079-3` |
| 8x16 | echo-park | 350,770.2 | 1.405 | 0.493 | 336 | 1107 | 12.4 | 0.1796 | 2026-12-17 `00083-1` |
| 8x16 | echo-park | 384,053.4 | 1.411 | 0.542 | 303 | 430 | 12.4 | 0.1966 | 2026-12-17 `00083-2` |
| 8x16 | echo-park | 362,801.9 | 1.397 | 0.507 | 341 | 651 | 12.3 | 0.1858 | 2026-12-17 `00083-3` |
| 8x64 | echo-park | 1,214,405.8 | 0.811 | 0.985 | 400 | 826 | 13.0 | 0.6218 | 2026-12-17 `00087-1` |
| 8x64 | echo-park | 1,219,762.3 | 0.812 | 0.990 | 399 | 805 | 12.9 | 0.6245 | 2026-12-17 `00087-2` |
| 8x64 | echo-park | 1,193,834.1 | 0.818 | 0.977 | 404 | 843 | 13.0 | 0.6112 | 2026-12-17 `00087-3` |
| 8x256 | echo-park | **1,439,614.7** | 0.688 | 0.991 | 1205 | 2919 | 14.9 | 0.7371 | 2026-12-17 `00091-1` |
| 8x256 | echo-park | 1,429,669.1 | 0.693 | 0.991 | 1200 | 3127 | 15.1 | 0.7320 | 2026-12-17 `00091-2` |
| 8x256 | echo-park | 1,345,583.7 | 0.697 | 0.938 | 1247 | 3995 | 15.1 | 0.6889 | 2026-12-17 `00091-3` |

## tcp sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo | 3,228.4 | 8.363 | 0.027 | 307 | 331 | 9.4 | 0.0017 | 2026-12-16 `00120-1` |
| 1x1 | echo | 3,043.4 | 8.872 | 0.027 | 325 | 348 | 8.7 | 0.0016 | 2026-12-17 `00120-2` |
| 1x1 | echo | 2,853.0 | 8.412 | 0.024 | 344 | 419 | 8.8 | 0.0015 | 2026-12-17 `00120-3` |
| 1x4 | echo | 12,429.1 | 6.195 | 0.077 | 312 | 330 | 9.4 | 0.0064 | 2026-12-16 `00124-1` |
| 1x4 | echo | 11,080.4 | 6.047 | 0.067 | 348 | 420 | 8.7 | 0.0057 | 2026-12-17 `00124-2` |
| 1x4 | echo | 12,441.0 | 5.948 | 0.074 | 312 | 338 | 8.8 | 0.0064 | 2026-12-17 `00124-3` |
| 1x16 | echo | 42,589.1 | 6.222 | 0.265 | 361 | 391 | 8.8 | 0.0218 | 2026-12-17 `00128-1` |
| 1x16 | echo | 43,918.1 | 6.102 | 0.268 | 348 | 391 | 8.8 | 0.0225 | 2026-12-17 `00128-2` |
| 1x16 | echo | 44,631.9 | 6.229 | 0.278 | 345 | 374 | 8.9 | 0.0229 | 2026-12-17 `00128-3` |
| 1x64 | echo | 150,801.9 | 6.472 | 0.976 | 373 | 458 | 8.7 | 0.0772 | 2026-12-17 `00132-1` |
| 1x64 | echo | 150,096.0 | 6.383 | 0.958 | 374 | 479 | 8.8 | 0.0768 | 2026-12-17 `00132-2` |
| 1x64 | echo | 155,250.3 | 6.332 | 0.983 | 349 | 439 | 8.9 | 0.0795 | 2026-12-17 `00132-3` |
| 1x256 | echo | 115,119.5 | 8.626 | 0.993 | 1859 | 2055 | 8.7 | 0.0589 | 2026-12-17 `00136-1` |
| 1x256 | echo | 116,314.7 | 8.494 | 0.988 | 1837 | 2123 | 8.8 | 0.0596 | 2026-12-17 `00136-2` |
| 1x256 | echo | 114,818.7 | 8.614 | 0.989 | 1854 | 2099 | 8.6 | 0.0588 | 2026-12-17 `00136-3` |
| 1x512 | echo | 116,444.6 | 8.502 | 0.990 | 4065 | 4559 | 8.7 | 0.0596 | 2026-12-17 `00140-1` |
| 1x512 | echo | 118,021.4 | 8.397 | 0.991 | 3217 | 3771 | 8.7 | 0.0604 | 2026-12-17 `00140-2` |
| 1x512 | echo | 115,062.0 | 8.613 | 0.991 | 4075 | 4511 | 8.7 | 0.0589 | 2026-12-17 `00140-3` |
| 2x1 | echo | 6,681.8 | 8.531 | 0.057 | 280 | 374 | 9.5 | 0.0034 | 2026-12-16 `00121-1` |
| 2x1 | echo | 6,275.4 | 8.764 | 0.055 | 317 | 360 | 8.8 | 0.0032 | 2026-12-17 `00121-2` |
| 2x1 | echo | 5,869.9 | 8.688 | 0.051 | 338 | 495 | 9.0 | 0.0030 | 2026-12-17 `00121-3` |
| 2x4 | echo | 27,897.6 | 7.169 | 0.200 | 278 | 315 | 9.6 | 0.0143 | 2026-12-17 `00125-1` |
| 2x4 | echo | 20,133.2 | 6.209 | 0.125 | 393 | 496 | 8.8 | 0.0103 | 2026-12-17 `00125-2` |
| 2x4 | echo | 20,890.6 | 6.414 | 0.134 | 377 | 427 | 8.9 | 0.0107 | 2026-12-17 `00125-3` |
| 2x16 | echo | 86,328.8 | 6.186 | 0.534 | 316 | 583 | 8.8 | 0.0442 | 2026-12-17 `00129-1` |
| 2x16 | echo | 84,779.3 | 6.299 | 0.534 | 356 | 466 | 8.9 | 0.0434 | 2026-12-17 `00129-2` |
| 2x16 | echo | 87,145.8 | 6.288 | 0.548 | 349 | 426 | 8.7 | 0.0446 | 2026-12-17 `00129-3` |
| 2x64 | echo | 112,012.4 | 8.776 | 0.983 | 1020 | 1349 | 8.9 | 0.0574 | 2026-12-17 `00133-1` |
| 2x64 | echo | 124,760.7 | 7.887 | 0.984 | 798 | 1300 | 8.7 | 0.0639 | 2026-12-17 `00133-2` |
| 2x64 | echo | 102,971.4 | 9.614 | 0.990 | 1177 | 1338 | 8.7 | 0.0527 | 2026-12-17 `00133-3` |
| 2x256 | echo | 99,692.4 | 9.921 | 0.989 | 4239 | 4927 | 8.7 | 0.0510 | 2026-12-17 `00137-1` |
| 2x256 | echo | 101,806.4 | 9.724 | 0.990 | 3291 | 3985 | 8.8 | 0.0521 | 2026-12-17 `00137-2` |
| 2x256 | echo | 100,303.8 | 9.880 | 0.991 | 3555 | 4643 | 8.9 | 0.0514 | 2026-12-17 `00137-3` |
| 2x512 | echo | 99,765.0 | 9.903 | 0.988 | 5495 | 6371 | 8.8 | 0.0511 | 2026-12-17 `00141-1` |
| 2x512 | echo | 101,800.4 | 9.745 | 0.992 | 5939 | 10023 | 8.8 | 0.0521 | 2026-12-17 `00141-2` |
| 2x512 | echo | 99,647.4 | 9.935 | 0.990 | 3809 | 4263 | 8.8 | 0.0510 | 2026-12-17 `00141-3` |
| 4x1 | echo | 11,296.3 | 8.764 | 0.099 | 380 | 418 | 9.8 | 0.0058 | 2026-12-16 `00122-1` |
| 4x1 | echo | 10,281.2 | 9.046 | 0.093 | 387 | 426 | 9.3 | 0.0053 | 2026-12-17 `00122-2` |
| 4x1 | echo | 11,052.5 | 8.776 | 0.097 | 367 | 404 | 9.3 | 0.0057 | 2026-12-17 `00122-3` |
| 4x4 | echo | 46,241.7 | 7.309 | 0.338 | 332 | 471 | 9.0 | 0.0237 | 2026-12-17 `00126-1` |
| 4x4 | echo | 44,410.1 | 7.138 | 0.317 | 369 | 447 | 9.2 | 0.0227 | 2026-12-17 `00126-2` |
| 4x4 | echo | 46,612.4 | 7.337 | 0.342 | 346 | 410 | 9.2 | 0.0239 | 2026-12-17 `00126-3` |
| 4x16 | echo | 155,215.2 | 6.282 | 0.975 | 365 | 582 | 9.4 | 0.0795 | 2026-12-17 `00130-1` |
| 4x16 | echo | 148,788.6 | 6.062 | 0.902 | 384 | 610 | 9.1 | 0.0762 | 2026-12-17 `00130-2` |
| 4x16 | echo | 148,039.3 | 6.404 | 0.948 | 403 | 571 | 9.1 | 0.0758 | 2026-12-17 `00130-3` |
| 4x64 | echo | 101,706.6 | 9.291 | 0.945 | 1667 | 4399 | 9.3 | 0.0521 | 2026-12-17 `00134-1` |
| 4x64 | echo | 106,625.3 | 9.285 | 0.990 | 1630 | 2239 | 9.1 | 0.0546 | 2026-12-17 `00134-2` |
| 4x64 | echo | 102,647.4 | 9.547 | 0.980 | 1722 | 2535 | 9.3 | 0.0526 | 2026-12-17 `00134-3` |
| 4x256 | echo | 101,938.8 | 9.712 | 0.990 | 3501 | 4479 | 9.2 | 0.0522 | 2026-12-17 `00138-1` |
| 4x256 | echo | 101,998.0 | 9.716 | 0.991 | 4155 | 8623 | 9.1 | 0.0522 | 2026-12-17 `00138-2` |
| 4x256 | echo | 99,903.7 | 9.920 | 0.991 | 3419 | 4627 | 9.1 | 0.0512 | 2026-12-17 `00138-3` |
| 4x512 | echo | 102,023.6 | 9.664 | 0.986 | 4943 | 7915 | 9.3 | 0.0522 | 2026-12-17 `00142-1` |
| 4x512 | echo | 100,468.3 | 9.854 | 0.990 | 4859 | 5431 | 9.2 | 0.0514 | 2026-12-17 `00142-2` |
| 4x512 | echo | 99,380.3 | 9.962 | 0.990 | 5127 | 8935 | 9.2 | 0.0509 | 2026-12-17 `00142-3` |
| 8x1 | echo | 22,537.1 | 8.741 | 0.197 | 352 | 414 | 10.4 | 0.0115 | 2026-12-16 `00123-1` |
| 8x1 | echo | 23,679.0 | 8.911 | 0.211 | 342 | 440 | 9.6 | 0.0121 | 2026-12-17 `00123-2` |
| 8x1 | echo | 20,495.9 | 8.977 | 0.184 | 381 | 576 | 9.9 | 0.0105 | 2026-12-17 `00123-3` |
| 8x4 | echo | 69,107.6 | 7.713 | 0.533 | 379 | 1620 | 9.7 | 0.0354 | 2026-12-17 `00127-1` |
| 8x4 | echo | 81,620.9 | 8.111 | 0.662 | 374 | 504 | 9.6 | 0.0418 | 2026-12-17 `00127-2` |
| 8x4 | echo | 87,303.7 | 7.995 | 0.698 | 354 | 486 | 10.0 | 0.0447 | 2026-12-17 `00127-3` |
| 8x16 | echo | 163,667.2 | 6.031 | 0.987 | 804 | 1053 | 9.8 | 0.0838 | 2026-12-17 `00131-1` |
| 8x16 | echo | **168,697.3** | 5.868 | 0.990 | 772 | 1033 | 9.6 | 0.0864 | 2026-12-17 `00131-2` |
| 8x16 | echo | 165,537.3 | 5.987 | 0.991 | 794 | 1019 | 9.7 | 0.0848 | 2026-12-17 `00131-3` |
| 8x64 | echo | 102,783.1 | 9.651 | 0.992 | 3419 | 4987 | 9.9 | 0.0526 | 2026-12-17 `00135-1` |
| 8x64 | echo | 99,780.1 | 9.932 | 0.991 | 3457 | 4459 | 9.6 | 0.0511 | 2026-12-17 `00135-2` |
| 8x64 | echo | 97,859.5 | 9.749 | 0.954 | 3591 | 8391 | 9.8 | 0.0501 | 2026-12-17 `00135-3` |
| 8x256 | echo | 102,026.8 | 9.703 | 0.990 | 6579 | 11807 | 9.7 | 0.0522 | 2026-12-17 `00139-1` |
| 8x256 | echo | 100,332.3 | 9.837 | 0.987 | 7067 | 20367 | 9.8 | 0.0514 | 2026-12-17 `00139-2` |
| 8x256 | echo | 98,518.0 | 10.069 | 0.992 | 6863 | 12319 | 9.8 | 0.0504 | 2026-12-17 `00139-3` |
| 8x512 | echo | 102,287.9 | 9.688 | 0.991 | 6723 | 12015 | 9.8 | 0.0524 | 2026-12-17 `00143-1` |
| 8x512 | echo | 101,485.8 | 9.745 | 0.989 | 5119 | 8807 | 9.7 | 0.0520 | 2026-12-17 `00143-2` |
| 8x512 | echo | 101,112.4 | 9.791 | 0.990 | 6771 | 10879 | 9.9 | 0.0518 | 2026-12-17 `00143-3` |

## Results

### 2026-12-17 — full profile

- **Date:** 2026-12-17 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 131 clean samples; 387,817,834 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00072-3` | 3,081.4 | 11.034 | 0.034 | 321 | 349 | 10.3 | 0.8× · 1.0× · 101% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00120-2` | 3,043.4 | 8.872 | 0.027 | 325 | 348 | 8.7 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00076-2` | 13,426.5 | 4.171 | 0.056 | 290 | 450 | 10.5 | 1.4× · 1.3× · 108% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00124-3` | 12,441.0 | 5.948 | 0.074 | 312 | 338 | 8.8 | baseline |

#### 1 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00080-3` | 45,643.5 | 1.556 | 0.071 | 342 | 511 | 10.2 | 4.0× · 1.4× · 102% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00128-3` | 44,631.9 | 6.229 | 0.278 | 345 | 374 | 8.9 | baseline |

#### 1 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00084-2` | 201,890.7 | 1.090 | 0.220 | 293 | 583 | 10.3 | 5.8× · 1.3× · 130% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00132-3` | 155,250.3 | 6.332 | 0.983 | 349 | 439 | 8.9 | baseline |

#### 1 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00088-3` | 647,899.6 | 0.945 | 0.612 | 302 | 673 | 10.4 | 9.0× · 0.3× · 557% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00136-2` | 116,314.7 | 8.494 | 0.988 | 1837 | 2123 | 8.8 | baseline |

#### 1 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00092-1` | 784,630.6 | 0.887 | 0.696 | 540 | 845 | 10.7 | 9.5× · 0.2× · 665% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00140-2` | 118,021.4 | 8.397 | 0.991 | 3217 | 3771 | 8.7 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00073-2` | 6,099.7 | 11.312 | 0.069 | 293 | 384 | 10.6 | 0.8× · 1.1× · 97% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00121-2` | 6,275.4 | 8.764 | 0.055 | 317 | 360 | 8.8 | baseline |

#### 2 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00077-3` | 25,682.2 | 3.777 | 0.097 | 306 | 333 | 10.6 | 1.9× · 1.1× · 92% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00125-1` | 27,897.6 | 7.169 | 0.200 | 278 | 315 | 9.6 | baseline |

#### 2 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00081-2` | 94,326.1 | 1.590 | 0.150 | 297 | 570 | 10.8 | 4.0× · 1.3× · 108% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00129-3` | 87,145.8 | 6.288 | 0.548 | 349 | 426 | 8.7 | baseline |

#### 2 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00085-2` | 363,398.3 | 1.070 | 0.389 | 327 | 658 | 10.7 | 7.4× · 0.5× · 291% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00133-2` | 124,760.7 | 7.887 | 0.984 | 798 | 1300 | 8.7 | baseline |

#### 2 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00089-1` | 1,021,144.4 | 0.835 | 0.853 | 394 | 893 | 11.0 | 11.6× · 0.2× · 1003% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00137-2` | 101,806.4 | 9.724 | 0.990 | 3291 | 3985 | 8.8 | baseline |

#### 2 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00093-1` | 1,191,713.3 | 0.734 | 0.875 | 670 | 1173 | 11.9 | 13.3× · 0.1× · 1171% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00141-2` | 101,800.4 | 9.745 | 0.992 | 5939 | 10023 | 8.8 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00074-3` | 13,343.5 | 10.567 | 0.141 | 293 | 368 | 11.3 | 0.8× · 0.9× · 121% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00122-3` | 11,052.5 | 8.776 | 0.097 | 367 | 404 | 9.3 | baseline |

#### 4 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00078-3` | 52,736.8 | 3.736 | 0.197 | 292 | 351 | 11.2 | 2.0× · 0.9× · 113% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00126-3` | 46,612.4 | 7.337 | 0.342 | 346 | 410 | 9.2 | baseline |

#### 4 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00082-3` | 202,437.3 | 1.467 | 0.297 | 296 | 388 | 11.2 | 4.3× · 0.7× · 130% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00130-1` | 155,215.2 | 6.282 | 0.975 | 365 | 582 | 9.4 | baseline |

#### 4 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00086-3` | 648,158.7 | 0.972 | 0.630 | 378 | 760 | 11.4 | 9.6× · 0.3× · 608% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00134-2` | 106,625.3 | 9.285 | 0.990 | 1630 | 2239 | 9.1 | baseline |

#### 4 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00090-1` | 1,402,678.7 | 0.705 | 0.989 | 579 | 1381 | 12.6 | 13.8× · 0.2× · 1375% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00138-2` | 101,998.0 | 9.716 | 0.991 | 4155 | 8623 | 9.1 | baseline |

#### 4 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00094-1` | 1,424,407.9 | 0.690 | 0.983 | 993 | 2365 | 13.7 | 14.0× · 0.3× · 1396% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00142-1` | 102,023.6 | 9.664 | 0.986 | 4943 | 7915 | 9.3 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00075-2` | 23,466.7 | 9.119 | 0.214 | 342 | 383 | 12.4 | 1.0× · 0.9× · 99% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00123-2` | 23,679.0 | 8.911 | 0.211 | 342 | 440 | 9.6 | baseline |

#### 8 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00079-3` | 92,196.5 | 3.482 | 0.321 | 343 | 387 | 12.6 | 2.3× · 0.8× · 106% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00127-3` | 87,303.7 | 7.995 | 0.698 | 354 | 486 | 10.0 | baseline |

#### 8 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00083-2` | 384,053.4 | 1.411 | 0.542 | 303 | 430 | 12.4 | 4.2× · 0.4× · 228% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00131-2` | 168,697.3 | 5.868 | 0.990 | 772 | 1033 | 9.6 | baseline |

#### 8 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00087-2` | 1,219,762.3 | 0.812 | 0.990 | 399 | 805 | 12.9 | 11.9× · 0.2× · 1187% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00135-1` | 102,783.1 | 9.651 | 0.992 | 3419 | 4987 | 9.9 | baseline |

#### 8 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00091-1` | 1,439,614.7 | 0.688 | 0.991 | 1205 | 2919 | 14.9 | 14.1× · 0.2× · 1411% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00139-1` | 102,026.8 | 9.703 | 0.990 | 6579 | 11807 | 9.7 | baseline |

#### 8 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00143-1` | 102,287.9 | 9.688 | 0.991 | 6723 | 12015 | 9.8 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00077-1, 00077-2, 00077-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00125-1, 00125-2, 00125-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00078-1, 00078-2, 00078-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00126-1, 00126-2, 00126-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00079-1, 00079-2, 00079-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00127-1, 00127-2, 00127-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00080-1, 00080-2, 00080-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00128-1, 00128-2, 00128-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00081-1, 00081-2, 00081-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00129-1, 00129-2, 00129-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00082-1, 00082-2, 00082-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00130-1, 00130-2, 00130-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00083-1, 00083-2, 00083-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00131-1, 00131-2, 00131-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00084-1, 00084-2, 00084-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00132-1, 00132-2, 00132-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00085-1, 00085-2, 00085-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00133-1, 00133-2, 00133-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00086-1, 00086-2, 00086-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00134-1, 00134-2, 00134-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00087-1, 00087-2, 00087-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00135-1, 00135-2, 00135-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00088-1, 00088-2, 00088-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00136-1, 00136-2, 00136-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00089-1, 00089-2, 00089-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00137-1, 00137-2, 00137-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00090-1, 00090-2, 00090-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00138-1, 00138-2, 00138-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00091-1, 00091-2, 00091-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00139-1, 00139-2, 00139-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00092-1, 00092-2, 00092-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=512 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00140-1, 00140-2, 00140-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00093-1, 00093-2, 00093-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=512 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00141-1, 00141-2, 00141-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00094-1, 00094-2, 00094-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=512 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00142-1, 00142-2, 00142-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00143-1, 00143-2, 00143-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00072-2, 00072-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00120-2, 00120-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00073-2, 00073-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00121-2, 00121-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00074-2, 00074-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00122-2, 00122-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00075-2, 00075-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00123-2, 00123-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00076-2, 00076-3: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00124-2, 00124-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 10 clean samples; 1,139,543 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00072-1` | 2,937.3 | 11.235 | 0.033 | 338 | 350 | 11.1 | 0.7× · 1.1× · 91% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00120-1` | 3,228.4 | 8.363 | 0.027 | 307 | 331 | 9.4 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00076-1` | 10,512.0 | 4.091 | 0.043 | 377 | 393 | 10.9 | 1.5× · 1.2× · 85% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00124-1` | 12,429.1 | 6.195 | 0.077 | 312 | 330 | 9.4 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00073-1` | 6,564.5 | 11.120 | 0.073 | 258 | 384 | 11.5 | 0.8× · 1.0× · 98% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00121-1` | 6,681.8 | 8.531 | 0.057 | 280 | 374 | 9.5 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00074-1` | 12,329.2 | 10.706 | 0.132 | 329 | 426 | 11.8 | 0.8× · 1.0× · 109% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00122-1` | 11,296.3 | 8.764 | 0.099 | 380 | 418 | 9.8 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-park `00075-1` | 25,438.6 | 9.277 | 0.236 | 323 | 346 | 13.2 | 0.9× · 0.8× · 113% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00123-1` | 22,537.1 | 8.741 | 0.197 | 352 | 414 | 10.4 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00072-1: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00120-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00073-1: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00121-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00074-1: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00122-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00075-1: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00123-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00076-1: `just run-bench mode=echo-park transport=read-ring payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00124-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>
