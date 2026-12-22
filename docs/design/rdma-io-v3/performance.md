# v3 stream performance roadmap

[v3 design](README.md) | [Choose a transport](../rdma-transport-comparison.md) | [RXE measurements](../../bench/local-rxe-streams.md) | [Run benchmarks](../../../tests/benchv3/README.md)

**Baseline: [#109](https://github.com/youyuanwu/rust-rdma-io/pull/109), `31c5a4f` (2026-12-21).**
Track performance work here. Put full measurements, commands and environment
details in [benchmarks](../../bench/README.md), and correctness blockers in
[open questions](open-questions.md). The [retired v1 proposals](../../archive/v1/README.md#retired-proposals)
are historical, not a list of outstanding v3 tasks.

## What shipped

| Change | Result and trade-off |
|---|---|
| [Read-ring receive coalescing](../rsocket/README.md#read-ring-receive-coalescing-vs-rsocket) | At 16 connections, depth four and 64 B, throughput rose 14.6% in busy-poll and 22.3% in dedicated FD. A longer single-connection FD check lost 4.5%. |
| [4 KiB default WRITE limit](ring-streams.md#read-ring-write-size) | At 1 KiB and the same load, read-ring gained 11.1% busy and 15.9% FD over the 1,500 B limit. At 4 KiB, throughput improved but busy-poll p99 rose. This is a per-WR limit, not the MTU. |
| [Credit-ring coalescing and 4 KiB WRITEs](ring-streams.md#credit-ring-write-size-and-coalescing) | With seven credits, the combined changes gained 18.6% busy and 21.7% FD at 64 B. The default four-slot send pool now uses 16 KiB. Each record still consumes one credit. |
| [Shared FD preset](completion-modes.md#sizing-shared-fd-queues) and [benchmark default](../../bench/local-rxe-streams.md#shared-fd-with-coalesced-rings) | The library still defaults to dedicated FD. Native benchmarks reserve the aggregate depths explicitly. At 16 connections and depth four, sharing increased 64 B throughput by 26.6% for read-ring, 2.6% for credit-ring and 26.9% for SEND/RECV. |

These are **separate local RXE comparisons**. Do not add the percentages or
compare old dedicated-FD results to a new shared-FD run as if only the code
changed. The [earlier MANA tests](../../bench/azure-mana-rocev2-small/stream-apis.md#2026-12-19-dedicated-vs-shared-fd)
also found benefits from sharing at high connection counts, but predate the
ring changes.

## Where to look next

- [ ] Establish matched baselines for **dedicated FD, shared FD and busy-poll**.
  Record throughput, tail latency and allocations per completed operation under
  load, and idle CPU with connections open but no traffic. Measure counter
  overhead by repeating the same runs with counters disabled.

The [busy-poll profiles](../../bench/local-rxe-streams.md#read-ring-vs-rsocket-client-cpu)
point to per-operation work above the provider for small messages. This is
not a general ranking: read-ring already led rsocket for 8 KiB echoes at 16
connections in the [matched comparison](../rsocket/README.md#read-ring-receive-coalescing-vs-rsocket).
Profile the current shared-FD path before attributing its costs to the same causes.

| Order | Candidate | Evidence and next experiment |
|---|---|---|
| 1 | Thin LTO and code generation | Untested. Compare the normal release build with `CARGO_PROFILE_RELEASE_LTO=thin` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1` separately, then together. Include build time and binary size. |
| 2 | Inline small WRITEs | A temporary inline flag on registered payloads gained 1.5% at 16 connections and 3.2% at one. Request capacity at QP creation, use the granted limit, and retain the ordinary path on unsupported devices. Test on hardware; RXE does not model PCIe DMA. |
| 3 | Fewer locks during submission | Untested. In [ring I/O](../../../rdma-io/src/v3/stream/ring_io.rs), investigate publishing accepted tickets and restoring the sender ledger together. Keep verbs outside the mutex and retain accepted padding on a blocked data post. |
| 4 | Wake progress on completion | Early registration on the oldest WRITE ticket gained 1.9% at 16 connections and 1.6% at one. Check races with an already completed ticket, a changed waker, blocked writers, refresh and shutdown. [Earlier FD results](../../bench/local-rxe-streams.md#registering-ring-completions-earlier) were workload-dependent. |
| 5 | Inline directly from caller memory | Untested and distinct from setting the inline flag. Avoid the [gather copy](../../../rdma-io/src/v3/stream/mod.rs) only for eligible synchronous inline posts. Never retain a caller borrow across `Pending` or use it for non-inline DMA. |

The small percentages above are leads from **pre-coalescing** experiments,
not expected improvements on `main`. Retest each change independently.

### Larger changes require a design first

- **Stream completions:** compare preallocated, generation-checked slots and
  batched result delivery with the [generic ticket lifecycle](operation-ownership.md).
  Separately test combining protocol progress with completion dispatch.
  Both are proposals, not a reason to expose driver internals to streams or
  to remove the general-purpose operation API.
- **Shared CQ sharding:** consider additional CQ pairs when a fixed budget
  limits real deployments. Define admission, fairness, routing, retirement
  and fault isolation per shard. Today's shared queues do not grow.
- **Other deferred ideas:** [hybrid polling](completion-modes.md#future-option-hybrid-polling),
  CQ moderation, shared receive queues, adaptive send sizing and NUMA or
  huge-page pools need a workload that demonstrates the relevant bottleneck.
  Selective signaling also needs a proof of how every unsignaled operation
  is accounted for on success, error and flush.

## Experiments not adopted

[Diagnostic runs](../../bench/local-rxe-streams.md#read-ring-optimization-probes)
used the same instrumented build with switches off as the control. At 16
connections, 64 B and depth four:

| Probe | Throughput change | Decision |
|---|---:|---|
| Recycle operation cells | +1.1% | Pooling alone leaves the rest of the registration and collection path intact. |
| Batch RECV reposts | +0.7% | Little benefit after correcting transient admission handling. A real batch API must handle partial acceptance. |
| Group receive processing | +0.7% | Combining this with repost batching gave only +0.5%. |
| Check CM readiness on notification with periodic recheck | -1.3% | No consistent improvement. Do not skip device removal or lifecycle checks. |

Do not confuse **batching receive submissions** with **coalescing bytes
already received**. Only the latter shipped. Credit updates already carry
the cumulative released count; do not hold the last update waiting for a
fixed number of new records.

## How to evaluate a change

1. Record the revision, provider, native libraries, compiler/profile and
   actual queue settings. Keep one pinned Tokio worker per endpoint for
   local comparisons. Treat `current_thread` and multi-worker runs separately.
2. Compare a clean baseline and candidate under identical loads. Start with
   the [local runner](../../../tests/benchv3/README.md#local-rxe-stream-comparison):

   ```sh
   just bench-local device=rxe0 transport=read-ring completion_mode=shared-fd connections=1,4,16 in_flight=4 payload=64,1024 repeats=3 warmup=1 duration=3
   ```

   Repeat the same command on the candidate with `baseline=<baseline-directory>`.
   Check depth one and 8 KiB separately. Use explicit `fd` and `busy-poll`
   controls when testing scheduling. For implementation-only comparisons
   pin `ring_max_msg` and `ring_queue_depth` if defaults changed.
3. Report throughput, client CPU/request, p50, p99, worst latency and RSS.
   Check idle CPU for polling changes and allocations for pooling changes.
   Measure instrumentation overhead against an unmodified build.
   Require clean exits and no workload errors. Report RXE RNR, retry and
   out-of-sequence increments separately. Repeat small gains or regressions
   with longer alternating runs before drawing conclusions.
4. Preserve the [wire contract](transport-migration.md#wire-contract), the
   [pipelined WRITE and single head READ](ring-streams.md#read-ring-fast-path),
   the [receive copy boundary](ring-streams.md#receive-copy-boundary) and
   [DMA retirement rules](teardown.md#what-proves-local-completion).
   Inline source reuse does not retire a WR. Exercise [cancellation, flush,
   wrap and teardown tests](README.md#validation) before benchmarking.
5. Confirm changes that depend on hardware behavior with the [two-host
   grid](../../benchv3/README.md), including application workloads where
   relevant. Record regressions as well as gains, link the evidence here,
   and move the item to the shipped or not-adopted section.
