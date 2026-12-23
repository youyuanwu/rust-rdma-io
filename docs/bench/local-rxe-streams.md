# Local RXE: stream performance and CPU cost

[Performance roadmap](../design/rdma-io-v3/performance.md) | [Run locally](https://github.com/youyuanwu/net-bench) | [Earlier v1 vs v3 results](#results)

## rsocket blocking handoffs

**2026-12-22 UTC, temporary release builds from `3abbcd7`.** The blocking
driver hands an empty read to a separate `rpoll` thread immediately. Under
load, letting the application task retry first recovered most or all of
busy-poll throughput for small messages. **This is a hybrid polling
experiment, not a change to the blocking default.** It can occupy a core
under load, and larger messages showed worse tail latency.

Both endpoints used the [private librdmacm 66.0 setup](../design/rsocket/README.md#connection-scaling-and-blocking-overhead)
with system libibverbs and RXE. One Tokio worker per endpoint; the entire
server was pinned to CPU 4 and client to CPU 6. Consequently each blocking
poller competed with its worker on the **same logical CPU**. This does not
measure a poller with a dedicated core or address the v50 shutdown stall.

### Where blocking time goes

Separate instrumented 64 B, depth-four runs counted the entire connection,
including warmup. At one connection the client handed off roughly once
per four echoes, wrote the control eventfd once per handoff, and called
`rpoll` twice per handoff. About half the calls returned without a ready
socket. After waking the reader, the poller could immediately start another
scan before the worker could run. Even with no stream to check, native
[`rpoll`](https://github.com/linux-rdma/rdma-core/blob/v66.0/librdmacm/rsocket.c#L3384-L3400)
checks the control fd during its initial spin. Yielding the polling thread
after waking tasks raised single-connection throughput by 20%, but at 16
connections p99 increased from 616 to 731 us.

At 16 connections the existing eventfd coalescing reduced client control
writes to 53 per 1,000 echoes, but there were still 248 read handoffs and
230 `rpoll` calls. Allowing just **four** worker retries cut these to 13
writes, 24 handoffs and 29 calls. Client poller CPU from Linux `schedstat`
fell from 2.92 to 0.46 us/echo. In separate one-sided trials, four retries
on the client alone delivered 249,819 echoes/s, server alone 152,858,
neither 152,902. The handoff cost is not just the eventfd write.

### Retry before registering

On a connected stream read returning `WouldBlock`, the prototype dropped
the socket lock, self-woke the task and returned `Pending` up to 512 times
before using the normal registration and blocking path. Successful reads
reset the budget. It did not spin inside one poll, change native polling
settings, race an active snapshot or retry accept, connect or write this way.
The budget counts attempts, **not microseconds**.

Standalone builds without diagnostic counters. Each cell shows **stock
blocking / 512 retries / stock busy-poll**, medians of three shuffled
passes (1 s warmup, 3 s measured). CPU is client process time including
the poller per completed echo. Depth is per connection.

| Payload B | Connections | Depth | Echoes/s | CPU us/op | p99 us |
|---:|---:|---:|---:|---:|---:|
| 64 | 1 | 1 | 11,117 / 42,164 / 37,347 | 54.871 / 23.638 / 26.776 | 119 / 33 / 41 |
| 64 | 1 | 4 | 42,055 / 173,607 / 142,932 | 16.962 / 5.751 / 6.996 | 130 / 41 / 47 |
| 64 | 4 | 4 | 122,470 / 321,194 / 312,320 | 7.848 / 3.103 / 3.191 | 232 / 145 / 103 |
| 64 | 16 | 4 | 152,557 / 341,413 / 340,359 | 6.555 / 2.919 / 2.917 | 620 / 463 / 444 |
| 64 | 16 | 1 | 70,089 / 191,585 / 189,840 | 14.220 / 5.150 / 5.197 | 370 / 258 / 231 |
| 8192 | 16 | 4 | 63,267 / 65,332 / 63,635 | 14.718 / 14.490 / 14.824 | 2,049 / 6,867 / 6,987 |

At 16 connections and depth four the median per-run maximum at 64 B rose
from 1,266 to 7,903 us despite better p99. A separate two-second series
at 1 KiB improved from 144,368 to 306,865.5 echoes/s, but a 50 us retry
deadline instead of 512 attempts gave only 153,421.5 and raised p99 from
640 to 1,875 us. A fixed deadline also counts time other tasks run.

### Idle and sparse traffic

With one pending read and a delayed peer on the same pinned runtime,
both blocking variants parked: median CPU was zero during the middle
300 ms of a 500 ms wait, versus one core for busy-poll. Median time from
starting the peer write until the reader task returned was 102 / 104 / 69 us
respectively (five trials, summed thread `schedstat` CPU). This excludes
the initial retry burst. At 1,000 total echoes/s over 16 connections the
server used about **three times** the CPU with 512 retries (0.381 vs
0.128 CPU seconds over the whole process including warmup and shutdown).

All 307 recorded echo runs across diagnostics, sweeps, confirmations and
paced tests completed without request errors or RXE RNR, retry or
out-of-sequence increments. Both standalone variants passed the async
rsocket tests and a delayed-reader probe. Before considering an opt-in
hybrid mode, test fairness with mixed hot and idle streams, large transfers,
unpinned workers and hardware. No retry setting is exposed by the library.

## Batching rsocket blocking signals on Tokio

**2026-12-22 UTC, temporary release builds from `3abbcd7`.** At 16
connections and depth four, yielding once before signaling the poller
improved throughput and client CPU/echo across all three payloads. Simply
moving the signal to a Tokio task did not. This was **event-driven**, not
a periodic timer. All variants retained the blocking `rpoll` thread and
the existing eventfd coalescing.

The first data I/O `WouldBlock` in a batch notified the async driver
task. Further registrations joined the pending batch. The driver either
signaled immediately or called `tokio::task::yield_now()` once first.
The scan variants reserved new waiters for one local `rpoll(0)` under
the same per-socket exclusion as the blocking poller, woke ready tasks
and signaled only for remaining waiters. Listener, connect, shutdown,
deregistration and conflicting snapshot access still signaled directly.

**64 B screen, 16 connections, depth four.** Same private librdmacm 66.0
and CPU placement as [the handoff study](#rsocket-blocking-handoffs).
Throughput, client CPU and p99 are medians of three shuffled runs (1 s
warmup, 2 s measured). Eventfd writes and blocking `rpoll` calls are
client counts per 1,000 echoes from separate instrumented runs including
warmup. The immediate control in the diagnostic build was within 0.4%
of stock throughput with counters off.

| Signal strategy | Echoes/s | CPU us/op | p99 us | Eventfd writes | Blocking polls |
|---|---:|---:|---:|---:|---:|
| Current | 153,208.5 | 6.506 | 614 | 53.54 | 230.84 |
| Defer to task | 152,569.5 | 6.552 | 610 | 52.76 | 234.02 |
| Defer + yield | 191,045.5 | 5.234 | 511 | 17.91 | 178.87 |
| Defer + scan | 148,179 | 6.747 | 628 | 54.15 | 236.11 |
| Defer + yield + scan | 197,787 | 5.034 | 495 | 20.26 | 165.86 |

Without yielding, the task ran about once per registration. With a yield,
249 client registrations took just 19.4 batches per 1,000 echoes. The
local scan found 0.4% of client interests ready without yielding and 19.5%
with a yield. At one connection there was almost nothing to batch.

**Confirmation.** Four shuffled repeats with 1 s warmup and 4 s measured.
Each cell is **stock / standalone yield-only build / yield + scan**.
No diagnostic counters or repeated worker-side retries were enabled.

| Payload B | Connections | Depth | Echoes/s | Client CPU us/op | p99 us |
|---:|---:|---:|---:|---:|---:|
| 64 | 16 | 4 | 154,127 / 192,566 / 197,828 | 6.472 / 5.187 / 5.040 | 610.5 / 502 / 495.5 |
| 1024 | 16 | 4 | 144,472 / 168,316 / 172,862 | 6.913 / 5.904 / 5.751 | 635 / 589 / 591 |
| 8192 | 16 | 4 | 62,328 / 68,583 / 70,083 | 14.560 / 13.134 / 12.948 | 2,294 / 2,181 / 2,968 |

Yield alone gained 24.9%, 16.5% and 10.0% respectively. Adding the scan
raised 8 KiB p99 by 29.4% over stock. At 64 B, yield alone changed
throughput by -2.6% at one connection, +1.7% at four and -1.1% at 16
connections with depth one. The benefit depended on concurrent work.

At 1,000 total echoes/s over 16 connections (64 B, depth four, four
10 s measurements), yield alone changed p99 from 2,127 to 2,114 us but
increased client CPU from 22.5 to 27.5 us/echo (2.25% to 2.75% of a core).
Server process CPU including warmup and shutdown rose from 0.308 to
0.350 seconds. With no traffic, all variants parked: zero median CPU in
the middle 300 ms of a 500 ms pending read, five trials each.

All 198 echo runs (10 counter, 108 screening and 80 confirmation runs)
completed without request errors or RXE RNR, retry or out-of-sequence
increments. The variants passed the async rsocket tests. The
[blocking driver](../design/rsocket/README.md#tokio-driver-and-polling-modes)
now uses yield alone, not the local scan. Here and in the earlier
handoff experiments, **stock** means the pre-batching driver at `3abbcd7`.
Include sparse traffic and different worker placements in future comparisons.

**Implementation check, 2026-12-22 UTC.** The integrated driver vs stock
at 16 connections and depth four, same RXE setup. Four alternating pairs
per payload (1 s warmup, 3 s measured); medians are **stock / yield**.

| Payload B | Echoes/s | Client CPU us/op | p99 us |
|---:|---:|---:|---:|
| 64 | 154,066 / 193,051 | 6.483 / 5.179 | 612 / 503.5 |
| 1024 | 143,967 / 169,606 | 6.946 / 5.855 | 645 / 581 |
| 8192 | 63,004 / 67,871 | 14.496 / 13.238 | 2,230 / 2,391 |

Unlike the prototype comparison, 8 KiB p99 increased. Six longer pairs
(7 s measured) confirmed the trade-off: throughput rose 8.2% and CPU/echo
fell 8.4%, but p99 rose from 2,178 to 2,260 us and the median run maximum
from 8,867 to 12,131 us. All 36 runs completed without request errors or
RXE RNR, retry or out-of-sequence increments.

### Yield-batched blocking vs busy-poll

**2026-12-22 UTC, same release binary and RXE placement as the implementation
check.** Each cell is **blocking / busy-poll** at depth four per connection,
median of four alternating pairs with 1 s warmup. The small payloads ran
for 3 s. The 8 KiB row uses a 7 s follow-up to check the crossover seen
in the initial 3 s runs. Client CPU includes all threads.

| Payload B | Connections | Echoes/s | Client CPU us/op | p50 us | p99 us |
|---:|---:|---:|---:|---:|---:|
| 64 | 1 | 42,849 / 146,865 | 15.678 / 6.821 | 89.5 / 23.5 | 130 / 46.5 |
| 64 | 4 | 124,952 / 314,485 | 7.849 / 3.159 | 121 / 45 | 217.5 / 97.5 |
| 64 | 16 | 191,179 / 338,433 | 5.205 / 2.930 | 325.5 / 173 | 516.5 / 424.5 |
| 1024 | 16 | 167,849 / 317,143 | 5.938 / 3.124 | 369 / 183.5 | 590.5 / 540.5 |
| 8192 | 16 | 67,770 / 64,126 | 13.282 / 14.802 | 874 / 733 | 2,259 / 6,719 |

Busy-poll won on small-message throughput and p99, but not every tail
metric: at 16 connections and 64 B the median per-run maximum rose from
1,578.5 to 10,727 us. At 8 KiB blocking delivered 5.7% more throughput
and cut p99 by 66%, despite a higher p50.

At **1,000 total echoes/s** (64 B, 16 connections, four pairs, 6 s
measured), both hit the target. Server process CPU over each run including
warmup and shutdown was 0.231 / 7.096 seconds. The server keeps a read
pending between requests; the paced client can park when it has no replies
outstanding. Client CPU alone (25.8 / 15.8 us per echo) misses that cost.
All 56 runs completed without request errors or RXE counter increments.

## rsocket repoll and blocking thread placement

**2026-12-22 UTC, `3abbcd7`, same private librdmacm 66.0 and RXE setup
as [the handoff study](#rsocket-blocking-handoffs).** Neither experiment
used worker retries. `repoll` did not remove the blocking thread, and
moving the existing poller to another CPU had workload-dependent costs.

### Does repoll replace the blocking driver?

No. Ubuntu's installed librdmacm 50 lacks the `repoll` symbols. In v66,
[`repoll_create`](https://github.com/linux-rdma/rdma-core/blob/v66.0/librdmacm/rsocket.c#L5006-L5056)
returns a pipe descriptor and starts a monitor thread. The pipe identifies
the poll set; it does not signal socket readiness. In three RXE trials, a
peer sent 64 B after 25 ms. Kernel `epoll_wait` on the registered `repoll`
handle timed out at 150 ms, while `repoll_wait(..., 0)` immediately reported
the readable stream. Wrapping that handle in Tokio `AsyncFd` would not work.

[`repoll_wait`](https://github.com/linux-rdma/rdma-core/blob/v66.0/librdmacm/rsocket.c#L5291-L5360)
first calls `rpoll(..., 0)`. If nothing is ready, a blocking caller sleeps
on a condition variable. The [monitor](https://github.com/linux-rdma/rdma-core/blob/v66.0/librdmacm/rsocket.c#L4908-L4968)
calls `rpoll(..., -1)` and wakes the caller to scan again. This adds a
handoff even when the socket set never changes.

To isolate that cost, two native processes exchanged checked 64 B messages
on one connection, depth one. Each tried `rrecv(MSG_DONTWAIT)` and waited
only on `EAGAIN`. With one fixed registration, median mean RTT rose from
43.0 to 82.2 us, p99 from 75.8 to 110.9 us and client CPU from 28.9 to
51.0 us/echo (`rpoll` vs `repoll`, six alternating pairs, 1,000 warmup
and 12,000 measured exchanges per trial). Two preliminary readiness probes
with simultaneous half-close timed out during teardown. The reported
trials used ordered client-first half-close; the cause was not isolated.

### Tokio blocking comparison

A temporary adapter kept the original waiter, eventfd and snapshot
ownership rules. It retained registrations across waits, applying only
interest changes and removing all entries before `rclose`. Both endpoints
used the same binary with either backend. The worker and polling threads
shared one logical CPU per endpoint. Cells show **rpoll / repoll** medians
of four alternating passes, 1 s warmup and 3 s measured.

| Payload B | Connections | Depth | Echoes/s | Client CPU us/op | p99 us |
|---:|---:|---:|---:|---:|---:|
| 64 | 1 | 1 | 11,127 / 10,325 | 49.837 / 70.560 | 119.5 / 134.5 |
| 64 | 1 | 4 | 42,381 / 38,709 | 16.361 / 21.442 | 130 / 154 |
| 64 | 4 | 4 | 122,330 / 117,078 | 7.848 / 8.513 | 232.5 / 210 |
| 64 | 16 | 4 | 151,781 / 139,456 | 6.558 / 7.183 | 622.5 / 669.5 |
| 8192 | 16 | 4 | 62,511 / 58,170 | 14.636 / 16.285 | 2,257 / 2,213 |

At 16 connections and 64 B, the client made 4.36 registration changes
per wait despite retaining unchanged entries. Each successful
[`repoll_ctl`](https://github.com/linux-rdma/rdma-core/blob/v66.0/librdmacm/rsocket.c#L5197-L5228)
signals the monitor's eventfd. The unmodified blocking control delivered
153,489 echoes/s. Keep `rpoll`: the replacement lost throughput and used
more CPU at every tested load.

### Moving just the rpoll thread

A separate experiment kept the workers on CPUs 4 and 6 and pinned their
blocking pollers to **the same logical CPUs / SMT siblings (5, 7) / other
physical cores (0, 2)**. Depth four, same repeat schedule. The latter two
cases have a larger logical CPU budget, not a faster single-worker baseline.

| Payload B | Connections | Echoes/s | Client CPU us/op | p99 us |
|---:|---:|---:|---:|---:|
| 64 | 1 | 41,847 / 45,013 / 41,638 | 17.030 / 18.937 / 18.973 | 130 / 120.5 / 126.5 |
| 64 | 4 | 122,446 / 218,297 / 183,211 | 7.819 / 7.436 / 8.233 | 232.5 / 181 / 196.5 |
| 64 | 16 | 153,194 / 287,068 / 254,684 | 6.539 / 6.017 / 6.479 | 622.5 / 670 / 689 |
| 8192 | 16 | 62,823 / 57,397 / 56,324 | 14.523 / 16.377 / 15.298 | 2,218 / 2,113 / 2,164 |

At 16 connections and 64 B, sibling placement gained 87% throughput
and cut CPU/echo by 8%, but client CPU consumption rose from about 1.00
to 1.73 logical CPUs. P99 rose 7.6% and the median run maximum rose from
1,392 to 11,127 us. At 8 KiB throughput fell 8.6%. Do not hard-code
affinity in the library. All 44 adapter and 48 placement trials finished
without request errors or RXE RNR, retry or out-of-sequence increments.

## Remote credit WRITEs with local refresh

**2026-12-22 UTC, temporary release builds from `4fd5817`.** Replacing
credit notifications with a plain WRITE removed the corresponding receive
completion and repost, but **did not reliably improve throughput**. It also
removed the wakeup a parked writer needs. Keep `SEND_WITH_IMM`.

The receiver still returned cumulative released-record counts after
consumption and repost, coalescing updates behind one outstanding WR.
Instead of a payload-free SEND, it wrote four bytes to an aligned suffix
outside the peer's logical payload ring, using the ring's remote-write
registration. The finish word stayed remote-read-only. This experimental
token was incompatible with stock peers. The sender sampled the local
word under a registration hold only when out of record credits or bytes,
then validated the wrapping delta against its outstanding records. The
probe assumed coherent, untorn four-byte external stores; these RXE runs
do not establish that guarantee on hardware.

### How often did the sender wait?

With 16 connections, shared FD, 64 B, depth four and the benchmark's
seven-credit window, the original protocol posted **0.387 credit SENDs
per echo on the server and 0.282 on the client**. Each returned an average
of 2.58 and 1.60 records respectively. Client credit waits occurred 2.90
times per 100 successful data WRITEs and averaged 105 us. With remote
publication, 92.5% of first client checks found capacity immediately;
waits fell to 1.99 per 100 WRITEs and averaged 93 us. At depth 16, only
41.8% of first checks succeeded.

These are separate diagnostic runs including warmup. A wait starts on
the first blocked write poll and ends on the first retry with capacity.
It includes scheduling delay; repeated polls are not separate waits.
Echo counts use total client bytes written divided by payload size.

### Progress and performance

The first prototype rescheduled the writer after every failed check
(`retry`). The second added a 1 ms Tokio timer after 16 unsuccessful
retries (`timer`). With a deliberately stalled reader, retry consumed
**99.8% of one core**. The timer saved CPU but delayed progress:

| Method | Worker CPU while blocked | Median time from releasing space to writer return |
|---|---:|---:|
| Credit SEND | 0.03% | 113 us |
| WRITE + retry | 99.8% | 61 us |
| WRITE + timer | 0.60% | 2,161 us |

This stall check used five trials per method on one pinned `current_thread`
runtime, shared FD and the library's four-credit window. Both peers shared
the worker. After four writes and a flush, a fifth write waited while the
reader paused for 250 ms. CPU is worker execution time from Linux
`schedstat` divided by elapsed time, not the client CPU/op metric below.

The throughput runs used `rxe0/1`, Ubuntu rdma-core 50, one pinned Tokio
worker per endpoint (server CPU 4, client CPU 6) and depth per connection.
The table shows **SEND / retry / timer** medians on shared FD, window seven,
four alternating passes, 1 s warmup and 4 s measured, counters disabled.
Each row compares the three paths in the same binary.

| Connections | Depth | Payload B | Echoes/s | Client CPU us/op | p99 us |
|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 64 | 73,462 / 70,767 / 70,070 | 11.395 / 11.405 / 11.429 | 97 / 98.5 / 99 |
| 16 | 4 | 64 | 224,672 / 225,084 / 228,234 | 4.412 / 4.398 / 4.354 | 566.5 / 558 / 549 |
| 16 | 16 | 64 | 250,096 / 254,048 / 254,774 | 3.955 / 3.922 / 3.905 | 710.5 / 800.5 / 1,496 |
| 16 | 4 | 8192 | 70,077 / 68,599 / 70,464 | 8.659 / 10.019 / 8.444 | 1,808 / 2,080 / 1,815.5 |

An initial two-second sweep suggested +3.1% for retry at 16 connections,
depth four and 64 B (+3.6% busy-poll). After adding the timer variant,
the longer shared-FD comparison showed only +0.2% for retry and +1.6% for
timer. Unmodified credit-ring delivered 225,090 echoes/s in that comparison.
At depth 16 the timer more than doubled p99. All 140 echo runs (16 diagnostics,
72 initial and 52 longer) completed without request errors or RXE RNR,
retry or out-of-sequence increments. The prototypes are not benchmark modes.

## Inline WRITEs after coalescing

**2026-12-22 UTC, temporary release build from `4fd5817`.** On RXE, setting
`IBV_SEND_INLINE` on small ring WRITEs did **not** reproduce the earlier
read-ring speedup at 16 connections. The probe still gathered payloads into
registered storage and kept signaled completions. It did not test posting
directly from caller memory or the PCIe DMA savings possible on hardware.

Both endpoints used `rxe0/1`, Ubuntu rdma-core 50, Rust 1.100.1 and one
pinned Tokio worker each (server CPU 4, client CPU 6). The local stream-echo
runner used depth four, a 4 KiB WRITE limit and the usual ring settings
(credit window seven). The probe requested inline space at QP creation,
checked the grant and inlined only nonempty `WRITE_WITH_IMM` payloads at or
below the threshold. RXE granted 16 B for a zero request and exactly 64,
128, 256 or 512 B when requested. A separate read-ring-sized RC QP accepted
512 B and rejected 513 B. These limits are not portable.

**64 B confirmation.** Medians of four repeats, reversing the order on
alternate passes, with 1 s warmup and 4 s measured. Each row compares the
same binary with inline disabled (zero request) vs enabled (requested size
equals threshold). CPU is client microseconds per completed echo.

| Ring | Mode | Connections | Inline B | Echoes/s off / on | Change | CPU us/op off / on | p99 us off / on |
|---|---|---:|---:|---:|---:|---:|---:|
| Read | Shared FD | 16 | 64 | 278,849 / 277,625 | -0.4% | 3.546 / 3.557 | 366 / 366.5 |
| Read | Shared FD | 16 | 256 | 278,849 / 275,300 | -1.3% | 3.546 / 3.596 | 366 / 360.5 |
| Read | Shared FD | 16 | 512 | 278,849 / 268,207 | -3.8% | 3.546 / 3.691 | 366 / 366.5 |
| Read | Shared FD | 1 | 256 | 64,423 / 65,307 | +1.4% | 10.145 / 9.858 | 96 / 95 |
| Read | Busy-poll | 16 | 256 | 277,149 / 273,290 | -1.4% | 3.599 / 3.659 | 388.5 / 380 |
| Credit | Shared FD | 16 | 256 | 224,726 / 229,568 | +2.2% | 4.408 / 4.323 | 564.5 / 563.5 |

At 16 connections with shared FD, unmodified binaries delivered 278,603
read-ring and 224,544 credit-ring echoes/s, both within 0.1% of the
disabled probe. Credit-ring improved in three of four pairs. The initial
three-repeat sweep (1 s warmup, 2 s measured) also tested 128 B through
1 KiB read-ring payloads at 16 connections. No threshold consistently won.

**Coverage and capacity.** Separate WR counts including warmup showed why
the payload size alone does not determine the threshold. At 64 B, shared
FD and 16 read-ring connections, 64 B covered all client WRITEs but only
41.6% of server WRITEs because replies coalesced. At 128 B server coverage
was 71.2%; at 256 and 512 B it was 100%. Neither endpoint inlined 1 KiB
payloads at 512 B.

Holding the posting threshold at 256 B, requesting 256 vs 512 B yielded
278,113 vs 267,268 echoes/s (five randomized passes, 1 s warmup, 3 s
measured). With inline **disabled**, those reservations yielded 278,813
vs 278,475 echoes/s, close to 278,518 with no request. The slowdown appeared
when using inline with the larger reservation, not from reserving it alone.
This does not isolate the provider's internal cost.

All 168 runs (87 sweep, 48 confirmation, 25 capacity controls and eight
counting runs) completed without request errors or RXE RNR, retry or
out-of-sequence increments. Keep inline off by default pending hardware
measurements. The probe switches are not production benchmark options.

## Shared FD with coalesced rings

**2026-12-21 UTC, [#109](https://github.com/youyuanwu/rust-rdma-io/pull/109)
working tree after `bb43408`, before changing the benchmark default.**
Local `rxe0/1`, Ubuntu rdma-core 50, one pinned Tokio worker per endpoint
(server CPU 4, client CPU 6). Both endpoints used the same release build.
At 64 B with depth four per connection, each cell gives **dedicated FD /
shared FD** medians of three alternating pairs (1 s warmup, 2 s measured).
CPU is client user plus system time per completed echo.

| Transport | Connections | Echoes/s | CPU us/op | p99 us |
|---|---:|---:|---:|---:|
| Read-ring | 1 | 62,874 / 62,521 | 10.254 / 10.157 | 99 / 99 |
| Read-ring | 4 | 167,646.5 / 238,174.5 | 5.897 / 4.073 | 231 / 126 |
| Read-ring | 16 | 217,066.5 / 274,739 | 4.573 / 3.567 | 777 / 421 |
| Credit-ring | 1 | 72,554 / 72,300 | 11.440 / 11.687 | 101 / 100 |
| Credit-ring | 4 | 146,034.5 / 187,366 | 6.704 / 5.230 | 311 / 183 |
| Credit-ring | 16 | 184,465.5 / 189,329 | 5.367 / 4.986 | 926 / 868 |
| SEND/RECV | 1 | 72,949 / 72,355.5 | 10.234 / 10.711 | 93 / 95 |
| SEND/RECV | 4 | 161,749 / 225,569 | 5.997 / 4.322 | 222 / 138 |
| SEND/RECV | 16 | 186,245.5 / 236,353.5 | 5.262 / 4.099 | 802 / 545 |

At 16 connections and depth **one**, read-ring throughput rose from
72,708 to 145,122.5 echoes/s. Its p99 fell from 440 to 194 us but the
median per-run maximum rose from 746 to 5,015 us. At **8 KiB**, depth four
and 16 connections, all three transports saved 15.6-22.7% client CPU/op
but gained only 0.6-4.0% throughput. All 90 runs completed without request
errors or RXE RNR, retry or out-of-sequence increments.

To reproduce the workloads (the runner groups rather than alternates repeats):

```sh
just bench-local device=rxe0 transport=read-ring,credit-ring,send-recv completion_mode=fd,shared-fd payload=64 connections=1,4,16 in_flight=4 repeats=3 warmup=1 duration=2
just bench-local device=rxe0 transport=read-ring,credit-ring,send-recv completion_mode=fd,shared-fd payload=64 connections=16 in_flight=1 repeats=3 warmup=1 duration=2
just bench-local device=rxe0 transport=read-ring,credit-ring,send-recv completion_mode=fd,shared-fd payload=8192 connections=16 in_flight=4 repeats=3 warmup=1 duration=2
```

## Read-ring vs rsocket client CPU

**2026-12-21 UTC, `bb43408`**, after read coalescing, **before** the
4 KiB default. Same CPU placement as above, [private librdmacm 66.0](../design/rsocket/README.md#connection-scaling-and-blocking-overhead),
system verbs and RXE. Both used busy polling, 16 connections and depth four.
These are illustrative `gprofng` clock profiles, one client run per cell
(1 s warmup, 5 s measured). Multiply each group's exclusive sample fraction
by measured client CPU/request. Values are approximate **us/request**;
inlining and symbol attribution affect the split.

| Client CPU | Read-ring 64 B | rsocket 64 B | Read-ring 1 KiB | rsocket 1 KiB |
|---|---:|---:|---:|---:|
| RXE provider and `write` syscall | 1.926 | 1.876 | 1.953 | 1.939 |
| v3 registry and tickets | 0.327 | - | 0.419 | - |
| v3 stream | 0.303 | - | 0.392 | - |
| Other v3 | 0.394 | - | 0.535 | - |
| Native rsocket and Rust adapter | - | 0.392 | - | 0.452 |
| Runtime, workload and other symbols | 0.932 | 0.727 | 1.183 | 0.909 |
| **Total** | **3.881** | **2.995** | **4.482** | **3.300** |

Provider cost was similar at these sizes. The difference was spread over
operation management, protocol progress and other work, not one expensive
call. These are not removable-cost estimates. At 1 KiB, the server could
combine reads but still split replies at 1,500 bytes. In four unprofiled
rotating repeats (1 s warmup, 3 s measured), raising just the server limit
to 4,096 increased throughput from 226,885 to 252,841 echoes/s; raising
only the client limit yielded 227,537. See the [WRITE limit sweep](../design/rdma-io-v3/ring-streams.md#read-ring-write-size).

## Read-ring optimization probes

**2026-12-21 UTC, temporary builds from `de7603c`.** Busy-poll 64 B echo,
16 connections, depth four, same pinned workers and system RDMA libraries.
Each change below is relative to its own instrumented control with all
switches off. Three repeats, 1 s warmup. Do not compare these rates with
the shared-FD table or add individual deltas.

| Change | Median echoes/s | vs control |
|---|---:|---:|
| First control, 2 s measured | 233,836 | - |
| Combine reads | 267,898 | +14.6% |
| Defer progress wake to WRITE completion | 238,191 | +1.9% |
| Inline eligible WRITEs from registered storage | 237,379.5 | +1.5% |
| Recycle operation cells | 236,508.5 | +1.1% |
| Notification-driven CM checks with periodic fallback | 230,833.5 | -1.3% |
| Revised control, 3 s measured | 232,836.7 | - |
| Batch RECV reposts | 234,515.7 | +0.7% |
| Group receive processing | 234,421.3 | +0.7% |
| Both receive changes | 234,053 | +0.5% |

At one connection, inline and deferred wake measured +3.2% and +1.6%
respectively against the first build's one-connection control. The first
repost/group prototype mishandled transient admission contention during
concurrent wrap. Its 24 affected samples were excluded, not treated as a
speedup. Only the corrected variants appear above. The [standalone
coalescing results](../design/rsocket/README.md#read-ring-receive-coalescing-vs-rsocket)
use the uninstrumented benchmark, not these switches.

## Results

### 2026-12-19 — Matched stream echo

**At eight requests in flight, v3 delivered 56% more SEND/RECV echoes and
37% more read-ring echoes per second than v1, using less client CPU per
request.** At depth one, v3 was faster but used more CPU. At depth 32,
v1 had a small throughput and tail-latency advantage.

This is a comparison of two APIs at the **same application load**, not a
transport scoreboard. RXE implements RDMA in software on the same host.
The kernel work measured here is not representative of hardware offload.
The [single-core MANA comparison](azure-mana-rocev2-small/archive/2026-12-19/stream-apis.md)
covers both the earlier build and a rerun after the receive sizing and FD
changes below. The v3 timeouts in that rerun did not occur on local RXE.

- **Date:** 2026-12-19 UTC
- **Environment:** One Linux x86-64 host, AMD EPYC 7763, 8 logical CPUs,
  kernel `7.0.0-1020-azure`, rdma-core `50.0-2ubuntu0.2`, Rust `1.100.1`.
  RXE `rxe0/1` on `eth0`, server pinned to CPU 4 and client to CPU 6
  (different physical cores).
- **Commit:** Recorded as `b990e50-dirty`, with the drain-first FD change
  subsequently committed as `e8d4090`.
- **Command:** See [reproduction and archives](#reproduction-and-archives).

Both endpoints used the same API, release binaries, one Tokio worker each,
one connection and 64-byte `stream-echo` requests without TLS. Depth is
requests in flight, not QP depth. SEND/RECV used 64 KiB slots. Rings used
1,500-byte messages, a read-ring pipeline of `max(16, 2 * depth)` or a
credit window of seven.

The [local runner](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md#local-rxe-stream-comparison)
reversed API order on alternate repeats. Each cell is the median of three
runs with 2 s warmup and 5 s measurement. Paired cells are **v1 / v3**.
CPU is client user plus system time per completed request, including the
v3 driver and protocol tasks. Latencies are medians of per-run percentiles.

| Transport | Depth | v1 req/s | v3 req/s | Change | CPU µs/op | p50 µs | p99 µs |
|---|---:|---:|---:|---:|---:|---:|---:|
| SEND/RECV | 1 | 15,547.2 | 17,321.0 | +11.4% | 21.869 / 30.945 | 58 / 48 | 85 / 88 |
| SEND/RECV | 4 | 51,933.4 | 76,434.8 | +47.2% | 9.397 / 10.632 | 73 / 45 | 109 / 93 |
| SEND/RECV | 8 | 110,705.4 | 172,204.0 | +55.6% | 6.615 / 5.691 | 67 / 40 | 100 / 79 |
| SEND/RECV | 16 | 195,609.4 | 215,195.6 | +10.0% | 5.188 / 4.639 | 77 / 69 | 111 / 109 |
| SEND/RECV | 32 | 234,305.4 | 226,033.8 | -3.5% | 4.384 / 4.406 | 132 / 137 | 166 / 189 |
| Read-ring | 1 | 15,305.6 | 17,021.8 | +11.2% | 21.008 / 31.724 | 56 / 48 | 84 / 88 |
| Read-ring | 4 | 61,455.2 | 78,412.0 | +27.6% | 8.798 / 10.534 | 60 / 44 | 95 / 93 |
| Read-ring | 8 | 122,969.4 | 168,187.4 | +36.8% | 6.270 / 5.831 | 62 / 41 | 96 / 83 |
| Read-ring | 16 | 219,174.8 | 213,447.4 | -2.6% | 4.550 / 4.638 | 68 / 68 | 107 / 115 |
| Read-ring | 32 | 231,334.4 | 216,890.8 | -6.2% | 4.291 / 4.580 | 133 / 140 | 176 / 208 |
| Credit-ring | 1 | 14,817.0 | 18,026.0 | +21.7% | 18.786 / 34.948 | 64 / 47 | 96 / 88 |
| Credit-ring | 4 | 6.6 | 87,205.4 | v1 stalled | n/r / 10.756 | 703,999 / 40 | 1,407,999 / 85 |

All 72 attempts completed with zero reported request errors. **Completion
did not mean uninterrupted progress:** each v1 credit-ring depth-four run
recorded 11 receiver-not-ready (RNR) errors and only 33–98 measured
replies. The CPU sampler recorded zero ticks, not evidence of zero cost.
No other run recorded an RNR error. Counters cover the entire RXE link,
including setup and warmup. These results do not establish the cause of
the earlier MANA gRPC timeouts.

## Where the CPU time went

On `e8d4090`, a separate 48-run sweep measured SEND/RECV and read-ring at
four depths with the same load and three repeats per API. The benchmark
reported total CPU over 5 s. A temporary observer sampled user and system
ticks from `/proc/<pid>/stat` for 4 s inside that window, normalizing by
the run's measured rate. The differences below are **v3 minus v1** in
client µs/op. Independent sample windows and medians mean the components
need not sum exactly to the difference in totals.

| Transport | Depth | v1 total | v3 total | User difference | Kernel difference |
|---|---:|---:|---:|---:|---:|
| SEND/RECV | 1 | 22.311 | 32.027 | +6.47 | +3.75 |
| SEND/RECV | 4 | 9.853 | 10.697 | +2.15 | -1.06 |
| SEND/RECV | 8 | 6.434 | 5.689 | +1.23 | -2.00 |
| SEND/RECV | 32 | 4.398 | 4.576 | +1.29 | -1.12 |
| Read-ring | 1 | 20.724 | 30.291 | +5.53 | +4.46 |
| Read-ring | 4 | 8.818 | 10.537 | +2.13 | -0.28 |
| Read-ring | 8 | 6.143 | 5.819 | +1.28 | -1.51 |
| Read-ring | 32 | 4.504 | 4.663 | +1.28 | -0.97 |

**Depth one: notification and scheduling costs.** Separate process-scoped
`perf stat` runs on read-ring counted about 2.09 / 3.91 `ioctl` calls,
1.96 / 3.71 `read` calls and 1.14 / 1.81 `epoll_wait` calls per reply
(v1 / v3). Sampled stacks linked the ioctls to `ibv_cmd_req_notify_cq`
and reads to `ibv_get_cq_event`. The [v1 stream](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/async_stream.rs)
generally reaps SEND completions on backpressure. The
[v3 driver](../../rdma-io/src/v3/driver.rs) handles both queues independently
of application demand. This can wake the driver for a local completion
before the reply arrives.

**Deeper pipelines: less kernel work, persistent userspace cost.** At
depth 32 the corresponding ioctl counts fell to 0.40 / 0.10 per reply.
The kernel savings offset most, but not all, of v3's extra userspace work.
Both transports showed about 1.3 µs/op more userspace time at depths 8 and
32. The common execution engine is a better first place to investigate
than the read-ring wire protocol.

In separate read-ring `perf record` runs, Tokio runtime and scheduling
accounted for about 26% of v3 userspace samples at depth one. At depth
32, submission, registry and ticket handling accounted for about 23%;
Tokio accounted for 16%. Direct libc allocator functions accounted for
under 2% at both depths. These are approximate shares of sampled instruction
pointers, not estimates of the savings from removing any one component.
They do not include all ownership costs such as reference counting.

## Changes and experiments

- **Receive headroom (`b990e50`).** With eight requests in flight, both
  peers could release eight slots and send again before the driver reposted
  them. In three short trials per setting, increasing only one peer from
  10 to 16 receive slots still produced 18 RNR errors. Increasing both
  raised median v3 throughput from 644 to 136,453 req/s with zero RNR
  errors. Depth-sized streams now use `max(8, 2 * depth)` receive slots
  and v3 requests queues matching its pools. This is headroom for echo,
  not flow control for arbitrary byte streams.
- **Drain before arming (`e8d4090`).** The [FD driver](../../rdma-io/src/v3/completion/fd.rs)
  polled both queues first. Only after an empty sweep did it arm both
  queues and immediately recheck them before parking. The recheck catches
  completions racing with arming. Compared with the previous v3 read-ring
  sweep at depth eight, throughput rose from 132,529 to 168,187 req/s and
  CPU fell from 7.395 to 5.831 µs/op. Tracking each queue's armed state
  separately did not consistently improve these single-connection results,
  but [proved necessary on MANA](#per-cq-notification-tracking).
- **Not retained.** Suppressing writer wakeups after successful writes
  gave no consistent benefit in 16 paired trials. In a separate runtime
  comparison, switching both processes from Tokio's one-worker multithread
  runtime to `current_thread` increased median v3 read-ring CPU/op by
  21% at depth one and 14% at depth four. Neither experiment changed the
  shipped runtime or protocol.

## Follow-up: operation costs and FD scheduling

**2026-12-19 UTC, `a3fee21`, same RXE host.** Neither bypassing the
ticket lock nor changing when the FD driver checks for more work gave
a consistent CPU improvement. The following probes were temporary.

### Operation bookkeeping

A release-mode test pinned to CPU 6 used real registered buffers and
synthetic successful completions. It timed the [registry](../../rdma-io/src/v3/registry.rs)
and [ticket](../../rdma-io/src/v3/submitted.rs) paths on one thread without
calling verbs, polling hardware or scheduling tasks. Each number is the
median of seven trials after warmup, with 320,000 operations per trial
in batches of 32. The WRITE used immediate data, and RECV used a
64-byte message.

| Stage | WRITE ns/op | RECV ns/op |
|---|---:|---:|
| Register operation and allocate cell | 56.9 | 51.5 |
| Confirm successful post | 26.1 | 24.7 |
| Poll pending ticket with a no-op waker | 8.4 | 8.4 |
| Dispatch completion | 27.8 | 27.2 |
| Collect ready ticket, excluding receipt release | 38.1 | 45.3 |
| Release receipt and return result capacity | 13.7 | 13.6 |
| **Whole operation, collected after dispatch** | **156.2** | **153.9** |

The last row is a separate end-to-end timing of the bookkeeping path,
not the sum of the rows above. It skips the pending poll and releases
the receipt normally. One WRITE and one RECV together cost about
0.31 µs in this test, of which isolated receipt releases cost about
0.03 µs. These are not savings estimates: the test excludes contention,
real wakeups, provider calls and the rest of the live stream path.

Trying `Arc::try_unwrap` before locking a completed cell increased the
whole-operation times to 172.2 and 164.2 ns. Inlining just the posting
resolution reduced its isolated time to about 16 ns but barely changed
the whole-operation times (153.3 and 154.4 ns). Neither result justifies
changing ownership, cancellation or result accounting.

### When to recheck the completion queues

Two independent experiments used the [local runner's](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/local.py)
v3 read-ring workload on CPUs 4 and 6. Each compared an unmodified release
build, an instrumented control and two variants. Four repeats per depth
rotated the order of the four builds/settings, with 1 s warmup and 3 s
measurement. All 128 attempts completed without RNR errors.

The table shows **change in median client CPU per reply** relative to
each experiment's own unmodified build. Positive means more CPU.

| Depth | Recheck immediately after one CQE | Recheck after any work | Defer arming one empty turn | Defer two empty turns |
|---|---:|---:|---:|---:|
| 1 | +2.0% | +11.3% | -0.1% | -0.5% |
| 4 | +4.3% | +18.9% | +2.4% | +1.7% |
| 8 | +4.4% | +25.5% | -0.5% | -1.7% |
| 32 | -1.1% | -3.3% | -2.7% | +1.3% |

The immediate variants ran one extra sweep-or-arm pass in the same driver
turn instead of yielding first. At depth one, rechecking after any work
reduced driver polls from about 3.7 to 2.0 per reply versus the instrumented
control, but throughput fell from 17,914 to 13,550 req/s versus stock.
The deferred variants self-woke after an empty sweep before returning to
the normal arm-and-recheck sequence. Their small gains varied by depth.
**Keep the existing drain-first policy.** Fewer driver polls alone are
not a reliable proxy for lower CPU cost.

### Registering ring completions earlier

The [ring writer](../../rdma-io/src/v3/stream/ring_io.rs) normally requests
a progress wake after posting. Progress polls the oldest WRITE ticket to
register its waker. Two temporary variants tested whether that scheduling
step accounts for the CPU gap:

- **First only:** request a wake only when the outstanding WRITE queue
  changes from empty to nonempty. Keep control and ledger-restoration
  wakeups independent.
- **Direct:** also register the last progress waker on that first ticket
  immediately after submission. Fall back to a wake if the ticket already
  completed or progress had not yet supplied a waker.

The counter below is **client progress polls with no data WRITE or receive
completion, per local WRITE**, including warmup. A poll can still perform
control work. The CPU columns compare the three instrumented versions,
not the earlier uninstrumented release numbers. Each value is a median of
four read-ring runs (1 s warmup, 3 s measurement, one connection).

| Depth | Normal polls | First only | Direct | Normal CPU µs/op | First only | Direct |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 1.000 | 1.000 | 0.001 | 31.152 | 30.515 | 29.279 |
| 4 | 0.626 | 0.194 | 0.001 | 10.714 | 10.475 | 10.821 |
| 8 | 0.565 | 0.029 | 0.001 | 5.844 | 5.791 | 5.836 |
| 32 | 0.473 | 0.003 | 0.001 | 4.694 | 4.689 | 4.656 |

Direct registration removed nearly all such polls, but the depth-one
CPU improvement shrank to 2% in eight longer paired repeats and only
four pairs improved. With four connections on one worker it saved about
1% at depths one and four. Registering credit SENDs immediately also
gave no consistent gain. With counters removed, the first-only variant
changed median CPU by -1.0% to +0.4% across 30 stock/candidate pairs
(read-ring depths 4, 8, 32; credit-ring depths 4, 8). Neither change was
retained. The number of wake requests is not the number of task switches.

### Client worker count

**Changing only the number of client workers had a much larger effect.**
These measurements used stock `a3fee21`, one connection, 64-byte stream
echo, depth four and a fixed one-worker server on CPU 2. The client
process could use CPUs 4 and 6 in both cases. Each cell is the median
of four runs with 1 s warmup and 4 s measurement. Paired values are
**one / two Tokio client workers**, not v1 / v3. The runner's usual
one-worker setup was overridden by a temporary harness.

| Transport | API | Client CPU µs/op | CPU change | req/s | Voluntary switches/reply |
|---|---|---:|---:|---:|---:|
| SEND/RECV | v1 | 9.337 / 9.491 | +1.6% | 52,447 / 52,150 | 0.477 / 0.472 |
| SEND/RECV | v3 | 10.520 / 18.107 | +72.1% | 76,984 / 65,403 | 0.194 / 0.716 |
| Read-ring | v1 | 8.651 / 8.704 | +0.6% | 61,196 / 61,239 | 0.341 / 0.338 |
| Read-ring | v3 | 10.451 / 17.362 | +66.1% | 78,463 / 63,285 | 0.177 / 0.725 |

Voluntary switches were sampled from client thread status over 3 s and
normalized by the measured rate. One RNR error occurred across the four
two-worker v3 SEND/RECV runs; none occurred in read-ring. Restricting
the one-worker read-ring client to CPU 6 alone made little difference
(10.544 µs/op on v3).

In separate process-scoped `perf stat` runs, v3 went from effectively
zero `futex` calls per reply with one worker to 0.54–0.55 with two.
Both v1 configurations stayed near zero. In a two-worker v3 read-ring
trace, over 99% of recorded futex stacks included `parking_lot` condition
variable waits or notifications. This points to worker parking and waking,
not primarily contention on the registry mutex. It does not establish
how much CPU time each wake costs. SEND/RECV has no separate ring progress
task, so changing ring wakeups alone cannot explain the shared penalty.

Treat the two-worker result as a runtime scheduling diagnostic, not the
v1/v3 baseline. Keep one pinned Tokio worker per endpoint for API comparisons.
The runner uses the multithread runtime with `--threads 1`; measure Tokio's
`current_thread` runtime separately rather than mixing the two in a series.

### One worker, four requests in flight

On `a3fee21` (2026-12-19 UTC), both endpoints used the original release
binaries, one worker each, server CPU 4 and client CPU 6. Only documentation
was dirty. The total request limit stayed at four while the number of
connections increased and the depth per connection decreased. All 36
attempts completed without request errors or RNR retries. Values are
medians of three runs per API (64 B, 2 s warmup, 5 s measurement).
Paired cells are **v1 / v3**.

| Transport | Connections × depth | v1 req/s | v3 req/s | Change | Client CPU µs/op | p99 µs |
|---|---:|---:|---:|---:|---:|---:|
| SEND/RECV | 1 × 4 | 51,861.6 | 76,437.2 | +47.4% | 9.550 / 10.800 | 111 / 92 |
| SEND/RECV | 2 × 2 | 68,635.2 | 64,676.6 | -5.8% | 12.094 / 13.761 | 93 / 108 |
| SEND/RECV | 4 × 1 | 64,527.2 | 52,129.8 | -19.2% | 14.116 / 18.531 | 99 / 135 |
| Read-ring | 1 × 4 | 61,168.0 | 75,637.4 | +23.7% | 8.926 / 10.676 | 94 / 95 |
| Read-ring | 2 × 2 | 60,322.2 | 64,116.6 | +6.3% | 10.546 / 13.881 | 100 / 109 |
| Read-ring | 4 × 1 | 64,277.2 | 52,860.0 | -17.8% | 13.718 / 18.350 | 101 / 131 |

V3 led at 1 × 4 but trailed on both transports at 4 × 1, without adding
workers. This comparison alone cannot separate the cost of servicing
more QPs from the loss of batching at smaller per-connection depths.
The [queue layout experiment](#sharing-fd-completion-queues) below
separates idle connections from active ones.

```sh
just bench-local transport=send-recv,read-ring connections=1 in_flight=4 device=rxe0
just bench-local transport=send-recv,read-ring connections=2 in_flight=2 device=rxe0
just bench-local transport=send-recv,read-ring connections=4 in_flight=1 device=rxe0
```

Local archives in order under `build/bench/local-rxe/`:
`20261219T025259.384183Z`, `20261219T025424.393140Z`, `20261219T025549.675278Z`.

### Sharing FD completion queues

**2026-12-19 UTC, `a3fee21` plus temporary probes.** The single-worker
slowdown came mainly from servicing multiple **active** CQ pairs, not
from iterating over four routes. Sharing a send CQ, receive CQ and
completion channel across QPs recovered the lost throughput without busy
polling. This was an experiment, not a change to the default FD driver.

The following three experiments used the same pinned CPUs (server 4,
client 6), one worker per endpoint, 64-byte echoes, 1 s warmup and 3 s
measurement. Each result is the median of three runs, rotating variant
order. All 312 attempts completed without request errors or RNR retries.

**Idle vs active (96 runs).** Open the idle connections before warmup,
keep them established without sending data and close them after sampling.
With four QPs and four requests in flight in each row, changing only the
distribution of work gave these v3 read-ring results:

| Active × depth | Idle QPs | CPU µs/op | CQ polls/reply | Arms/reply | Events/reply | CQEs/nonempty poll |
|---|---:|---:|---:|---:|---:|---:|
| 1 × 4 | 3 | 10.95 | 3.76 | 1.08 | 0.73 | 1.66 |
| 2 × 2 | 2 | 14.02 | 5.60 | 1.80 | 1.09 | 1.52 |
| 4 × 1 | 0 | 18.35 | 9.43 | 3.14 | 1.93 | 1.00 |

Counters cover the active client QPs over the connection lifetime, including
warmup. Parked QPs still incur route and readiness checks but rarely poll
the hardware queues. At 1 × 4, increasing idle QPs from 0 to 3 to 31
raised read-ring CPU from 10.70 to 10.95 to 12.00 µs/op. Idle scanning
is measurable at larger counts but does not explain the 4 × 1 regression.

**Notification policy vs sharing (108 runs).** Deferring rearming of empty
dedicated pairs while other QPs made progress helped some deeper pipelines,
but at 4 × 1 read-ring CPU barely changed (18.37 to 18.29 µs/op).
Instead, the shared FD prototype routed CQEs by QP number and direction,
retained per-QP admission limits and used the existing drain, arm and
recheck sequence once per shared pair. At 4 × 1 this cut client arms
from 3.19 to 0.65 and CQ polls from 9.55 to 3.21 per reply. At 16 × 4
the average nonempty poll grew from 3.28 to 6.34 completions.

**Capacity-matched confirmation (108 runs).** Remove the counters and
compare stock v1, stock v3 and the shared FD prototype. Request the sum
of the dedicated v3 depths in each direction for the shared CQs, rather
than the initial fixed 1,024-entry budget. Both endpoints use the same
variant. Each cell lists **v1 / dedicated v3 / shared v3**.

| Transport | Connections × depth | req/s | Client CPU µs/op | p99 µs |
|---|---:|---:|---:|---:|
| SEND/RECV | 1 × 4 | 50,921 / 76,700 / 76,291 | 9.885 / 10.689 / 10.583 | 111 / 93 / 93 |
| SEND/RECV | 2 × 2 | 68,613 / 65,439 / 82,540 | 12.056 / 13.662 / 10.944 | 93 / 107 / 94 |
| SEND/RECV | 4 × 1 | 64,777 / 52,158 / 85,641 | 14.048 / 18.469 / 11.221 | 99 / 134 / 93 |
| SEND/RECV | 4 × 4 | 153,688 / 144,778 / 225,091 | 6.495 / 6.792 / 4.413 | 185 / 279 / 119 |
| SEND/RECV | 16 × 1 | 83,730 / 68,203 / 168,038 | 12.034 / 14.662 / 5.919 | 246 / 449 / 168 |
| SEND/RECV | 16 × 4 | 179,908 / 173,424 / 246,842 | 5.561 / 5.709 / 3.991 | 508 / 879 / 468 |
| Read-ring | 1 × 4 | 61,374 / 79,503 / 77,776 | 8.877 / 10.471 / 10.843 | 94 / 90 / 92 |
| Read-ring | 2 × 2 | 60,739 / 65,402 / 79,623 | 10.537 / 13.710 / 11.158 | 100 / 107 / 95 |
| Read-ring | 4 × 1 | 64,603 / 53,183 / 84,009 | 13.717 / 18.214 / 11.467 | 101 / 131 / 92 |
| Read-ring | 4 × 4 | 189,811 / 144,771 / 222,999 | 5.181 / 6.769 / 4.425 | 160 / 273 / 114 |
| Read-ring | 16 × 1 | 85,198 / 67,617 / 161,657 | 11.726 / 14.740 / 6.124 | 246 / 471 / 155 |
| Read-ring | 16 × 4 | 211,053 / 174,151 / 251,810 | 4.605 / 5.685 / 3.932 | 493 / 892 / 418 |

Shared FD used less CPU than dedicated v3 in all 30 multi-connection
pairs. There was no consistent single-connection advantage. Sharing also
makes CQ capacity a driver-wide budget, and a CQ failure can affect every
attached QP. Before adopting it, test capacity exhaustion and reuse,
QP-local vs CQ-wide failures, teardown and fairness between hot and quiet
connections. Validate on hardware separately. The temporary variants
are not options in `bench-local`.

## Per-CQ notification tracking

**2026-12-19 UTC, `a3fee21` vs `59b9d2f` (merged as `a454d6c`).**
An event consumes only the emitting CQ's one-shot notification request.
The driver now leaves the other CQ armed, even if polling already reaped
its completions. On [MANA](azure-mana-rocev2-small/archive/2026-12-19/stream-apis.md#lost-cq-notifications-on-mana),
the parent produced 0/27 valid v3 runs, compared with 26/27 before
drain-first polling and 25/27 after the fix. There is no valid direct
parent CPU comparison on those hosts.

On RXE, 56 alternating v3 runs with one pinned worker per endpoint
showed lower client CPU cost particularly with multiple active connections.
Changes compare medians against the immediate parent, not v1.

| Transport | Connections × depth | Before µs/op | After µs/op | CPU change | req/s change |
|---|---:|---:|---:|---:|---:|
| SEND/RECV | 1 × 8 | 5.614 | 5.660 | +0.8% | -3.9% |
| SEND/RECV | 4 × 1 | 18.352 | 17.162 | -6.5% | +4.5% |
| Read-ring | 1 × 1 | 29.610 | 29.464 | -0.5% | -7.6% |
| Read-ring | 1 × 4 | 10.587 | 10.545 | -0.4% | -10.5% |
| Read-ring | 4 × 1 | 18.322 | 17.099 | -6.7% | +4.9% |
| Read-ring | 4 × 4 | 6.781 | 6.063 | -10.6% | +10.5% |
| Read-ring | 16 × 1 | 14.797 | 13.202 | -10.8% | +11.4% |

Six longer read-ring 1 × 4 pairs confirmed lower throughput in every
pair: median 78,265 to 69,870 req/s (-10.7%), despite CPU falling from
10.611 to 10.465 µs/op. Median p50 rose from 44 to 52 µs and p99 from
93 to 97 µs. All 68 attempts completed without request errors or RNR
retries. The cause of the extra latency remains open.

### Shared FD after per-CQ tracking

**2026-12-19 UTC, `a454d6c`, same RXE host.** Sharing still helped with
multiple active connections. Against dedicated v3, the prototype used
less client CPU, delivered more replies per second and had lower p99 in
**all 30 multi-connection pairs**. Across those ten workloads, median
CPU/op fell 13–55% and throughput rose 15–124%. Against v1, shared v3
won 30/30 on throughput and 27/30 on CPU. One connection showed no
consistent gain.

The prototype shared one send CQ, one receive CQ and their channel per
driver. It kept independent one-shot requests per CQ, bounded sweeps,
FD parking, QP-number routing and per-QP reservations. As in the
[earlier experiment](#sharing-fd-completion-queues), each shared CQ
requested the sum of the dedicated depths in its direction. Both peers
used the same variant. No polling thread or extra worker was added.

**Uninstrumented comparison (126 runs).** Stock v1 and dedicated v3
used the same merged release binaries. Each cell shows **v1 / dedicated
v3 / shared v3**, medians of three runs rotating the starting variant.
One Tokio worker per endpoint (server CPU 4, client CPU 6), 64 B echoes,
1 s warmup, 3 s measurement.

| Transport | Connections × depth | req/s | Client CPU µs/op | p50 µs | p99 µs |
|---|---:|---:|---:|---:|---:|
| SEND/RECV | 1 × 1 | 15,480 / 16,838 / 16,166 | 26.206 / 30.090 / 31.047 | 55 / 47 / 49 | 83 / 87 / 88 |
| SEND/RECV | 1 × 4 | 51,406 / 69,531 / 71,068 | 9.722 / 10.386 / 10.592 | 74 / 51 / 51 | 113 / 94 / 95 |
| SEND/RECV | 2 × 2 | 69,268 / 64,215 / 74,978 | 12.031 / 13.063 / 11.070 | 50 / 54 / 44 | 92 / 106 / 95 |
| SEND/RECV | 4 × 1 | 65,029 / 54,542 / 82,246 | 14.045 / 17.274 / 11.348 | 51 / 64 / 38 | 99 / 125 / 97 |
| SEND/RECV | 4 × 4 | 152,875 / 158,994 / 222,816 | 6.454 / 6.180 / 4.430 | 96 / 90 / 65 | 185 / 232 / 123 |
| SEND/RECV | 16 × 1 | 82,407 / 75,141 / 168,465 | 12.256 / 13.213 / 5.896 | 200 / 198 / 87 | 251 / 409 / 170 |
| SEND/RECV | 16 × 4 | 178,709 / 181,979 / 246,994 | 5.558 / 5.449 / 3.981 | 364 / 318 / 244 | 514 / 844 / 478 |
| Read-ring | 1 × 1 | 15,992 / 17,751 / 17,568 | 17.509 / 28.542 / 29.237 | 55 / 48 / 48 | 84 / 82 / 84 |
| Read-ring | 1 × 4 | 62,162 / 71,290 / 70,004 | 8.761 / 10.310 / 10.142 | 59 / 51 / 52 | 93 / 95 / 96 |
| Read-ring | 2 × 2 | 61,011 / 63,594 / 72,858 | 10.416 / 13.022 / 11.325 | 59 / 55 / 46 | 100 / 107 / 99 |
| Read-ring | 4 × 1 | 65,051 / 55,945 / 81,437 | 13.743 / 17.048 / 11.502 | 53 / 63 / 39 | 100 / 121 / 95 |
| Read-ring | 4 × 4 | 189,569 / 158,625 / 224,794 | 5.170 / 6.157 / 4.374 | 75 / 91 / 66 | 160 / 227 / 116 |
| Read-ring | 16 × 1 | 85,317 / 75,189 / 160,765 | 11.760 / 13.211 / 6.172 | 195 / 194 / 89 | 245 / 424 / 159 |
| Read-ring | 16 × 4 | 213,318 / 185,368 / 249,989 | 4.623 / 5.325 / 3.934 | 306 / 309 / 245 | 457 / 849 / 422 |

The extreme tail needs a separate check. Shared v3 improved p99.9 over
dedicated v3 in 29/30 multi-connection pairs, but improved the maximum
in only 6/30. The median of those 30 per-run maxima rose from 1.47 to
4.02 ms. Faster runs also sample more requests in three seconds. Compare
equal request counts and per-connection tails under mixed hot and quiet
traffic before attributing these spikes to unfairness.

**Read-ring counters (32 separate runs).** Four alternating pairs per
row, 1 s warmup and 2 s measurement. Client counters and reply counts
cover the whole connection lifetime including warmup. Medians are
**dedicated v3 / shared v3**.

| Connections × depth | CQ polls/reply | Arms/reply | Events/reply | CQEs/nonempty poll |
|---|---:|---:|---:|---:|
| 1 × 4 | 3.949 / 3.917 | 0.611 / 0.610 | 0.611 / 0.610 | 1.756 / 1.792 |
| 4 × 1 | 9.590 / 3.401 | 1.905 / 0.390 | 1.905 / 0.390 | 1.001 / 1.244 |
| 16 × 1 | 8.384 / 1.202 | 1.500 / 0.050 | 1.500 / 0.050 | 1.001 / 2.234 |
| 16 × 4 | 2.070 / 0.439 | 0.329 / 0.019 | 0.329 / 0.019 | 3.324 / 6.324 |

The savings coincide with fewer polls and notification requests per reply
and larger batches. All 158 runs completed without request errors, RNR,
completer retries or out-of-sequence requests. Local samples and logs:
`build/bench/local-rxe/20261219-shared96/{clean,count}`. The prototype
was removed. These results support testing an opt-in shared layout, not
changing the default or assuming the same gains on MANA.

### Public SharedFd implementation

**2026-12-19 UTC, `1eb1103`, 48 RXE runs.** A temporary benchmark selector
switched both endpoints between dedicated FD and the public
[`SharedFd` mode](../design/rdma-io-v3/completion-modes.md#sizing-shared-fd-queues).
The shared budgets matched the sum of the QP depths in each direction.
Same pinned workers, 64 B echoes, 1 s warmup and 3 s measurement as above.
Cells show **dedicated / shared** medians of four alternating pairs.

| Transport | Connections × depth | req/s | Client CPU µs/op | CPU change | p99 µs |
|---|---:|---:|---:|---:|---:|
| SEND/RECV | 1 × 4 | 71,155 / 71,517 | 10.587 / 10.648 | +0.6% | 92 / 92 |
| SEND/RECV | 4 × 1 | 54,937 / 82,198 | 17.202 / 11.343 | -34.1% | 125.5 / 95.5 |
| SEND/RECV | 16 × 1 | 74,816 / 167,313 | 13.299 / 5.947 | -55.3% | 411 / 171.5 |
| Read-ring | 1 × 4 | 70,863 / 68,952 | 10.397 / 10.445 | +0.5% | 95.5 / 96 |
| Read-ring | 4 × 1 | 55,511 / 80,966 | 17.234 / 11.628 | -32.5% | 122.5 / 95 |
| Read-ring | 16 × 1 | 75,310 / 159,343 | 13.168 / 6.208 | -52.9% | 423.5 / 155 |

Shared FD used less CPU in all 16 multi-connection pairs. At 16 × 1,
p99 improved but median per-run maxima rose from 0.91 to 5.56 ms for
SEND/RECV and 0.70 to 4.63 ms for read-ring. No request errors or RXE
retries occurred. Dedicated FD was the benchmark default at that revision.
The [later CLI](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md#local-rxe-stream-comparison)
defaulted to shared FD and supported explicit `fd` and `shared-fd` runs.

## Managed connection drivers

**2026-12-20 UTC.** This is a v3-to-v3 comparison, not a repeat of the
v1 experiment. Cells show **`5340f00` / `154d0b3`**: direct streams with
tonic handoff versus [caller-driven connections](../design/rdma-io-v3/managed-streams.md).
Both endpoints used the same revision. Release builds used the locked
dependencies, RXE `rxe0/1` on `eth0`, and one Tokio worker per endpoint
(server CPU 4, client CPU 6). For each row we alternated build order
across three pairs. Each run used `--mode stream-echo --threads 1 --payload 64`,
the indicated `--transport`, `--completion-mode`, `--connections` and
`--in-flight`, and client `--warmup 1 --duration 2 --report json`.
SEND/RECV used the benchmark's `for_depth` sizing and 64-byte slots.

| Transport | CQ mode | Connections × depth | Median req/s | Client CPU µs/op | Median p99 µs |
|---|---|---:|---:|---:|---:|
| SEND/RECV | FD | 1 × 1 | 18,832.0 / 18,253.5 | 26.816 / 28.555 | 81 / 81 |
| SEND/RECV | FD | 1 × 4 | 76,244.0 / 73,887.0 | 9.933 / 10.056 | 88 / 95 |
| SEND/RECV | FD | 4 × 1 | 58,473.0 / 56,222.0 | 16.247 / 17.011 | 119 / 120 |
| SEND/RECV | FD | 4 × 4 | 169,557.0 / 158,832.5 | 5.776 / 6.076 | 219 / 239 |
| SEND/RECV | Shared FD | 1 × 1 | 19,404.5 / 17,226.5 | 25.971 / 30.476 | 75 / 84 |
| SEND/RECV | Shared FD | 1 × 4 | 76,197.0 / 76,312.0 | 9.974 / 10.090 | 88 / 88 |
| SEND/RECV | Shared FD | 4 × 1 | 81,422.5 / 85,025.0 | 11.238 / 11.164 | 94 / 89 |
| SEND/RECV | Shared FD | 4 × 4 | 242,041.5 / 230,850.5 | 4.070 / 4.267 | 112 / 113 |
| Read-ring | FD | 1 × 1 | 15,478.5 / 17,122.0 | 31.413 / 31.538 | 89 / 87 |
| Read-ring | FD | 4 × 4 | 149,100.0 / 151,744.5 | 6.566 / 6.458 | 254 / 244 |
| Read-ring | Shared FD | 1 × 1 | 17,092.0 / 17,117.0 | 30.424 / 30.087 | 86 / 84 |
| Read-ring | Shared FD | 4 × 4 | 208,445.5 / 206,096.0 | 4.725 / 4.712 | 121 / 133 |
| Credit-ring | FD | 1 × 1 | 16,793.0 / 16,111.5 | 34.643 / 33.671 | 90 / 98 |
| Credit-ring | FD | 4 × 4 | 134,554.5 / 135,346.0 | 7.358 / 7.315 | 378 / 355 |
| Credit-ring | Shared FD | 1 × 1 | 17,135.0 / 16,624.0 | 33.213 / 34.973 | 88 / 90 |
| Credit-ring | Shared FD | 4 × 4 | 170,515.0 / 170,415.5 | 5.835 / 5.809 | 164 / 168 |

All 96 runs exited cleanly at both endpoints. The baseline completed
8,797,819 measured requests and the managed build 8,663,555, with zero
reported errors or increments in the RXE RNR, completer retry or out-of-order
counters. The echo benchmark counts complete replies, not byte comparisons.

At 4 × 4 the rings stayed within 2% of baseline throughput. SEND/RECV
lost 6.3% with FD and 4.6% with shared FD, with about 5% more client CPU
per request. At 1 × 1 shared FD the initial SEND/RECV drop was 11.2%.
These are short samples on software RDMA; do not extrapolate to a NIC.

### SEND completion diagnostics

In a separate instrumented copy of `154d0b3`, count connection-driver
polls and waker calls, and inspect (without polling) the oldest SEND ticket
when a write cannot post. Use one connection, both FD modes, two repeats,
64 KiB slots and either the default one send slot or `for_depth(1)`'s two.
The counters below include warmup. Split echo sends the same 64-byte request
as two consecutive 32-byte writes. The continuous client writes 64-byte
records without awaiting replies, half-closes, then checks the server's
byte count. The server checks the payload bytes.

| Client workload | Slots | SENDs | Blocked write polls | Driver polls | Driver wake calls | RXE RNRs |
|---|---:|---:|---:|---:|---:|---:|
| Echo | 1 | 216,587 | 0 | 433,208 | 433,212 | 0 |
| Echo | 2 | 218,908 | 0 | 437,848 | 437,852 | 0 |
| Split echo | 1 | 252,476 | 126,240 | 504,983 | 504,988 | 0 |
| Split echo | 2 | 447,196 | 15 | 455,435 | 455,439 | 0 |
| Continuous | 1 | 211,210 | 211,206 | 422,460 | 422,464 | 6 |
| Continuous | 2 | 406,895 | 203,637 | 406,937 | 406,941 | 5 |

Across both endpoints in all 24 trials, none of 541,543 blocked write
polls found an already-ready oldest ticket. Two slots let the split request
post without waiting in almost every case. Single-SEND echo still incurred
about two connection-driver polls per SEND, even without a blocked writer.
The continuous sender exhausted peer receives in both configurations.
These counts do not justify a second SEND collector or imply that increasing
the local send depth eliminates RNR.

### Waking only blocked SEND writers

`154d0b3` registered a capacity waiter even when a write succeeded. Its
completion could then schedule the application again while it was waiting
for an unrelated read. Registering only after a blocked post avoids this
wake without changing the collector or send depth.

We rotated three builds through each position in three repeats of the
same 64-byte echo workload. Values are **`5340f00` / `154d0b3` / managed
with pending-only writer registration**. All 36 runs exited cleanly on
both sides, with 7,821,964 measured requests, no reported errors and no
increments in the three RXE counters.

| CQ mode | Connections × depth | Median req/s | Client CPU µs/op | Median p99 µs |
|---|---:|---:|---:|---:|
| FD | 1 × 1 | 18,178.5 / 19,131.0 / 18,444.0 | 26.934 / 28.226 / 27.511 | 82 / 79 / 79 |
| FD | 4 × 4 | 171,214.5 / 163,543.0 / 166,077.0 | 5.724 / 5.958 / 5.884 | 218 / 226 / 218 |
| Shared FD | 1 × 1 | 18,326.5 / 17,932.0 / 18,575.0 | 26.524 / 29.277 / 27.735 | 82 / 82 / 82 |
| Shared FD | 4 × 4 | 238,848.0 / 228,019.5 / 231,454.5 | 4.099 / 4.320 / 4.234 | 116 / 113 / 106 |

Compared with `154d0b3`, median client CPU per request fell 1.2–5.3%.
At 4 × 4 throughput improved 1.5% in both modes but remained about 3%
below the pre-managed baseline. The initial 11.2% shared FD drop at
1 × 1 did not repeat at that magnitude even before the change. At this
load FD throughput fell 3.6% and shared FD rose 3.6% versus `154d0b3`;
the short runs do not establish a consistent latency or throughput win.

## Reproduction and archives

The original four matched collections recorded these commands. The `baseline=`
arguments add a previous-v3 comparison; omit them on a fresh checkout.
They do not affect the v1/v3 workload.

```sh
just bench-local transport=read-ring in_flight=1,4,8,16,32 device=rxe0 baseline=build/bench/local-rxe/20261218T233419.287627Z
just bench-local transport=send-recv in_flight=4,8,16 device=rxe0 baseline=build/bench/local-rxe/20261218T231559.954879Z
just bench-local transport=send-recv in_flight=1,32 device=rxe0
just bench-local transport=credit-ring in_flight=1,4 device=rxe0
```

Local archives under `build/bench/local-rxe/`, in command order:
`20261219T000308.320526Z`, `20261219T000645.947061Z`,
`20261219T001430.643137Z`, `20261219T001556.250720Z`. The runner records
the plan, CPU placement, raw results, logs, CSV and report. The profiling
and experimental probes were temporary and are not part of `bench-local`.
