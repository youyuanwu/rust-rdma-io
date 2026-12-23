# Single-core MANA: confirmed loads

[Scoreboard](scoreboard.md) · [Method and exclusions](README.md)

These tables use the median of each metric across three passes, except for
the fixed gRPC CPU and memory table, which uses the first pass at 1×1.
Configurations are (threads, connections, in-flight per connection).
Throughput is requests/s; latency and CPU/op are in µs. Gbps counts one
direction of application payload.

In summary tables, throughput percentages compare each path's best confirmed
load to the best confirmed TCP load. CPU efficiency is TCP CPU/op divided by
RDMA CPU/op; p99 ratio is RDMA p99 divided by TCP p99, both at the same load.
The detailed rows give CPU efficiency / p99 ratio / throughput percentage,
all against TCP at the same load. Bold rates mark the best confirmed load
for each path.

## Echo 64 B

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | busy-poll | 776826.8 | 1.282 | 0.994 | 345.0 | 6.8x | 0.2x | 466% |
| send-recv | shared-fd | 869062.5 | 1.135 | 0.995 | 617.0 | 8.7x | 0.1x | 521% |
| read-ring | busy-poll | 708623.3 | 1.406 | 0.996 | 617.0 | 7.1x | 0.2x | 425% |
| read-ring | shared-fd | 1049560.9 | 0.945 | 0.994 | 708.0 | 10.6x | 0.2x | 630% |
| credit-ring | shared-fd | 90599.6 | 4.594 | 0.408 | 408.0 | 2.2x | 0.09x | 54% |
| credit-ring | busy-poll | 93859.6 | 10.622 | 0.997 | 374.0 | 0.9x | 0.08x | 56% |
| tcp | - | 166724.0 | 5.949 | 0.989 | 1056.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv busy-poll: stream-echo (1, 1, 256) [00032-1..3]; send-recv shared-fd: stream-echo (1, 2, 256) [00033-1..3]; read-ring busy-poll: stream-echo (1, 4, 64) [00064-1..3]; read-ring shared-fd: stream-echo (1, 8, 64) [00065-1..3]; credit-ring shared-fd: stream-echo (1, 8, 64) [00100-1..3]; credit-ring busy-poll: stream-echo (1, 8, 64) [00101-1..3]; tcp -: echo (1, 8, 16) [00129-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | stream-echo | busy-poll | (1, 4, 64) | 744376.9 | 1.339 | 0.997 | 333.0 | 408.0 | 12.2 | 0.381 | 7.4x / 0.2x / 742% | 00029-1..3 |
| send-recv | stream-echo | shared-fd | (1, 8, 64) | 860370.6 | 1.159 | 0.994 | 572.0 | 661.0 | 13.3 | 0.441 | 8.7x / 0.1x / 868% | 00030-1..3 |
| send-recv | stream-echo | busy-poll | (1, 1, 256) | **776826.8** | 1.282 | 0.994 | 325.0 | 345.0 | 11.7 | 0.398 | 6.8x / 0.2x / 681% | 00032-1..3 |
| send-recv | stream-echo | shared-fd | (1, 2, 256) | **869062.5** | 1.135 | 0.995 | 537.0 | 617.0 | 12.3 | 0.445 | 8.7x / 0.1x / 864% | 00033-1..3 |
| read-ring | stream-echo | busy-poll | (1, 4, 64) | **708623.3** | 1.406 | 0.996 | 344.0 | 617.0 | 14.6 | 0.363 | 7.1x / 0.2x / 706% | 00064-1..3 |
| read-ring | stream-echo | shared-fd | (1, 8, 64) | **1049560.9** | 0.945 | 0.994 | 409.0 | 708.0 | 18.2 | 0.537 | 10.6x / 0.2x / 1059% | 00065-1..3 |
| read-ring | stream-echo | busy-poll | (1, 1, 256) | 590563.9 | 1.685 | 0.996 | 363.0 | 686.0 | 12.4 | 0.302 | 5.2x / 0.3x / 517% | 00067-1..3 |
| read-ring | stream-echo | shared-fd | (1, 2, 256) | 926622.8 | 1.058 | 0.989 | 448.0 | 757.0 | 13.5 | 0.474 | 9.3x / 0.2x / 922% | 00068-1..3 |
| credit-ring | stream-echo | shared-fd | (1, 8, 16) | 88099.1 | 4.872 | 0.433 | 333.0 | 408.0 | 13.0 | 0.045 | 1.2x / 0.4x / 53% | 00092-1..3 |
| credit-ring | stream-echo | shared-fd | (1, 8, 64) | **90599.6** | 4.594 | 0.408 | 311.0 | 408.0 | 13.0 | 0.046 | 2.2x / 0.09x / 91% | 00100-1..3 |
| credit-ring | stream-echo | busy-poll | (1, 8, 64) | **93859.6** | 10.622 | 0.997 | 299.0 | 374.0 | 13.1 | 0.048 | 0.9x / 0.08x / 95% | 00101-1..3 |
| credit-ring | stream-echo | busy-poll | (1, 8, 512) | 88214.2 | 11.313 | 0.994 | 319.0 | 373.0 | 13.3 | 0.045 | 0.9x / 0.01x / 87% | 00117-1..3 |
| tcp | echo | - | (1, 4, 16) | 147071.0 | 6.677 | 0.975 | 383.0 | 581.0 | 9.7 | 0.075 | - / - / baseline | 00128-1..3 |
| tcp | echo | - | (1, 8, 16) | **166724.0** | 5.949 | 0.989 | 785.0 | 1056.0 | 10.0 | 0.085 | - / - / baseline | 00129-1..3 |
| tcp | echo | - | (1, 4, 64) | 100369.9 | 9.933 | 0.994 | 1969.0 | 2547.0 | 9.3 | 0.051 | - / - / baseline | 00132-1..3 |
| tcp | echo | - | (1, 8, 64) | 99135.3 | 10.027 | 0.994 | 3531.0 | 4535.0 | 10.2 | 0.051 | - / - / baseline | 00133-1..3 |
| tcp | echo | - | (1, 1, 256) | 114151.2 | 8.681 | 0.994 | 1855.0 | 2127.0 | 9.2 | 0.058 | - / - / baseline | 00134-1..3 |
| tcp | echo | - | (1, 2, 256) | 100546.6 | 9.886 | 0.994 | 4243.0 | 4711.0 | 9.2 | 0.051 | - / - / baseline | 00135-1..3 |
| tcp | echo | - | (1, 8, 512) | 100864.7 | 9.855 | 0.994 | 33535.0 | 41823.0 | 10.0 | 0.052 | - / - / baseline | 00141-1..3 |

## Echo 8 KiB

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 338572.2 | 2.779 | 0.943 | 449.0 | 4.8x | 0.2x | 461% |
| send-recv | busy-poll | 338350.6 | 2.947 | 0.997 | 465.0 | 4.6x | 0.2x | 461% |
| read-ring | shared-fd | 98082.8 | 6.576 | 0.645 | 834.0 | 2.0x | 0.4x | 134% |
| read-ring | busy-poll | 108109.0 | 9.222 | 0.995 | 851.0 | 1.7x | 0.6x | 147% |
| credit-ring | busy-poll | 93782.6 | 10.620 | 0.996 | 526.0 | 1.7x | 0.6x | 128% |
| credit-ring | shared-fd | 94160.6 | 7.749 | 0.730 | 867.0 | 2.0x | 0.6x | 128% |
| tcp | - | 73370.7 | 13.426 | 0.984 | 2361.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: stream-echo (1, 8, 16) [00172-1..3]; send-recv busy-poll: stream-echo (1, 8, 16) [00173-1..3]; read-ring shared-fd: stream-echo (1, 8, 16) [00204-1..3]; read-ring busy-poll: stream-echo (1, 8, 8) [00197-1..3]; credit-ring busy-poll: stream-echo (1, 8, 4) [00221-1..3]; credit-ring shared-fd: stream-echo (1, 8, 8) [00228-1..3]; tcp -: echo (1, 8, 16) [00253-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | stream-echo | shared-fd | (1, 8, 8) | 181872.0 | 4.366 | 0.794 | 335.0 | 426.0 | 14.2 | 11.919 | 3.6x / 0.3x / 288% | 00164-1..3 |
| send-recv | stream-echo | busy-poll | (1, 8, 8) | 192328.0 | 5.179 | 0.997 | 331.0 | 400.0 | 14.4 | 12.604 | 3.0x / 0.3x / 305% | 00165-1..3 |
| send-recv | stream-echo | shared-fd | (1, 8, 16) | **338572.2** | 2.779 | 0.943 | 375.0 | 449.0 | 15.8 | 22.189 | 4.8x / 0.2x / 461% | 00172-1..3 |
| send-recv | stream-echo | busy-poll | (1, 8, 16) | **338350.6** | 2.947 | 0.997 | 374.0 | 465.0 | 15.9 | 22.174 | 4.6x / 0.2x / 461% | 00173-1..3 |
| read-ring | stream-echo | shared-fd | (1, 8, 8) | 97508.8 | 6.584 | 0.645 | 419.0 | 825.0 | 17.1 | 6.390 | 2.4x / 0.6x / 154% | 00196-1..3 |
| read-ring | stream-echo | busy-poll | (1, 8, 8) | **108109.0** | 9.222 | 0.995 | 416.0 | 851.0 | 16.9 | 7.085 | 1.7x / 0.6x / 171% | 00197-1..3 |
| read-ring | stream-echo | shared-fd | (1, 8, 16) | **98082.8** | 6.576 | 0.645 | 423.0 | 834.0 | 17.1 | 6.428 | 2.0x / 0.4x / 134% | 00204-1..3 |
| read-ring | stream-echo | busy-poll | (1, 8, 16) | 107763.2 | 9.252 | 0.994 | 412.0 | 840.0 | 17.0 | 7.062 | 1.5x / 0.4x / 147% | 00205-1..3 |
| credit-ring | stream-echo | busy-poll | (1, 8, 4) | **93782.6** | 10.620 | 0.996 | 334.0 | 526.0 | 13.4 | 6.146 | 1.7x / 0.6x / 181% | 00221-1..3 |
| credit-ring | stream-echo | shared-fd | (1, 8, 8) | **94160.6** | 7.749 | 0.730 | 475.0 | 867.0 | 13.4 | 6.171 | 2.0x / 0.6x / 149% | 00228-1..3 |
| credit-ring | stream-echo | shared-fd | (1, 8, 16) | 92319.0 | 7.907 | 0.722 | 479.0 | 959.0 | 13.4 | 6.050 | 1.7x / 0.4x / 126% | 00236-1..3 |
| credit-ring | stream-echo | busy-poll | (1, 8, 16) | 86940.0 | 11.479 | 0.997 | 505.0 | 906.0 | 13.5 | 5.698 | 1.2x / 0.4x / 118% | 00237-1..3 |
| tcp | echo | - | (1, 8, 4) | 51942.0 | 18.328 | 0.952 | 594.0 | 900.0 | 10.2 | 3.404 | - / - / baseline | 00245-1..3 |
| tcp | echo | - | (1, 8, 8) | 63127.5 | 15.544 | 0.978 | 1025.0 | 1444.0 | 10.1 | 4.137 | - / - / baseline | 00249-1..3 |
| tcp | echo | - | (1, 4, 16) | 72095.5 | 13.621 | 0.978 | 770.0 | 1389.0 | 9.5 | 4.725 | - / - / baseline | 00252-1..3 |
| tcp | echo | - | (1, 8, 16) | **73370.7** | 13.426 | 0.984 | 1752.0 | 2361.0 | 10.2 | 4.808 | - / - / baseline | 00253-1..3 |

## gRPC 64 B

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 147724.5 | 6.715 | 0.990 | 1143.0 | 2.4x | 0.3x | 243% |
| read-ring | shared-fd | 132996.5 | 7.474 | 0.994 | 9439.0 | 2.2x | 0.4x | 219% |
| credit-ring | shared-fd | 144168.2 | 6.860 | 0.988 | 9047.0 | 2.4x | 0.1x | 238% |
| tcp | - | 60687.7 | 16.280 | 0.988 | 25439.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: rh2 (1, 2, 64) [00275-1..3]; read-ring shared-fd: rh2 (1, 4, 64) [00300-1..3]; credit-ring shared-fd: rh2 (1, 8, 64) [00325-1..3]; tcp -: tcp (1, 4, 64) [00348-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | rh2 | shared-fd | (1, 2, 64) | **147724.5** | 6.715 | 0.990 | 860.0 | 1143.0 | 61.0 | 0.076 | 2.4x / 0.3x / 245% | 00275-1..3 |
| send-recv | rh2 | shared-fd | (1, 4, 64) | 142690.2 | 6.952 | 0.992 | 1703.0 | 5723.0 | 105.2 | 0.073 | 2.3x / 0.2x / 235% | 00276-1..3 |
| read-ring | rh2 | shared-fd | (1, 2, 64) | 131297.0 | 7.434 | 0.976 | 947.0 | 1564.0 | 37.7 | 0.067 | 2.2x / 0.5x / 218% | 00299-1..3 |
| read-ring | rh2 | shared-fd | (1, 4, 64) | **132996.5** | 7.474 | 0.994 | 1753.0 | 9439.0 | 58.4 | 0.068 | 2.2x / 0.4x / 219% | 00300-1..3 |
| credit-ring | rh2 | shared-fd | (1, 8, 32) | 138161.8 | 7.194 | 0.994 | 1814.0 | 3179.0 | 56.6 | 0.071 | 2.5x / 0.1x / 252% | 00321-1..3 |
| credit-ring | rh2 | shared-fd | (1, 8, 64) | **144168.2** | 6.860 | 0.988 | 3231.0 | 9047.0 | 95.6 | 0.074 | 2.4x / 0.1x / 244% | 00325-1..3 |
| tcp | tcp | - | (1, 8, 32) | 54813.8 | 18.043 | 0.989 | 3259.0 | 29599.0 | 54.6 | 0.028 | - / - / baseline | 00345-1..3 |
| tcp | tcp | - | (1, 2, 64) | 60276.8 | 16.341 | 0.985 | 2087.0 | 3347.0 | 34.8 | 0.031 | - / - / baseline | 00347-1..3 |
| tcp | tcp | - | (1, 4, 64) | **60687.7** | 16.280 | 0.988 | 3079.0 | 25439.0 | 54.4 | 0.031 | - / - / baseline | 00348-1..3 |
| tcp | tcp | - | (1, 8, 64) | 58969.8 | 16.805 | 0.991 | 3099.0 | 75391.0 | 93.7 | 0.030 | - / - / baseline | 00349-1..3 |

## gRPC CPU and memory (fixed configuration)

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 2898.8 | 26.908 | 0.078 | 444.0 | 0.9x | 1.1x | 108% |
| read-ring | shared-fd | 3223.7 | 27.918 | 0.090 | 323.0 | 0.8x | 0.8x | 120% |
| credit-ring | shared-fd | 2427.0 | 36.671 | 0.089 | 425.0 | 0.6x | 1.1x | 90% |
| tcp | - | 2696.2 | 23.366 | 0.063 | 387.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: rh2 (1, 1, 1) [00254-1]; read-ring shared-fd: rh2 (1, 1, 1) [00278-1]; credit-ring shared-fd: rh2 (1, 1, 1) [00302-1]; tcp -: tcp (1, 1, 1) [00326-1]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | rh2 | shared-fd | (1, 1, 1) | **2898.8** | 26.908 | 0.078 | 342.0 | 444.0 | 17.7 | 0.001 | 0.9x / 1.1x / 108% | 00254-1 |
| read-ring | rh2 | shared-fd | (1, 1, 1) | **3223.7** | 27.918 | 0.090 | 308.0 | 323.0 | 17.2 | 0.002 | 0.8x / 0.8x / 120% | 00278-1 |
| credit-ring | rh2 | shared-fd | (1, 1, 1) | **2427.0** | 36.671 | 0.089 | 411.0 | 425.0 | 16.8 | 0.001 | 0.6x / 1.1x / 90% | 00302-1 |
| tcp | tcp | - | (1, 1, 1) | **2696.2** | 23.366 | 0.063 | 369.0 | 387.0 | 15.1 | 0.001 | - / - / baseline | 00326-1 |

## gRPC 8 KiB

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 36146.5 | 25.065 | 0.885 | 1126.0 | 2.3x | 0.4x | 208% |
| read-ring | shared-fd | 49453.5 | 19.801 | 0.980 | 1250.0 | 2.9x | 0.4x | 285% |
| credit-ring | shared-fd | 30095.8 | 27.712 | 0.834 | 1648.0 | 2.1x | 0.6x | 174% |
| tcp | - | 17336.9 | 56.815 | 0.987 | 2855.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: rh2 (1, 8, 4) [00361-1..3]; read-ring shared-fd: rh2 (1, 8, 4) [00373-1..3]; credit-ring shared-fd: rh2 (1, 8, 4) [00385-1..3]; tcp -: tcp (1, 8, 4) [00397-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | rh2 | shared-fd | (1, 8, 2) | 20876.3 | 33.052 | 0.690 | 755.0 | 1097.0 | 27.8 | 1.368 | 1.9x / 0.7x / 132% | 00357-1..3 |
| send-recv | rh2 | shared-fd | (1, 8, 4) | **36146.5** | 25.065 | 0.885 | 800.0 | 1126.0 | 31.4 | 2.369 | 2.3x / 0.4x / 208% | 00361-1..3 |
| read-ring | rh2 | shared-fd | (1, 8, 2) | 34739.7 | 25.389 | 0.882 | 429.0 | 814.0 | 25.3 | 2.277 | 2.5x / 0.5x / 219% | 00369-1..3 |
| read-ring | rh2 | shared-fd | (1, 8, 4) | **49453.5** | 19.801 | 0.980 | 576.0 | 1250.0 | 28.3 | 3.241 | 2.9x / 0.4x / 285% | 00373-1..3 |
| credit-ring | rh2 | shared-fd | (1, 8, 2) | 23089.9 | 33.931 | 0.779 | 666.0 | 1099.0 | 21.7 | 1.513 | 1.8x / 0.7x / 146% | 00381-1..3 |
| credit-ring | rh2 | shared-fd | (1, 8, 4) | **30095.8** | 27.712 | 0.834 | 1011.0 | 1648.0 | 24.6 | 1.972 | 2.1x / 0.6x / 174% | 00385-1..3 |
| tcp | tcp | - | (1, 8, 2) | 15861.5 | 62.604 | 0.991 | 1010.0 | 1494.0 | 18.5 | 1.039 | - / - / baseline | 00393-1..3 |
| tcp | tcp | - | (1, 4, 4) | 16644.0 | 58.688 | 0.980 | 944.0 | 1519.0 | 18.1 | 1.091 | - / - / baseline | 00396-1..3 |
| tcp | tcp | - | (1, 8, 4) | **17336.9** | 56.815 | 0.987 | 1820.0 | 2855.0 | 21.2 | 1.136 | - / - / baseline | 00397-1..3 |

## HTTP/1.1 64 B

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 181022.5 | 5.486 | 0.991 | 441.0 | 2.8x | 0.3x | 283% |
| read-ring | shared-fd | 175987.7 | 5.652 | 0.993 | 465.0 | 2.7x | 0.3x | 275% |
| credit-ring | shared-fd | 155564.0 | 6.396 | 0.995 | 513.0 | 2.4x | 0.4x | 243% |
| tcp | - | 64040.0 | 15.493 | 0.993 | 629.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: rh1 (1, 64, 1) [00404-1..3]; read-ring shared-fd: rh1 (1, 64, 1) [00411-1..3]; credit-ring shared-fd: rh1 (1, 64, 1) [00418-1..3]; tcp -: tcp1 (1, 32, 1) [00424-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | rh1 | shared-fd | (1, 32, 1) | 95795.7 | 8.393 | 0.804 | 336.0 | 394.0 | 50.4 | 0.049 | 1.8x / 0.6x / 150% | 00403-1..3 |
| send-recv | rh1 | shared-fd | (1, 64, 1) | **181022.5** | 5.486 | 0.991 | 356.0 | 441.0 | 84.3 | 0.093 | 2.8x / 0.3x / 283% | 00404-1..3 |
| read-ring | rh1 | shared-fd | (1, 32, 1) | 96010.6 | 8.707 | 0.836 | 331.0 | 414.0 | 36.5 | 0.049 | 1.8x / 0.7x / 150% | 00410-1..3 |
| read-ring | rh1 | shared-fd | (1, 64, 1) | **175987.7** | 5.652 | 0.993 | 363.0 | 465.0 | 57.5 | 0.090 | 2.7x / 0.3x / 275% | 00411-1..3 |
| credit-ring | rh1 | shared-fd | (1, 32, 1) | 94318.1 | 9.521 | 0.891 | 341.0 | 419.0 | 27.2 | 0.048 | 1.6x / 0.7x / 147% | 00417-1..3 |
| credit-ring | rh1 | shared-fd | (1, 64, 1) | **155564.0** | 6.396 | 0.995 | 407.0 | 513.0 | 38.1 | 0.080 | 2.4x / 0.4x / 243% | 00418-1..3 |
| tcp | tcp1 | - | (1, 32, 1) | **64040.0** | 15.493 | 0.993 | 503.0 | 629.0 | 21.4 | 0.033 | - / - / baseline | 00424-1..3 |
| tcp | tcp1 | - | (1, 64, 1) | 63918.4 | 15.485 | 0.989 | 1012.0 | 1352.0 | 28.0 | 0.033 | - / - / baseline | 00425-1..3 |

## HTTP/1.1 8 KiB

| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| send-recv | shared-fd | 148273.3 | 6.684 | 0.991 | 568.0 | 4.5x | 0.2x | 448% |
| read-ring | shared-fd | 131110.4 | 7.565 | 0.995 | 642.0 | 3.9x | 0.2x | 396% |
| credit-ring | shared-fd | 116706.0 | 8.534 | 0.995 | 736.0 | 3.5x | 0.3x | 353% |
| tcp | - | 33101.4 | 29.834 | 0.987 | 2595.0 | - | - | baseline |

Configs (threads, connections, in-flight): send-recv shared-fd: rh1 (1, 64, 1) [00432-1..3]; read-ring shared-fd: rh1 (1, 64, 1) [00439-1..3]; credit-ring shared-fd: rh1 (1, 64, 1) [00446-1..3]; tcp -: tcp1 (1, 64, 1) [00453-1..3]

| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| send-recv | rh1 | shared-fd | (1, 32, 1) | 87889.3 | 9.649 | 0.848 | 362.0 | 454.0 | 51.1 | 5.760 | 3.1x / 0.3x / 266% | 00431-1..3 |
| send-recv | rh1 | shared-fd | (1, 64, 1) | **148273.3** | 6.684 | 0.991 | 426.0 | 568.0 | 86.0 | 9.717 | 4.5x / 0.2x / 448% | 00432-1..3 |
| read-ring | rh1 | shared-fd | (1, 32, 1) | 85355.2 | 10.439 | 0.891 | 370.0 | 498.0 | 36.7 | 5.594 | 2.9x / 0.4x / 258% | 00438-1..3 |
| read-ring | rh1 | shared-fd | (1, 64, 1) | **131110.4** | 7.565 | 0.995 | 483.0 | 642.0 | 54.8 | 8.592 | 3.9x / 0.2x / 396% | 00439-1..3 |
| credit-ring | rh1 | shared-fd | (1, 32, 1) | 85065.0 | 11.297 | 0.961 | 375.0 | 471.0 | 29.2 | 5.575 | 2.6x / 0.3x / 257% | 00445-1..3 |
| credit-ring | rh1 | shared-fd | (1, 64, 1) | **116706.0** | 8.534 | 0.995 | 547.0 | 736.0 | 41.8 | 7.648 | 3.5x / 0.3x / 353% | 00446-1..3 |
| tcp | tcp1 | - | (1, 32, 1) | 33035.2 | 29.786 | 0.984 | 991.0 | 1356.0 | 22.2 | 2.165 | - / - / baseline | 00452-1..3 |
| tcp | tcp1 | - | (1, 64, 1) | **33101.4** | 29.834 | 0.987 | 1967.0 | 2595.0 | 29.6 | 2.169 | - / - / baseline | 00453-1..3 |
