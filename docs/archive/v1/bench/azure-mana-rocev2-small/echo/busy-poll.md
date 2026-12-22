# Echo busy-poll

Completed: **1,216 / 1,236 clean samples**, 20 unsuccessful, 29 recovery reboots. Updated 2026-12-17 21:48:24 UTC.

Folded into [Echo, 64 B](message-rate-64b.md). Read-ring only, with the one-worker TCP baseline.

Config = connections × in-flight per connection. Rates are requests/s; latency and client CPU/op are in µs. Cores = client CPU seconds / 10 s. Summary throughput compares each path's fastest clean sample to the fastest TCP sample. CPU-eff× and p99× use the fastest TCP sample at the same load, not the TCP peak at a different load. n/r = not recorded or no matching baseline. See [hardware exclusions](../README.md)#hardware-exclusions).

## read-ring sweep

| config | mode | throughput | CPU/op | cores | p50 | p99 | RSS MiB | Gbps | src |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1x1 | echo-busy | 3,036.2 | 327.712 | 0.995 | 325 | 337 | 11.0 | 0.0016 | 2026-12-16 `00048-1` |
| 1x1 | echo-busy | 3,210.7 | 309.901 | 0.995 | 309 | 315 | 10.4 | 0.0016 | 2026-12-17 `00048-2` |
| 1x1 | echo-busy | 3,622.3 | 273.583 | 0.991 | 273 | 281 | 10.6 | 0.0019 | 2026-12-17 `00048-3` |
| 1x4 | echo-busy | 13,572.6 | 73.236 | 0.994 | 292 | 300 | 10.8 | 0.0069 | 2026-12-16 `00052-1` |
| 1x4 | echo-busy | 14,419.2 | 69.005 | 0.995 | 275 | 283 | 10.2 | 0.0074 | 2026-12-17 `00052-2` |
| 1x4 | echo-busy | 16,429.2 | 60.441 | 0.993 | 239 | 250 | 10.5 | 0.0084 | 2026-12-17 `00052-3` |
| 1x16 | echo-busy | 56,697.6 | 17.567 | 0.996 | 276 | 327 | 10.2 | 0.0290 | 2026-12-17 `00056-1` |
| 1x16 | echo-busy | 50,363.2 | 19.776 | 0.996 | 313 | 352 | 10.3 | 0.0258 | 2026-12-17 `00056-2` |
| 1x16 | echo-busy | 56,792.7 | 17.520 | 0.995 | 276 | 311 | 10.2 | 0.0291 | 2026-12-17 `00056-3` |
| 1x64 | echo-busy | 172,390.9 | 5.627 | 0.970 | 330 | 1289 | 10.5 | 0.0883 | 2026-12-17 `00060-1` |
| 1x64 | echo-busy | 162,383.4 | 6.115 | 0.993 | 366 | 725 | 10.7 | 0.0831 | 2026-12-17 `00060-2` |
| 1x64 | echo-busy | 201,321.7 | 4.937 | 0.994 | 296 | 581 | 10.7 | 0.1031 | 2026-12-17 `00060-3` |
| 1x256 | echo-busy | 543,800.0 | 1.824 | 0.992 | 378 | 759 | 10.8 | 0.2784 | 2026-12-17 `00064-1` |
| 1x256 | echo-busy | 773,299.3 | 1.280 | 0.990 | 257 | 548 | 11.0 | 0.3959 | 2026-12-17 `00064-2` |
| 1x256 | echo-busy | 739,480.0 | 1.346 | 0.995 | 259 | 1019 | 11.1 | 0.3786 | 2026-12-17 `00064-3` |
| 2x1 | echo-busy | 6,206.9 | 156.278 | 0.970 | 295 | 881 | 11.1 | 0.0032 | 2026-12-16 `00049-1` |
| 2x1 | echo-busy | 6,796.7 | 146.395 | 0.995 | 291 | 298 | 10.7 | 0.0035 | 2026-12-17 `00049-2` |
| 2x1 | echo-busy | 5,969.3 | 161.493 | 0.964 | 293 | 1121 | 10.7 | 0.0031 | 2026-12-17 `00049-3` |
| 2x4 | echo-busy | 23,099.9 | 42.944 | 0.992 | 330 | 368 | 11.0 | 0.0118 | 2026-12-17 `00053-1` |
| 2x4 | echo-busy | 24,173.6 | 40.581 | 0.981 | 294 | 375 | 10.4 | 0.0124 | 2026-12-17 `00053-2` |
| 2x4 | echo-busy | 23,922.4 | 41.217 | 0.986 | 313 | 360 | 10.9 | 0.0122 | 2026-12-17 `00053-3` |
| 2x16 | echo-busy | 90,653.3 | 10.976 | 0.995 | 346 | 468 | 10.9 | 0.0464 | 2026-12-17 `00057-1` |
| 2x16 | echo-busy | 92,269.7 | 10.513 | 0.970 | 319 | 1051 | 10.7 | 0.0472 | 2026-12-17 `00057-2` |
| 2x16 | echo-busy | 99,597.0 | 9.970 | 0.993 | 298 | 581 | 10.8 | 0.0510 | 2026-12-17 `00057-3` |
| 2x64 | echo-busy | 374,018.1 | 2.658 | 0.994 | 325 | 610 | 10.6 | 0.1915 | 2026-12-17 `00061-1` |
| 2x64 | echo-busy | 370,486.3 | 2.672 | 0.990 | 322 | 676 | 10.9 | 0.1897 | 2026-12-17 `00061-2` |
| 2x64 | echo-busy | 363,856.0 | 2.732 | 0.994 | 315 | 708 | 10.8 | 0.1863 | 2026-12-17 `00061-3` |
| 2x256 | echo-busy | 1,050,516.4 | 0.947 | 0.995 | 394 | 785 | 11.4 | 0.5379 | 2026-12-17 `00065-1` |
| 2x256 | echo-busy | 1,084,688.4 | 0.915 | 0.993 | 386 | 820 | 11.6 | 0.5554 | 2026-12-17 `00065-2` |
| 2x256 | echo-busy | 958,561.6 | 1.037 | 0.994 | 406 | 1484 | 11.4 | 0.4908 | 2026-12-17 `00065-3` |
| 4x1 | echo-busy | 11,839.1 | 83.959 | 0.994 | 328 | 369 | 11.6 | 0.0061 | 2026-12-16 `00050-1` |
| 4x1 | echo-busy | 11,885.3 | 83.633 | 0.994 | 328 | 822 | 11.4 | 0.0061 | 2026-12-17 `00050-2` |
| 4x1 | echo-busy | 14,434.2 | 68.864 | 0.994 | 275 | 282 | 11.5 | 0.0074 | 2026-12-17 `00050-3` |
| 4x4 | echo-busy | 49,704.9 | 19.857 | 0.987 | 294 | 555 | 11.2 | 0.0254 | 2026-12-17 `00054-1` |
| 4x4 | echo-busy | 46,877.2 | 21.226 | 0.995 | 329 | 367 | 11.0 | 0.0240 | 2026-12-17 `00054-2` |
| 4x4 | echo-busy | 49,011.1 | 20.179 | 0.989 | 326 | 377 | 11.1 | 0.0251 | 2026-12-17 `00054-3` |
| 4x16 | echo-busy | 204,413.3 | 4.848 | 0.991 | 300 | 381 | 11.3 | 0.1047 | 2026-12-17 `00058-1` |
| 4x16 | echo-busy | 182,993.6 | 5.295 | 0.969 | 320 | 715 | 11.3 | 0.0937 | 2026-12-17 `00058-2` |
| 4x16 | echo-busy | 187,964.1 | 5.256 | 0.988 | 328 | 500 | 11.3 | 0.0962 | 2026-12-17 `00058-3` |
| 4x64 | echo-busy | 685,094.7 | 1.449 | 0.993 | 350 | 689 | 11.5 | 0.3508 | 2026-12-17 `00062-1` |
| 4x64 | echo-busy | 785,905.0 | 1.258 | 0.989 | 311 | 582 | 11.7 | 0.4024 | 2026-12-17 `00062-2` |
| 4x64 | echo-busy | 695,029.8 | 1.429 | 0.993 | 347 | 706 | 11.5 | 0.3559 | 2026-12-17 `00062-3` |
| 8x1 | echo-busy | 24,214.3 | 40.431 | 0.979 | 310 | 432 | 13.0 | 0.0124 | 2026-12-16 `00051-1` |
| 8x1 | echo-busy | 27,091.1 | 36.691 | 0.994 | 291 | 345 | 12.6 | 0.0139 | 2026-12-17 `00051-2` |
| 8x1 | echo-busy | 25,978.5 | 38.339 | 0.996 | 311 | 350 | 12.7 | 0.0133 | 2026-12-17 `00051-3` |
| 8x4 | echo-busy | 98,574.9 | 10.094 | 0.995 | 294 | 1252 | 12.5 | 0.0505 | 2026-12-17 `00055-1` |
| 8x4 | echo-busy | 105,950.4 | 9.410 | 0.997 | 294 | 349 | 12.6 | 0.0542 | 2026-12-17 `00055-2` |
| 8x4 | echo-busy | 100,288.4 | 9.852 | 0.988 | 294 | 378 | 12.4 | 0.0513 | 2026-12-17 `00055-3` |
| 8x16 | echo-busy | 388,294.0 | 2.436 | 0.946 | 295 | 1251 | 12.7 | 0.1988 | 2026-12-17 `00059-1` |
| 8x16 | echo-busy | 380,255.0 | 2.611 | 0.993 | 319 | 515 | 12.6 | 0.1947 | 2026-12-17 `00059-2` |
| 8x16 | echo-busy | 403,013.8 | 2.466 | 0.994 | 316 | 403 | 12.5 | 0.2063 | 2026-12-17 `00059-3` |
| 8x64 | echo-busy | 1,360,702.0 | 0.728 | 0.991 | 360 | 721 | 12.9 | 0.6967 | 2026-12-17 `00063-1` |
| 8x64 | echo-busy | 1,246,659.3 | 0.774 | 0.965 | 363 | 1385 | 13.3 | 0.6383 | 2026-12-17 `00063-2` |
| 8x64 | echo-busy | **1,388,892.2** | 0.714 | 0.991 | 343 | 663 | 13.0 | 0.7111 | 2026-12-17 `00063-3` |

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
- **Command:** `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 116 clean samples; 216,100,260 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00048-3` | 3,622.3 | 273.583 | 0.991 | 273 | 281 | 10.6 | 0.03× · 0.8× · 119% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00120-2` | 3,043.4 | 8.872 | 0.027 | 325 | 348 | 8.7 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00052-3` | 16,429.2 | 60.441 | 0.993 | 239 | 250 | 10.5 | 0.10× · 0.7× · 132% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00124-3` | 12,441.0 | 5.948 | 0.074 | 312 | 338 | 8.8 | baseline |

#### 1 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00056-3` | 56,792.7 | 17.520 | 0.995 | 276 | 311 | 10.2 | 0.4× · 0.8× · 127% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00128-3` | 44,631.9 | 6.229 | 0.278 | 345 | 374 | 8.9 | baseline |

#### 1 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00060-3` | 201,321.7 | 4.937 | 0.994 | 296 | 581 | 10.7 | 1.3× · 1.3× · 130% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00132-3` | 155,250.3 | 6.332 | 0.983 | 349 | 439 | 8.9 | baseline |

#### 1 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00064-2` | 773,299.3 | 1.280 | 0.990 | 257 | 548 | 11.0 | 6.6× · 0.3× · 665% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00136-2` | 116,314.7 | 8.494 | 0.988 | 1837 | 2123 | 8.8 | baseline |

#### 1 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00140-2` | 118,021.4 | 8.397 | 0.991 | 3217 | 3771 | 8.7 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00049-2` | 6,796.7 | 146.395 | 0.995 | 291 | 298 | 10.7 | 0.06× · 0.8× · 108% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00121-2` | 6,275.4 | 8.764 | 0.055 | 317 | 360 | 8.8 | baseline |

#### 2 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00053-2` | 24,173.6 | 40.581 | 0.981 | 294 | 375 | 10.4 | 0.2× · 1.2× · 87% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00125-1` | 27,897.6 | 7.169 | 0.200 | 278 | 315 | 9.6 | baseline |

#### 2 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00057-3` | 99,597.0 | 9.970 | 0.993 | 298 | 581 | 10.8 | 0.6× · 1.4× · 114% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00129-3` | 87,145.8 | 6.288 | 0.548 | 349 | 426 | 8.7 | baseline |

#### 2 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00061-1` | 374,018.1 | 2.658 | 0.994 | 325 | 610 | 10.6 | 3.0× · 0.5× · 300% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00133-2` | 124,760.7 | 7.887 | 0.984 | 798 | 1300 | 8.7 | baseline |

#### 2 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00065-2` | 1,084,688.4 | 0.915 | 0.993 | 386 | 820 | 11.6 | 10.6× · 0.2× · 1065% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00137-2` | 101,806.4 | 9.724 | 0.990 | 3291 | 3985 | 8.8 | baseline |

#### 2 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00141-2` | 101,800.4 | 9.745 | 0.992 | 5939 | 10023 | 8.8 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00050-3` | 14,434.2 | 68.864 | 0.994 | 275 | 282 | 11.5 | 0.1× · 0.7× · 131% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00122-3` | 11,052.5 | 8.776 | 0.097 | 367 | 404 | 9.3 | baseline |

#### 4 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00054-1` | 49,704.9 | 19.857 | 0.987 | 294 | 555 | 11.2 | 0.4× · 1.4× · 107% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00126-3` | 46,612.4 | 7.337 | 0.342 | 346 | 410 | 9.2 | baseline |

#### 4 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00058-1` | 204,413.3 | 4.848 | 0.991 | 300 | 381 | 11.3 | 1.3× · 0.7× · 132% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00130-1` | 155,215.2 | 6.282 | 0.975 | 365 | 582 | 9.4 | baseline |

#### 4 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00062-2` | 785,905.0 | 1.258 | 0.989 | 311 | 582 | 11.7 | 7.4× · 0.3× · 737% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00134-2` | 106,625.3 | 9.285 | 0.990 | 1630 | 2239 | 9.1 | baseline |

#### 4 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00138-2` | 101,998.0 | 9.716 | 0.991 | 4155 | 8623 | 9.1 | baseline |

#### 4 connection(s), depth 512

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00142-1` | 102,023.6 | 9.664 | 0.986 | 4943 | 7915 | 9.3 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00051-2` | 27,091.1 | 36.691 | 0.994 | 291 | 345 | 12.6 | 0.2× · 0.8× · 114% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00123-2` | 23,679.0 | 8.911 | 0.211 | 342 | 440 | 9.6 | baseline |

#### 8 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00055-2` | 105,950.4 | 9.410 | 0.997 | 294 | 349 | 12.6 | 0.8× · 0.7× · 121% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00127-3` | 87,303.7 | 7.995 | 0.698 | 354 | 486 | 10.0 | baseline |

#### 8 connection(s), depth 16

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00059-3` | 403,013.8 | 2.466 | 0.994 | 316 | 403 | 12.5 | 2.4× · 0.4× · 239% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00131-2` | 168,697.3 | 5.868 | 0.990 | 772 | 1033 | 9.6 | baseline |

#### 8 connection(s), depth 64

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00063-3` | 1,388,892.2 | 0.714 | 0.991 | 343 | 663 | 13.0 | 13.5× · 0.1× · 1351% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00135-1` | 102,783.1 | 9.651 | 0.992 | 3419 | 4987 | 9.9 | baseline |

#### 8 connection(s), depth 256

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| read-ring n/r | — | — | — | — | — | — | — |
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

- 00053-1, 00053-2, 00053-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00125-1, 00125-2, 00125-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00054-1, 00054-2, 00054-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00126-1, 00126-2, 00126-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00055-1, 00055-2, 00055-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00127-1, 00127-2, 00127-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=4 duration=10 warmup=3 min_available_mb=256`
- 00056-1, 00056-2, 00056-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00128-1, 00128-2, 00128-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00057-1, 00057-2, 00057-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00129-1, 00129-2, 00129-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00058-1, 00058-2, 00058-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00130-1, 00130-2, 00130-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00059-1, 00059-2, 00059-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00131-1, 00131-2, 00131-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=16 duration=10 warmup=3 min_available_mb=256`
- 00060-1, 00060-2, 00060-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00132-1, 00132-2, 00132-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00061-1, 00061-2, 00061-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00133-1, 00133-2, 00133-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00062-1, 00062-2, 00062-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00134-1, 00134-2, 00134-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00063-1, 00063-2, 00063-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=64 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00135-1, 00135-2, 00135-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=64 duration=10 warmup=3 min_available_mb=256`
- 00064-1, 00064-2, 00064-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00136-1, 00136-2, 00136-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00065-1, 00065-2, 00065-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=256 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00137-1, 00137-2, 00137-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00138-1, 00138-2, 00138-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00139-1, 00139-2, 00139-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=256 duration=10 warmup=3 min_available_mb=256`
- 00140-1, 00140-2, 00140-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00141-1, 00141-2, 00141-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00142-1, 00142-2, 00142-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00143-1, 00143-2, 00143-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=512 duration=10 warmup=3 min_available_mb=256`
- 00048-2, 00048-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00120-2, 00120-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00049-2, 00049-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00121-2, 00121-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00050-2, 00050-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00122-2, 00122-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00051-2, 00051-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00123-2, 00123-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00052-2, 00052-3: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00124-2, 00124-3: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>

### 2026-12-16 — full profile

- **Date:** 2026-12-16 (UTC start)
- **Environment:** [azure-mana-rocev2-small](../README.md)
- **Commit:** `a9ab5fcebfdc80f7d1ca060be08cfc74afa76323`
- **Command:** `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256` (first sample; full list below)
- 10 clean samples; 1,150,418 completed requests.

#### 1 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00048-1` | 3,036.2 | 327.712 | 0.995 | 325 | 337 | 11.0 | 0.03× · 1.0× · 94% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00120-1` | 3,228.4 | 8.363 | 0.027 | 307 | 331 | 9.4 | baseline |

#### 1 connection(s), depth 4

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00052-1` | 13,572.6 | 73.236 | 0.994 | 292 | 300 | 10.8 | 0.08× · 0.9× · 109% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00124-1` | 12,429.1 | 6.195 | 0.077 | 312 | 330 | 9.4 | baseline |

#### 2 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00049-1` | 6,206.9 | 156.278 | 0.970 | 295 | 881 | 11.1 | 0.05× · 2.4× · 93% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00121-1` | 6,681.8 | 8.531 | 0.057 | 280 | 374 | 9.5 | baseline |

#### 4 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00050-1` | 11,839.1 | 83.959 | 0.994 | 328 | 369 | 11.6 | 0.1× · 0.9× · 105% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00122-1` | 11,296.3 | 8.764 | 0.099 | 380 | 418 | 9.8 | baseline |

#### 8 connection(s), depth 1

| transport | throughput | CPU/op | cores@peak | p50 | p99 | peak RSS | vs baseline |
|---|---:|---:|---:|---:|---:|---:|---|
| send-recv — N/A (no such mode) | — | — | — | — | — | — | — |
| echo-busy `00051-1` | 24,214.3 | 40.431 | 0.979 | 310 | 432 | 13.0 | 0.2× · 1.0× · 107% |
| credit-ring — N/A (no such mode) | — | — | — | — | — | — | — |
| tcp `00123-1` | 22,537.1 | 8.741 | 0.197 | 352 | 414 | 10.4 | baseline |

<details><summary>Commands by sample ID (output directory omitted)</summary>

- 00048-1: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00120-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00049-1: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00121-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=2 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00050-1: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00122-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=4 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00051-1: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00123-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=8 in_flight=1 duration=10 warmup=3 min_available_mb=256`
- 00052-1: `just run-bench mode=echo-busy transport=read-ring payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 ring_max_msg=1500 ring_queue_depth=0 min_available_mb=256`
- 00124-1: `just run-bench mode=echo transport=tcp payload=64 threads=1 connections=1 in_flight=4 duration=10 warmup=3 min_available_mb=256`

</details>
