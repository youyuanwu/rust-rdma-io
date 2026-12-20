# Open design questions

[v3 overview](README.md) | [Resource limits](resources.md)

These are proposals, not a checklist to finish before implementation.
Decide each question when its first dependent feature needs it.

| When | Minimum decision | Can wait |
|---|---|---|
| First core operations | Synchronization of posting, completion and close | Group cancellation, dynamic capacity sharing and alternative executors |
| First remote export | Define who can access the exported range, how long it stays registered and how access ends safely | General-purpose revocation and re-export while connected |
| Ring protocols | Preserve wire ordering and make progress when application reads or writes stall | Optimizing the number of protocol tasks |
| After measurements | Identify the bottleneck in a concrete workload | Speculative buffer, scheduling and hardware optimizations |

## Correctness review

The review found no mismatch between the documented [wire formats](transport-migration.md#wire-contract)
and the existing encoders. Checkboxes track design decisions, not
implementation or hardware test results. Each blocker applies to the layer named.

### RDMA core

- [ ] **Late CM errors after peer disconnect.** The first terminal reason
  can already be `PeerDisconnected` when the reciprocal CM call fails.
  Preserve that reason and DMA retirement semantics, but make the late
  failure observable independently. Inject errors before and after the
  reciprocal call. This is separate from the stream protocol in #99.
- [x] **Blocking: graceful shutdown can hang.** With the current
  [infinite receiver-not-ready retry setting](../../../rdma-io/src/cm.rs#L105),
  an accepted SEND may never complete if the peer stops posting receives.
  The application sets a graceful deadline and requests [forced teardown](teardown.md#controlled-shutdown)
  from the running driver on expiry. The deadline bounds graceful waiting,
  not the lifetime of DMA buffers.
- [x] **High: device faults may not wake the driver.** Chose
  [Option B: integrate device events into the existing driver](execution.md#device-event-handling)
  in both completion modes, with one consumer per device context.
- [x] **Driver failure can go unnoticed.** The [startup example](README.md#using-the-core-directly)
  now [supervises the driver](execution.md#driver-supervision) alongside
  application work. The driver can report failure without waiting for an
  operation to return a buffer that may still be in use.

### Transport library

- [ ] **Graceful stream shutdown ([#99](https://github.com/youyuanwu/rust-rdma-io/issues/99)).**
  [Separate write EOF from QP teardown](stream-shutdown.md) without driver
  changes. Validate explicit SEND/RECV repost ordering on SIW, shared
  [ring control layout](stream-shutdown.md#ring-control-region), independent
  head and finish updates, pending credits and bounded adapter handoff.
- [ ] **[HTTP/2 and TLS pre-handoff deadlock](../../bugs/credit-ring-tls-pre-handoff-deadlock.md).**
  Reproduced on credit-ring before RDMA shutdown starts. Investigate
  bidirectional write pressure separately from #99.
- [ ] **Blocking: concurrent ring writers can release unread bytes.**
  [Disjoint reservations](transport-migration.md#build-directly-on-v3) do not
  guarantee posting order. If the second reservation arrives first, advancing
  the head by arrival order can free the first range prematurely. Serialize
  data and padding posts in reservation order on one QP. Verify the
  [single-writer design](ring-streams.md#ordered-writes-and-wrap) by pausing
  the first writer and attempting to overtake it, including across wraparound.
- [x] **Symmetric forwarding with tiny pools.** Keep forwarding policy
  outside the core. The [managed receive tests](registered-buffers.md#provided-receive-buffers)
  cover one spare receive for in-place forwarding and a copy-and-release
  fallback when each peer has only one slot.
- [ ] Establish peer receive readiness in each transport. Local pool
  capacity alone does not tell a sender whether its peer has reposted.

## Remote memory ownership

- [x] **Direct MR exports.** Preparation grants no access. Publication transfers
  the dedicated MR to a per-QP registry; dropping a receipt detaches it.
  No local borrows while exported. `RemoteRegion` describes
  a range and permissions, not a live grant. Only
  [QP retirement followed by successful deregistration](teardown.md#remote-access)
  permits reclaiming the bytes.
- [x] **Direct MR failure paths.** [Regression tests](teardown.md#verification-before-enabling-safe-reclamation)
  cover a READ after deregistration, an interrupted acknowledgement and
  retention after a failed release. These do not prove safe automatic reuse.
- [x] Replace unsafe public reclaim methods with
  [connection-scoped release](teardown.md#safe-public-reclamation).
  A peer acknowledgement cannot authorize reuse. On iWARP only
  READ-capable exports have a sub-page limit.
- [ ] Verify additional providers and live-QP revocation. A future
  `BoundWindow` must also account for cancelled binds and invalidations.
- [x] Implement [Linux-style heap copy-out](ring-streams.md#receive-copy-boundary)
  and test shared grants on RXE and SIW. Test concurrent RXE loopback
  overwrites separately from admission and local release.
- [ ] Establish a portable Rust contract for externally modified heap
  storage. Qualify hardware providers for coherence and DMA retirement.
  RXE writes from the kernel and does not exercise physical RNIC DMA.
- [ ] Establish which providers and platforms guarantee coherent, untorn
  four-byte head reads during CPU updates. The [read ring](ring-streams.md#head-publication-and-grant-release)
  assumes this property; a successful verbs query cannot establish it.

## Ordering and progress

- [x] **Single submitter.** Await a successful READ before using its buffer
  for a dependent SEND. Post a WRITE and subsequent WRITE_WITH_IMM in
  sequence on the same RC QP. The RXE immediate-data test checks overlapping
  writes in that order in both completion modes.
- [ ] Establish ordering for concurrent submitters and any future fenced
  operations. Do not infer posting order from future creation or treat
  notification as proof of exclusive access to the announced bytes.
- [ ] Start with fixed per-QP CQ reservations. Size operation slots and
  inboxes for worst-case flushes. With tiny queues, a stalled collector and
  a saturated QP, demonstrate that unrelated QPs still progress. Revisit
  dynamic sharing only if fixed reservations limit real workloads.
- [x] [Backpressure](resources.md#backpressure): cancelling a selected
  waiter passes progress to another waiter. When completed tickets occupy
  the entire operation budget, report `Error::UncollectedResults` with the
  input instead of silently waiting. Covered by registry tests with injected
  completions; live driver validation remains below.

## Transport progress

- [x] Validate [credit-ring protocol progress](ring-streams.md#protocol-progress)
  with blocked application I/O, simultaneous bidirectional writes, wrap
  padding and control traffic under send-queue pressure.
- [x] Check credit-ring [receive budgets](ring-streams.md#setup-and-receive-budgets)
  with asymmetric depths and message sizes on supported providers. Test
  setup rejection on iWARP without adding fields to the wire format.
- [x] Test read-ring progress on RXE, including head refresh while data
  is in flight, doorbell pressure and a control flush before disconnect.

## Terminal failure and cancellation

- [x] Follow [Compio's ownership and teardown order](teardown.md). Retain
  in-flight references until backend access stops. Report terminal failure
  and quarantine unresolved resources if DMA safety cannot be established.
- [x] Keep [Compio-style buffer results](operations.md#public-contract).
  Report terminal failure separately rather than changing every operation's
  return type.
- [x] Use [Quinn-style connection termination](execution.md#connection-termination):
  `qp.closed().await` and `qp.close_reason()` report scoped failure even
  when the driver continues serving other QPs.
- [x] Adopt the [shutdown API](teardown.md#shutdown-api): shared, idempotent
  requests, application-controlled deadlines and forced escalation. Last
  QP handle drop requests abort; last driver handle drop preserves live QPs
  and listeners.
- [ ] Validate [driver loss](teardown.md#driver-loss-or-unusable-cq) and
  shutdown with a connected peer that posts no receives. Require provider
  evidence before replacing quarantine with reclamation.
- [ ] Decide whether group cancellation tokens add value beyond borrowed
  timeouts and detached tickets. Race cancellation against admission,
  completion and shutdown; check for exactly one buffer return and no replay.

## Multithreaded validation

The [shared execution model](execution.md#multithreaded-execution), direct
posting and both backpressure APIs are decided. Verify them in both modes:

- [ ] Compile-check handle, driver, ticket and lease bounds. Submit on one
  thread, complete on another and drop or collect the ticket on a third.
- [ ] Race closure with waiter registration and cancellation. Check that
  concurrent and late observers see the same reason, including when DMA
  prevents buffer return. Fail one shared CQ and verify independent QPs
  still progress. Test driver exit separately.
- [ ] Race `try_submit` and waiting submitters with early completion and
  shutdown. Check that `Error::WouldBlock` returns an untouched operation, admission
  wakes on capacity release and each accepted WR is accounted for exactly once.
- [ ] Race concurrent close callers with cancellation and abort. Verify that
  abort wins while closing, dropping one clone does not affect the others,
  and the driver exits after the last dependent handle drops and cleanup finishes.

## Buffer extensions

- [ ] Assess `split_at` for independent, disjoint leases. Define when the
  parent can be recovered and test completion, cancellation and drop of the
  two halves in opposite orders.
- [ ] Compare native scatter/gather with encoding into one lease. Specify
  ownership of every segment on error and behavior above the QP's SGE limit.
  Consider a custom allocator only if registration cost or locality warrants it.

## Performance experiments

- [ ] Establish fd and busy-poll baselines for throughput, tail latency,
  idle CPU and allocations per operation. Measure the cost of counters too.
- [ ] Evaluate batching, inline operations and selective signaling separately.
  For batching, account for a partially posted prefix. For unsignaled work,
  prove buffer reclamation on both success and flush before enabling it.
- [ ] Use the baseline to prioritize hybrid polling, CQ moderation, shared
  receive queues and NUMA or huge-page pools. None is required for the
  initial protocol rewrites.
