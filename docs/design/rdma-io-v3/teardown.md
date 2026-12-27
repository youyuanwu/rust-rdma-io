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
operation kind from the registry, not `wc.opcode`. A failed READ, RECV, CAS or FAA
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
| `AwaitingCm` | After an unexpected flush on either CQ of an established connection, or after initiating local disconnect, keep admission and reposts stopped. Continue polling CM, CQs and device events. |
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
The driver records CM failure separately: the reciprocal disconnect can
fail after `PeerDisconnected` was published. After `qp.retired()` succeeds,
check `qp.cm_failed()` before declaring a clean close. A CM failure does
not invalidate an established DMA retirement barrier or prevent reclamation.
Closure notification and route retirement are separate: on usable CQs,
keep collecting successful managed receives through the final drain.
The first flush stops both queues before dispatch wakes waiters, so a
receive handler cannot repost in response to its own flush. Flushed receive
slots never become messages. Explicit operation tickets still report their
own completion status.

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
that returning from CM destruction alone is sufficient. Exhausting a poll
budget is not evidence that DMA has stopped either.
Quarantining a QP number protects completion routing, not buffer memory.

## Remote access

`qp.export(bytes, access)` stages a nonempty `Vec<u8>` in a `PreparedExport`.
There is no MR, key or strong QP reference yet. Drop frees the allocation
normally; `into_inner()` recovers it. `publish()` rechecks admission and
registers a [dedicated MR](../../../rdma-io/src/v3/remote.rs). Only initialized
bytes are registered, never spare capacity or a pool containing other leases.
`RemoteAccess::{Read, Write, ReadWrite, Atomic}` selects the peer's rights; writes and atomics
also require local write permission. A direct key is **PD-scoped**. Each
v3 CM connection gets a fresh PD. Before exposing it, the driver seals
both raw and CM QP creation on that PD. No second QP can bypass retirement.

Before the descriptor escapes, publication transfers the MR, allocation
and PD into a per-QP registry shared by the driver's route, application
endpoint and `ExportedRegion` receipts. Receipts do not pin the verbs QP,
CM ID or driver. `qp.outstanding_exports()` counts active grants, including
detached ones. There is no local slice or `RdmaBuf` view while published.
Even if descriptor delivery is cancelled, treat the grant as published.

`qp.publish_shared(memory)` consumes an unpublished
[copy-only registration](ring-streams.md#receive-copy-boundary) on the
same PD. Its `SharedExport` receipt gives no access to the underlying
`close` method. `read_into` takes a read guard and checks the closing
flag under that guard. `close` sets the flag before waiting for exclusive
ownership, takes the MR once and releases the lock before deregistration.
A racing copy either acquires its hold or fails before touching the raw
address. Drop closes an unclosed registration; failed deregistration retains
the library-owned heap allocation and PD. The private destination can
outlive the registration. This gate protects local copies only. The registry
waits for QP retirement before closing a published buffer. Unread bytes can still be copied after
disconnect until the application requests release.

`RegisteredWords::register(pd, initial)` copies a nonempty `&[u32]` into
aligned `Arc<[AtomicU32]>` storage. One remote-read-only MR covers exactly
the words, not the allocation header. The length is fixed at registration;
on iWARP the **total bytes** must be smaller than one system page.
Words and owned byte buffers share a [registration owner](../../../rdma-io/src/mr.rs)
that deregisters once. Failure quarantines the original storage and PD
together without retrying in `Drop`.
`qp.publish_words(memory)` requires the same PD and transfers the
registration to the QP registry before exposing the descriptor.

```rust
let memory = RegisteredWords::register(qp.pd(), &[0, 0])?;
let grant = qp.publish_words(memory)?;
grant.store(1, 42)?; // Word index 1; remote READ byte offset 4.
```

`ExportedWords::store` checks the index and release-stores one native-endian
word without borrowing the registration. The registry retains the allocation
and PD through deregistration even if the receipt is dropped. After reclamation
stores only update private memory. Multiple words do not form an atomic
snapshot. See [head publication](ring-streams.md#head-publication-and-grant-release)
for the coherence assumption even for a single word.

The opaque `ExportId` is local, process-unique and distinct from an rkey.
Match a protocol acknowledgement to that ID; never infer it from a recycled
hardware key. The core adds no headers, hidden SENDs, receive slots or tasks.
`descriptor()` returns copyable metadata. `RemoteRegion::new` rejects empty
or wrapping ranges. `checked_addr` checks advertised rights and bounds, not
the key's validity, authenticity or lifetime.

### Safe public reclamation

**Release is connection-wide, not live-QP invalidation.** Explicitly close
or abort the connection, or observe peer closure. Keep driving progress.
An early `reclaim` fails without initiating shutdown or consuming the
receipt. Once a shutdown request or terminal reason is visible, even a
waiter woken synchronously by abort may start waiting for retirement.
`closed()` is not the responder barrier.

```rust
let grant = qp.export(bytes, RemoteAccess::Write)?.publish()?;
// Communicate grant.descriptor() and finish using the connection.
qp.close().await?;
let bytes = grant.reclaim().await?;
```

The [driver](../../../rdma-io/src/v3/driver.rs) stops posting and waits for
local retirement. For connections with grants it issues a standard verbs
transition and checks the resulting state: RESET on InfiniBand/RoCE,
ERR on iWARP. Selection uses the actual transport, not a provider name or
vendor ID. This happens once for all grants, never on the payload path.
Unknown transports fail publication. Failed transitions, mismatched states
and query errors prevent release, with one exception for unsupported state
queries described below. The [CM QP owner](../../../rdma-io/src/v3/cm.rs) signals successful
retirement only after its QP destructor runs. Removing a CQ route is too
early: a posting thread may still hold the last strong reference.

**Linux MANA RoCE:** the [provider](../../../rdma-io/src/v3/provider.rs)
accepts one exception for a CM-managed RC QP on device `1414:0003`: a
successful explicit RESET suffices if and only if the subsequent state
query returns `EOPNOTSUPP`. The [userspace provider](https://github.com/linux-rdma/rdma-core/blob/035047aa52f787fb981da5a1f040f6e6d7dbb688/providers/mana/qp.c#L521-L547)
submits the change to the [kernel and hardware](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/hw/mana/qp.c#L724-L806)
before updating its cache. This relies on the acknowledged transition, not
the cached state. It does not replace the local drain, QP destruction or
successful MR deregistration. Unidentified devices still fail closed.

**Linux provider assumption.** The sole QP must stop admitting remote
requests, and the provider must finish accesses before releasing registered
pages. Linux requires [DMA to finish before unmapping](https://github.com/torvalds/linux/blob/v7.0/Documentation/core-api/dma-api-howto.rst#L664-L666)
and [unmaps before unpinning](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/core/umem.c#L50-L65).
For example, [mlx5](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/hw/mlx5/mr.c#L2228-L2240)
stops DMA and [MANA](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/hw/mana/mr.c#L307-L325)
checks hardware MR destruction before releasing user memory. This is
evidence, not a universal userspace guarantee. Neither a QP state query
nor the void `rdma_destroy_qp` call reports whether all inbound DMA ended.
Do not infer hardware qualification from successful setup.

Software-provider examples:

- **RXE:** [RESET](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_qp.c#L562-L599)
  changes state before [disabling and draining the tasks](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_task.c#L257-L283),
  drains queued packets and drops responder MR references.
  [New requests](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_recv.c#L42-L51)
  cannot enter RESET; the [responder](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/rxe/rxe_resp.c#L1514-L1524)
  flushes instead of accessing memory. READ replies copy to packet storage.
  The driver never brings this QP back up.
- **SIW:** explicitly issue [ERR under the exclusive state lock](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_verbs.c#L553-L599),
  even when userspace already reports an error. This synchronizes with
  [receive processing](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_qp.c#L105-L124)
  and [reply processing](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_qp_tx.c#L1174-L1192),
  which require RTS. [Large unsignaled replies](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_qp_tx.c#L260-L275)
  can leave user pages in TCP for retransmission. Conservatively reject
  READ and READ/WRITE grants of one system page or more on iWARP to stay below the
  [page-size threshold](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw.h#L38).
  This is not a verbs size limit. Write-only grants do not supply READ
  replies. Ring protocols separately require immediate data.

All [receipts](../../../rdma-io/src/v3/remote.rs) support `reclaim().await`.
After dropping one, use `qp.reclaim_export(id).await` for a vector,
`qp.reclaim_shared(id).await` for a copy-only buffer or `qp.reclaim_words(id).await`
for a word array. A shared notification persists
across waiter cancellation, even after driver exit. Only after retirement
does a waiter remove the matching entry. No await or registry lock
spans local copy drain or [MR deregistration](https://man7.org/linux/man-pages/man3/ibv_reg_mr.3.html).
Only one waiter can succeed. Failed deregistration retains the allocation
and PD. A peer acknowledgement, elapsed deadline or duplicate ID cannot
authorize reuse.

**Receipt drop does not revoke the key.** After retirement the last
registry owner releases unclaimed grants normally. Losing the route without
proof fails all waiters; unresolved grants are logged and quarantined
when the final owner disappears.

This borrows the [owner-side map and release messages](https://github.com/datenlord/async-rdma/blob/9480131f671eb97ded1ccfd5bb8d7bdc75be66fa/src/rmr_manager.rs#L51-L99)
from async-rdma, but not timer-based reuse. UCX distinguishes
[invalidation completion](https://github.com/openucx/ucx/blob/f9708adbe93b8cb9d4437fc9511dc2de170c7711/src/uct/api/v2/uct_v2.h#L364-L392)
from ordinary deregistration and requires explicit provider and key support.
There is no supported way to invalidate a single live grant yet. The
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

The [public tests](../../../rdma-io-tests/tests/safe_api_tests/one_sided.rs) exercise
release and failure in FD and busy-poll modes:

- **Detached release.** A premature acknowledgement cannot release the
  grant: another READ still succeeds. After shutdown only the owner can
  recover the original allocation, exactly once.
- **Revoked key.** A READ succeeds, the owner deregisters a scoped MR, and
  the same descriptor no longer works. This uses a borrowed registration
  with storage kept alive and no re-registration in that PD.
  RXE reported `IBV_WC_REM_ACCESS_ERR`; SIW terminated the connection and
  reported `IBV_WC_WR_FLUSH_ERR`. A second connection still exchanged data.
- **Interrupted acknowledgement.** Abort after an admitted READ completes
  but before a waiting READ can use its credit. The waiting operation returns
  its untouched buffer. A detached acknowledgement receive retains its slot
  through abort until flushed. The export still owns its PD after driver
  exit. Cancelling the first reclamation waiter does not prevent a later
  waiter from recovering the vector after the driver's barrier.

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

Test dedicated FD, shared FD and busy polling. Race close with direct posting and ticket drop;
exercise a peer with no receives, pending RECV, failed bind and driver abort.
Inject CQ failure, device removal and failed deregistration in a test backend.
Check that every accepted WR is matched once or explicitly quarantined, that
unaffected QPs progress, and that no failed path returns a live DMA buffer.
Run the supported cases on SIW, RXE and MANA; record provider versions.
Passing timing tests alone cannot establish an undocumented DMA barrier.
