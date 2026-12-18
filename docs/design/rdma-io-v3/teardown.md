# Shutdown and DMA reclamation

[v3 overview](README.md) | [Operation ownership](operation-ownership.md) | [Execution](execution.md)

**Research scope:** local RC work requests (WRs), signaled sends, ordinary
receive queues and separately exported memory. Evidence below is from the
Linux verbs manuals, rdma-core and Linux v6.18 source, not hardware tests.

**Decision: follow [Compio's bounded shutdown](https://github.com/compio-rs/compio/blob/8877a044ddbfe6571ac8314dd3df14a6e09fc8e2/compio-driver/src/sys/driver/mod.rs#L56-L101)**
in both FD and busy-poll modes. Reap, request cancellation, drain until a
deadline, then recheck before retaining unresolved operations. The older
assumption that ring closure alone was sufficient was superseded after
[a heap corruption report](https://github.com/compio-rs/compio/issues/1102).
Neither closing a notification fd nor destroying a QP proves DMA has stopped.
The v3 progress task drives the drain, not a blocking destructor.

## Shutdown API

**Decision: asynchronous graceful close, synchronous abort requests.**
All requests use shared references so any application handle can initiate
shutdown. The driver retires local WRs; [remote grants](#remote-access)
have a separate release protocol.

| API | Contract |
|---|---|
| `QueuePair::close(&self) -> impl Future<Output = Result<()>>` | On first poll, stop new application sends. Await the drain of accepted sends and disconnect. |
| `QueuePair::abort(&self)` | Request forced teardown of this QP and return without waiting for reclamation. |
| `DriverHandle::shutdown(&self)` | Stop new connections and request graceful close of all managed QPs, even if handles remain. |
| `DriverHandle::abort(&self)` | Request forced teardown of all managed QPs. Keep the progress task running. `DriverBuilder::abort_timeout` bounds forced draining (default five seconds). |
| `RdmaDriver::run(self) -> impl Future<Output = Result<()>>` | Drive progress through resource retirement. Report failure if safe reclamation cannot be established. |

Requests are idempotent. Concurrent `close()` callers share the same
result. Dropping a close future after shutdown starts cancels only that
waiter. An abort overrides a pending graceful close and wakes close callers
with an error. Later requests cannot reopen a QP or replace a stored
terminal outcome. [`closed()` and `close_reason()`](execution.md#connection-termination)
observe termination without requesting it or waiting for DMA reclamation.

### Last handle dropped

- **QP:** dropping the last application-owned QP handle requests forced
  teardown unless already terminal. Call `close().await` first when graceful
  delivery matters. `Drop` does not wait for the hardware.
- **Driver:** dropping the last driver handle alone does not invalidate
  live QPs or listeners. Once no application handles need progress, the
  driver finishes pending cleanup and exits. Internal registry references,
  operation tickets and teardown guards retain resources for safety but do
  not keep a connection open.

## What proves local completion?

| Observation | What v3 can conclude |
|---|---|
| `ibv_modify_qp(..., IBV_QPS_ERR)` succeeds | The QP entered error. Continue reaping; the call is not a completion. |
| Matching success, error or `IBV_WC_WR_FLUSH_ERR` completion | That WR is terminal. Release its local DMA hold once the posting call has resolved. A flush is not successful delivery or proof of no peer-side effects. |
| Empty poll, disconnect event, elapsed timeout or exhausted poll budget | None proves a pending WR finished. |
| CQ overrun (`IBV_EVENT_CQ_ERR`) | The CQ is unusable. Do not wait for a complete set of flush entries from it. |
| QP destruction returns | Do not invent completions for missing WRs or infer that other users of a registration have stopped. |

The [SEND](https://man7.org/linux/man-pages/man3/ibv_post_send.3.html)
and [RECV](https://man7.org/linux/man-pages/man3/ibv_post_recv.3.html)
contracts tie buffer reuse to completion retrieval. Inline SEND/WRITE
sources are an exception after posting returns, not an exception to WR
accounting. For a [failed completion](https://man7.org/linux/man-pages/man3/ibv_poll_cq.3.html),
only `wr_id`, `qp_num`, `status` and `vendor_err` are valid. Recover the
operation kind from the registry, not `wc.opcode`. A failed READ or RECV
does not establish valid payload bytes.

## Controlled shutdown

For RC QPs the [driver](../../../rdma-io/src/v3/driver.rs)
drains sends on graceful shutdown, disconnects established CM connections,
then requests ERR for remaining work
and rechecks both CQs. Abort bypasses the send drain, not the wait for
in-progress verbs calls. The [registry](../../../rdma-io/src/v3/registry.rs)
registers a progress waker while posting is unresolved: a rejection or an
early completion can resolve on the posting thread without another CQ
notification. A contradictory rejection wakes the driver to report failure
and quarantine rather than waiting for a nonexistent second completion.

An error without a matching `bad_wr` leaves acceptance **unconfirmed**.
The driver requests ERR and continues routing late completions while
confirmed work drains. During graceful shutdown, if only unconfirmed posts
remain after the flush recheck, it reports failure rather than waiting
indefinitely for potentially nonexistent WRs.

On driver-wide abort, one reactor timer covers all remaining routes,
including confirmed WRs missing a terminal CQE. Expiry forces another
sweep even on parked FDs. Continue bounded sweeps while completions are
available or a flush was just requested; a busy-poll self-wake is not
progress. If work remains, the driver returns an error and quarantines
unresolved routes and their dependencies, logging the WR count per QP.
The deadline bounds waiting, not synchronous provider calls. It does not
apply to a single QP abort or the application's grace period. It never
permits recycling a live buffer.
Ordinary CQ loss retains the QP and its CM ID; [device removal](#driver-loss-or-unusable-cq)
requires separate cleanup.

**SIW ordering:** a local disconnect can flush the peer's receive queue
before the driver observes the peer's CM event. In loopback testing,
posting another receive on the peer in that interval left a WR without
a terminal completion. [SIW userspace posting](https://github.com/linux-rdma/rdma-core/blob/v50.0/providers/siw/siw.c)
writes a free receive entry without checking the kernel QP state, while
[kernel flushing](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_qp.c)
is tied to state transitions. The driver finishes the turn's managed
reposts before disconnecting any local QP, independent of route iteration
order. This does not serialize a remote peer's disconnect or prove that
another outstanding WR has terminated.

1. **Graceful phase.** Stop new application sends, keep receive and control
   progress running, and drain accepted sends. Allow the external runtime
   to impose a deadline: an RC peer can remain connected without posting
   receives. On expiry, call `qp.abort()` or `handle.abort()` to skip the
   remaining graceful wait. Never substitute cancellation of the driver task.
2. **Stop posting.** Close the admission gate for all WRs, including
   reposts. Wake blocked submitters and resolve racing verbs calls. Count
   only accepted WRs, including detached ones. Never hold a lock needed
   by the reaper while waiting for progress.
3. **Flush and drain.** Disconnect or explicitly request QP error as
   appropriate. Check return values. Keep the route and both CQs alive
   until every accepted WR has a matching terminal completion. Continue
   serving other QPs on shared CQs. A failed transition, lost completion
   path or stalled drain needs the failure path below, not a forced free.
4. **Release dependencies.** Account for [exports](#remote-access) separately.
   Acknowledge retrieved [device events](https://man7.org/linux/man-pages/man3/ibv_get_async_event.3.html)
   and [CQ events](https://man7.org/linux/man-pages/man3/ibv_get_cq_event.3.html)
   before destroying their objects; destruction can wait for these acks.
   Destroy the QP before its [CQ](https://man7.org/linux/man-pages/man3/ibv_create_cq.3.html)
   or [CM ID](https://man7.org/linux/man-pages/man3/rdma_destroy_id.3.html).
   Acknowledge CM events and release [ID-associated registrations](https://man7.org/linux/man-pages/man3/rdma_dereg_mr.3.html)
   before destroying the ID. Do not destroy shared resources still in use.

[Linux's kernel drain helper](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/core/verbs.c#L3026-L3049)
also requires excluding concurrent posters. Its marker WRs and kernel CQ
requirements are not a userspace API. v3 can track its signaled WRs directly.
The [disconnect manual](https://man7.org/linux/man-pages/man3/rdma_disconnect.3.html)
describes a flush, but [rdma-core's shutdown path](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/librdmacm/cma.c#L2026-L2059)
requests `ERR` for IB transport and `SQD` (send queue drain) for iWARP.
Do not treat CM disconnect as a synchronous drain on either.

### Disconnect reconciliation

CM, completion queues and device events do not share an observation
order. The [driver](../../../rdma-io/src/v3/driver.rs) distinguishes
observations from the terminal reason reported to the application:

| Route phase | Behavior |
|---|---|
| `Active` | Collect managed receives in post order. On graceful close, drain accepted sends before initiating disconnect. |
| `AwaitingCm` | After an unexpected managed receive flush on an established connection, or after initiating local disconnect, stop admission and reposts. Continue polling CM, CQs and device events. |
| `CmEnded` | A CM event arrived, possibly before any flush. Check for faults in the current driver turn before publishing the outcome. |
| `Draining` | After posting calls quiesce and ERR is requested, reap remaining WRs without waiting for another CM event. Retire the route when drained. |

`DriverBuilder::disconnect_timeout` bounds each CM wait (default five
seconds). Additional flushes do not restart it. A disconnect observed before
the deadline is processed takes precedence over the timer. An unexplained
flush times out as `QpFailure`; a missing response to local disconnect
times out as `CmFailure`. Neither is a clean close. The timer does not
bound the preceding graceful send drain or prove DMA has stopped.

Abort bypasses the CM wait. A confirmed QP, CQ or device failure does not
wait for CM either. Once published, the first terminal reason is immutable.
Closure notification and route retirement are separate: on usable CQs,
keep collecting successful managed receives through the final drain.
Flushed receive slots never become messages. Explicit operation tickets
still report their own completion status.

## Why destruction alone is insufficient evidence

[`ibv_destroy_qp`](https://man7.org/linux/man-pages/man3/ibv_create_qp.3.html)
returns a status, but the manual does not specify a recovery barrier for
missing completions. The [CM wrapper](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/librdmacm/cma.c#L1712-L1717)
returns `void`, discards that status and clears the QP pointer.

| Provider | Observed implementation, not a portable guarantee |
|---|---|
| SIW | [RTS to error](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/sw/siw/siw_qp.c#L709-L727) flushes both queues. [Destroy](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/sw/siw/siw_verbs.c#L601-L640) waits for `qp_free`. |
| RXE | [Error schedules drain work](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/sw/rxe/rxe_qp.c#L553-L564). [Cleanup can time out](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/sw/rxe/rxe_pool.c#L199-L214); [QP destroy](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/sw/rxe/rxe_verbs.c#L661-L681) logs that error but returns zero. |
| MANA | [Userspace CQ polling](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/providers/mana/cq.c#L715-L760) can generate [software flush completions](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/providers/mana/cq.c#L502-L545). [Kernel RC destroy](https://github.com/torvalds/linux/blob/v6.18/drivers/infiniband/hw/mana/qp.c#L859-L875) ignores the device destroy command's return code. |

Do not carry forward the assumption in [`CmQueuePair`](../../../rdma-io/src/cm.rs#L569)
that returning from CM destruction alone is sufficient, or the
[busy driver's poll-budget fallback](../../../rdma-io/src/core_driver.rs#L301).
Quarantining a QP number protects completion routing, not buffer memory.

## Remote access

`qp.export(bytes, access)` stages a nonempty `Vec<u8>` in a `PreparedExport`.
There is no MR, key or strong QP reference yet. Drop frees the allocation
normally; `into_inner()` recovers it. `publish()` rechecks admission and
registers a [dedicated MR](../../../rdma-io/src/v3/remote.rs). Only initialized
bytes are registered, never spare capacity or a pool containing other leases.
`RemoteAccess::{Read, Write, ReadWrite}` selects the peer's rights; writes
also require local write permission. A direct key is **PD-scoped**. Each
v3 connection gets its own PD; creating additional QPs in that PD extends
the set of access paths the application must account for.

Before the descriptor escapes, publication transfers the MR, allocation
and PD into a per-QP registry shared by the driver's route, application
endpoint and `ExportedRegion` receipts. Receipts do not pin the verbs QP,
CM ID or driver. `qp.outstanding_exports()` counts active grants, including
detached ones. There is no local slice or `RdmaBuf` view while published.
Even if descriptor delivery is cancelled, treat the grant as published.

For the proposed [ring copy-out operation](ring-streams.md#receive-copy-boundary),
admit a copy and pin the registration in the same synchronized step.
Reclamation closes this gate before waiting for active copies to finish.
A racing copy either acquires its hold or fails before touching the raw
address. No Rust payload reference escapes this boundary. The private
destination can outlive the registration. Finishing a copy does not
revoke remote access or establish peer quiescence.

The opaque `ExportId` is local, process-unique and distinct from an rkey.
Match a protocol acknowledgement to that ID; never infer it from a recycled
hardware key. The core adds no headers, hidden SENDs, receive slots or tasks.
`descriptor()` returns copyable metadata. `RemoteRegion::new` rejects empty
or wrapping ranges. `checked_addr` checks advertised rights and bounds, not
the key's validity, authenticity or lifetime.

### Safe public reclamation

**Current implementation gap.** The [receipt](../../../rdma-io/src/v3/remote.rs)
and [QP](../../../rdma-io/src/v3/qp.rs) expose unsafe
`reclaim_after_quiescence()` and `reclaim_export_after_quiescence(id)`.
Both require the caller to prove that all earlier accesses ended and that
all future accesses are excluded, including through other QPs in the PD.
They check grant identity and deregistration, not that proof. Do not make
them safe by merely removing `unsafe`.

**Target contract.** Replace both public escape hatches with a safe,
fallible release request. A receipt or ID identifies the grant; it never
authorizes return of the allocation. The library owns the following steps:

1. Stop admitting local users of the grant. Exclude future access through
   every remote access path and obtain provider-backed evidence that prior
   inbound accesses are finished. A peer acknowledgement, user-provided
   callback, local WR drain, disconnect, timeout or QP destruction alone is
   insufficient. If revocation needs a live QP, start it before disconnect.
2. Wait for existing local users, then complete
   [MR deregistration](https://man7.org/linux/man-pages/man3/ibv_reg_mr.3.html)
   exactly once before returning the original vector. Reject stale,
   duplicate and wrong-QP IDs. Cancelling a waiter must not cancel ownership
   of an in-progress release or permit a second deregistration.
3. If a backend cannot provide this contract, reject requests for reclaimable
   exports before sharing a key. If proof becomes unavailable after publication,
   report failure and retain the allocation and PD. Never rely on a caller
   to uphold a memory-safety precondition through a safe method.

**Drop does not revoke the key.** A surviving receipt or QP can retain
the grant after driver shutdown. It cannot replace a lost revocation path. When the
last registry owner goes away, any grants still missing proof are counted,
logged and quarantined until process exit. Driver success reports local
WR draining, not remote release. An expired timer is never a release.

This borrows the [owner-side map and release messages](https://github.com/datenlord/async-rdma/blob/9480131f671eb97ded1ccfd5bb8d7bdc75be66fa/src/rmr_manager.rs#L51-L99)
from async-rdma, but not timer-based reuse. UCX distinguishes
[invalidation completion](https://github.com/openucx/ucx/blob/f9708adbe93b8cb9d4437fc9511dc2de170c7711/src/uct/api/v2/uct_v2.h#L364-L392)
from ordinary deregistration and requires explicit provider and key support.
The direct verbs path has no such verified invalidation primitive yet. The
[ring stream design](ring-streams.md#safety-and-release-gates) separates
permission to reuse one range from evidence for reclaiming a whole grant.

Future [Type-2 memory windows](https://man7.org/linux/man-pages/man3/ibv_alloc_mw.3.html)
must retain the registration independently of the bind ticket. Post and
complete any local invalidate while the QP is usable, not after forcing
error. Check window release before deregistering the MR: a bound window
prevents deregistration.

## Driver loss or unusable CQ

**Decision: quarantine unresolved resources.** Keep a teardown guard independent of application
tickets. On driver drop, close admission, mark the affected state failed
and wake waiters without assuming another task will run. Synchronize with
active posters. Preserve unresolved cells, registrations and their required
resource owners even after the last public handle drops. If no verified
barrier exists, report the fault and quarantine those resources, potentially
until process exit. Do not report a successful shutdown or wait forever in
`Drop`. A deadline bounds waiting, not DMA.

For [device removal](https://man7.org/linux/man-pages/man3/rdma_get_cm_event.3.html),
the driver acknowledges the CM event before handling it. Removal of a
connection's device or a fatal device event fails drivers on the pinned
context without waiting for dead CQs. The last active poster releases
the QP before its ID and channel; suspended capacity waiters retain only
the operation tables, not the QP. The tables retain unresolved cells and
their registrations independently of CM teardown.
[`ibv_close_device`](https://man7.org/linux/man-pages/man3/ibv_open_device.3.html)
does not release all resources. The optional `RDMAV_ALLOW_DISASSOC_DESTROY`
mode can translate destroy `EIO` to success and forbids concurrent event
retrieval and destruction; do not assume it is enabled.

Keep `(Result<T>, B)` as the operation output. Follow Compio's distinction
between [waiting for completion](https://docs.rs/compio-runtime/0.12.6/compio_runtime/struct.WithCancel.html)
and [failing fast](https://docs.rs/compio-runtime/0.12.6/compio_runtime/struct.WithCancelFailFast.html):
the operation cannot resolve until `B` is safe to return, but the
[supervisor](execution.md#driver-supervision) can report failure and stop
waiting immediately. Dropping the waiter does not release quarantined memory.
Provider-specific recovery still requires evidence that DMA stopped.

## Verification before enabling safe reclamation

The [public tests](../../../rdma-io-tests/tests/safe_api_tests.rs) exercise
release and failure in FD and busy-poll modes:

- **Detached release.** A peer completes a READ and acknowledges via SEND
  after the receipt has been dropped. The owner recovers the original
  allocation by ID. A different QP and a duplicate acknowledgement cannot
  release it.
- **Revoked key.** A READ succeeds, the owner deregisters a scoped MR, and
  the same descriptor no longer works. This uses a borrowed registration
  with storage kept alive and no re-registration in that PD. It does not
  violate the stronger no-future-use contract of `reclaim_after_quiescence`.
  RXE reported `IBV_WC_REM_ACCESS_ERR`; SIW terminated the connection and
  reported `IBV_WC_WR_FLUSH_ERR`. A second connection still exchanged data.
- **Interrupted acknowledgement.** Abort after an admitted READ completes
  but before a waiting READ can use its credit. The waiting operation returns
  its untouched buffer. A detached acknowledgement receive retains its slot
  through abort until flushed. The export still owns its PD after driver
  exit. The test can reclaim only because it controls the sole initiator
  and independently knows the outcome of every access.

The [export unit test](../../../rdma-io/src/v3/remote.rs) uses a
[test-only release hook](../../../rdma-io/src/mr/release_test.rs) to inject
`EBUSY` for one registration on the calling thread. No probe is stored in
the registration. Failed reclamation attempts deregistration once;
dropping the last registry owner with an unresolved export makes no attempt.
Both retain the original
registration, allocation and PD. Only the test recovers the quarantined
owner for cleanup, with no peer connected.

These results used Linux `7.0.0-1020-azure` with `rdma-core` and
`ibverbs-providers` `50.0-2ubuntu0.2`. They do not cover key recycling,
physical device removal or hardware providers.

Test both completion modes. Race close with direct posting and ticket drop;
exercise a peer with no receives, pending RECV, failed bind and driver abort.
Inject CQ failure, device removal and failed deregistration in a test backend.
Check that every accepted WR is matched once or explicitly quarantined, that
unaffected QPs progress, and that no failed path returns a live DMA buffer.
Run the supported cases on SIW, RXE and MANA; record provider versions.
Passing timing tests alone cannot establish an undocumented DMA barrier.
