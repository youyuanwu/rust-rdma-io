# Graceful stream shutdown

[v3 overview](README.md) | [Current streams](transport-migration.md) | [QP teardown](teardown.md)

**Design for [#99](https://github.com/youyuanwu/rust-rdma-io/issues/99).**
All three streams implement directional shutdown. Their caller-driven
connection drivers drain released streams, including those used by
[tonic](../../../rdma-io-tonic/README.md#supervised-shutdown).
The benchmarks supervise owners, transport shutdown and
driver lifetime. Provider and fault-injection validation remain rollout work.
Upgrade both endpoints together. Keep `rdma_io::v3` and the three concrete
streams. Implement shutdown in the streams using public QP operations.
Use [read-only word publication](#ring-control-region) to cover two
words in one registration. No driver, operation registry, managed-pool or
CM changes. No new executor, background thread or CQ reader.

The [connection driver contract](managed-streams.md#what-changes-from-the-current-shutdown-contract)
replaces `finish()` and adapter handoff for all three protocols.
The wire barriers, capacity calculations
and retirement requirements remain the same.
See [SEND/RECV review fixes](#sendrecv-review-fixes) for the two
shutdown failures reproduced on `fb398ac` and their regression tests.

Disconnecting the QP after draining local writes can interrupt the peer's final reply,
TLS `close_notify` or credit SEND. Picking a different endpoint to close
first just moves the race. FIN ends application data in one direction.
Disconnect also requires knowing which protocol operations and receive
reposts are still possible. Neither proves teardown succeeded.

| Decision | Reason |
|---|---|
| SEND/RECV owns explicit receive tickets and uses messages only. | The stream can stop reposting itself. Keep iWARP and connections without RDMA READ usable. |
| Both rings publish the same eight-byte control region at each endpoint. | A final SEND cannot attest to its own completion. The connector can READ the acceptor's finish word without causing another acceptor SEND. |
| Only the connector initiates graceful QP close. | The acceptor never disconnects while the connector's final operation is pending. Roles do not depend on who shuts down first. |

The word complements FIN rather than replacing it. An RDMA READ does not
tell the reader where EOF falls in the ordered receive queue.

## Application contract

| Operation | Success means | Does not wait for |
|---|---|---|
| `flush()` | All data and padding accepted before the flush completed locally. Both directions remain open. | Peer consumption, a returned credit or EOF |
| Tokio `shutdown()` / futures `close()` | The write side is sealed, accepted data drained and one ordered FIN completed locally. Reads still work. | Peer FIN, a final reply or disconnect |
| Read with nonempty destination | Return bytes in order. Return zero only after peer FIN and all preceding bytes, including a partial record, have been delivered. | Local shutdown or QP retirement |
| Connection driver | [Local success](#what-counts-as-success): complete the stream barrier and QP retirement. Poll from establishment alongside the stream. | Application EOF or stream drop if both FINs were exchanged |
| `stream.abort(&self)` | Request forced QP teardown and wake pending I/O with failure. | A handshake or proof that DMA stopped |

**Both endpoints must keep making progress.** A connection driver can
complete while the reader still holds a partial reply. This is not an
application-level delivery guarantee.

For a SEND/RECV request delimited by EOF, the intended usage is:

```rust
// Client and server run concurrently with their RDMA drivers.
// The caller bounds the whole exchange.
// Client:
let transport = tokio::spawn(client_driver);
client.write_all(request).await?;
client.shutdown().await?;                // does not wait for the reply
client.read_to_end(&mut reply).await?;
transport.await??;

// Server:
let transport = tokio::spawn(server_driver);
server.read_to_end(&mut request_bytes).await?;
server.write_all(response).await?;       // legal after receiving FIN
server.shutdown().await?;
transport.await??;
```

The first poll of write shutdown seals admission, even if it returns
`Pending`. Later nonempty writes fail with `BrokenPipe`. Empty writes post
nothing; zero-capacity reads do not observe EOF. Repeated shutdown calls
join the same transition. Cancelling a shutdown wait neither reopens writes
nor reposts a marker. The connection driver continues independently.

## Revised wire contract

**No backward compatibility.** Both endpoints must use the same stream
protocol and shutdown semantics. This is a deployment requirement, not a
negotiation. Both rings advertise the control region in their existing
setup exchange, with one revised token SEND per direction. No CM private
data, extra setup SEND, version probe or fallback. SEND/RECV still has no
setup message, so a mismatched peer may fail only at shutdown. A missing
FIN is never clean EOF, even if CM reports a normal disconnect.

| Stream | Connector to acceptor | Acceptor to connector | Connector may disconnect after |
|---|---|---|---|
| SEND/RECV | FIN | FIN, DRAINED | Local FIN success and both peer markers |
| Read ring | FIN | FIN | Both FINs and a successful READY read |
| Credit ring | FIN, DRAINED | FIN, DRAINED | Both FINs, both DRAINEDs and a successful READY read |

All markers are plain SENDs without immediate data, in the indicated order
**per direction**. A local marker counts on successful ticket collection,
a peer marker on ordered validation. DRAINED is exactly one byte `0x02`.
Neither DRAINED nor READY gates write shutdown or read EOF.

On SEND/RECV **every nonempty SEND before FIN is data**, including a
one-byte `0x02`. Only the connector interprets the first SEND after peer FIN
as DRAINED, and only if its own FIN was accepted and the length and value
match exactly. Do not scan payloads for markers. FIN is a zero-byte SEND
in either direction. It uses an empty registered view and no SGE, not a
zero-length SGE. Require a real ordered
zero-byte receive completion, including on iWARP; verify this explicitly.
No change to empty messages on raw QPs.

For both rings, FIN is exactly one byte `0x01` in either direction. It
carries no address or key. Reject wrong length, opcode or immediate flags.
Copy the control byte from a completed plain SEND **before** reposting its
slot. Never read payload bytes from a `RemoteWrite` notification slot.
Markers neither consume ring bytes nor advance heads or credits.

### Ring control region

Each endpoint publishes two separate MRs on its connection's PD: the
remote-write-only data ring and a remote-read-only control region. The
control region is **not** carved out of ring capacity. Its two aligned,
independently stored `u32` words start at zero:

| Byte range | Read ring | Credit ring |
|---|---|---|
| `0..4` | Native-endian consumed head | Reserved; remains zero |
| `4..8` | Finish state | Finish state |

Both roles use the same layout. Only the acceptor sets its finish word;
the connector's stays zero. The read ring expands its existing head MR
from four to eight bytes, not two registrations. Credit ring adds one MR
per endpoint. This trades an unused connector word pair for identical
setup, validation and finish offsets. Credit returns remain cumulative
`SEND_WITH_IMM`; credit ring never polls a head.

**Publication.** The old read ring registered only one word. Reading
offset four with that key would be out of bounds. Both rings now use
[`RegisteredWords::register(prepared.pd(), &[0, 0])`](../../../rdma-io/src/v3/remote.rs)
and, after establishment, `qp.publish_words(memory)?`. The receipt gives a
read-only descriptor, checked per-word release stores and the existing
export ID and reclamation contract. `control.store(1, u32::MAX)?` sets
READY at byte offset four without changing the first word. Keep
the registration and backing allocation alive through retirement, including
on cancellation or failed setup. Word indices and the meaning of READY
belong to the streams, not the core. Never update both words by rewriting
an eight-byte snapshot: a late head update must not clear READY.

**Setup token.** Both rings use the same
[32-byte layout](transport-migration.md#wire-contract). Credit
ring grew from 20 to 32 bytes and adopted the read ring's field order. All
multi-byte token fields are little-endian. The new tags distinguish the
formats from the old grants; they are not a negotiation.

| Bytes | Field |
|---|---|
| `0..4` | `03 00 00 00` for credit ring, `04 00 00 00` for read ring |
| `4..12` | Data ring address |
| `12..16` | Data ring capacity in bytes |
| `16..20` | Data ring rkey |
| `20..28` | Control region address |
| `28..32` | Control region rkey |

Prepost the 32-byte token receive first, then notification receives.
Require a plain token SEND of exactly that length with the expected tag
and zero reserved bytes. Preserve protocol-specific data capacity checks.
Decode the control grant as `RemoteRegion::new(addr, rkey, 8, RemoteAccess::Read)`.
Check four-byte alignment, address overflow, distinct keys and disjoint
data/control ranges. These checks cannot authenticate peer permissions or
the actual MR extent. Reject invalid descriptors before issuing any READ.

## Ordering and progress

Track two independent directions and a terminal result, not one `closing`
flag. On one RC QP per stream:

1. **Local write end:** `Open -> Sealed -> FinPosted -> FinComplete`.
   Exclude new data posts and resolve a racing reservation, including
   accepted padding. Collect every accepted data ticket successfully before
   posting FIN. Do not wait for the peer to consume the last data. A
   confirmed `WouldBlock` preserves the pending intent; retry on capacity
   or cooperatively on transient contention. Never replay an ambiguous post.
2. **Remote write end:** `Receiving -> FinSeen -> EofDelivered`. Apply
   receive events in RQ order, including any deferred event, not CQ wakeup
   order. FIN seals only inbound data. Wake the reader; drain the current
   suffix and validated queue before sticky EOF. A duplicate FIN, subsequent
   data or padding, unknown control or observable ordering violation is a
   protocol error. A later failure still fails the connection driver.
3. **Local protocol drain:** keep collecting work, including trailing
   controls after EOF. Repost until the protocol stops receive admission
   or the QP starts closing. Never block notification processing on a send
   ticket. Wake pending readers, writers and drivers on the transitions
   they need. Distinguish a marker accepted by the SQ from its local CQE:
   the peer can respond before the local ticket is polled.
4. **Full disconnect:** only the **connector** requests `qp.request_close()`,
   once the barrier in the table above is satisfied. The acceptor keeps
   progressing until peer disconnect. Either side can abort. The stream
   never calls driver shutdown to finish an individual connection.

### What must drain per protocol

- **SEND/RECV:** collect the SEND FIFO, then reuse a send slot for FIN.
  The acceptor [stops receive reposts](#sendrecv-receive-barrier) and sends
  DRAINED after both FINs. The connector consumes it. If both applications
  write under pressure they must also read; waiting only on two shutdown
  futures cannot create receive capacity.
- **Read ring:** once sealed, stop initiating head refreshes, including
  retries for a cancelled writer. Synchronize with the borrowed sender
  ledger and collect any accepted four-byte READ before FIN. Continue
  publishing the local consumed head for the still-writing peer. Do not
  wait for its head to catch up. The [pipelining, proactive refresh and
  heartbeat](ring-streams.md#read-ring-fast-path) are unchanged while open.
- **Credit ring:** A's FIN forbids more A-to-B data but A must still
  return credits for B-to-A data. Otherwise B can run out of credits while
  sending its reply and never reach FIN. On **peer** FIN stop generating
  credits for that direction: the peer has completed all its data WRs and
  cannot reuse further space. Discard only unposted credit intent. Resolve
  any racing post and collect every accepted credit SEND. After local FIN
  success, peer FIN and this drain, each side posts DRAINED exactly once.
  Do not wait for the peer's DRAINED before sending it. Accept valid credits
  after FIN until peer DRAINED, never afterwards. DRAINED requires both
  peer FIN and at least an accepted local FIN. It promises no more data or
  credit posts, not that the application read every byte. The connector's
  finish READ is still allowed.

For simultaneous close neither FIN depends on receiving one. For credit
ring, neither side can disconnect while the other still owes a credit
completion: that completion precedes the other side's DRAINED post.
For the other streams all payload work precedes FIN.

**DRAINED ordering.** Enforce peer FIN before DRAINED in the same receive
FIFO. Across directions, reject DRAINED if observed before local FIN
submission. When peer FIN is already processed, check for an immediately
available premature marker before posting local FIN; do not wait for one
or read past application data. A blocked credit repost or a credit waiting
for the sender ledger interrupts this check. Resume the ordered receive
queue before posting FIN; otherwise a previously dispatched DRAINED could
be mistaken for a reply. If FIN posting is in progress, resolve its
outcome before validating a racing DRAINED. Acceptance suffices for this
check; local FIN completion is still required for success.

A pending receive ticket does not prove the marker has not arrived.
[`RecvEvent`](../../../rdma-io/src/v3/op.rs) carries no arrival time relative
to local SQ posts. An early DRAINED first dispatched after local FIN
acceptance can look identical to a valid reply. This limits detection,
not the sender's obligation to wait for both FINs.

### SEND/RECV receive barrier

On [SIW](teardown.md#controlled-shutdown), a receive posted after the
peer's disconnect flushed the RQ may never complete. With a managed pool,
even returning the FIN lease can trigger an independent driver repost.
Another message or a memory flag **alone** cannot stop that poster.

The [stream](../../../rdma-io/src/v3/stream/send_recv.rs) uses explicit
receives. Managed receives remain available to other QP users.

1. Use `prepare_connect` / `prepare_accept`, allocate a `RegisteredBufPool`
   on the prepared PD and prepost `op::Recv` tickets with `try_submit`
   before `establish()`. Retain them in posting order. Do not configure a
   managed receive pool on this QP.
2. The reader polls the oldest ticket until write shutdown, release or
   failure triggers [driver takeover](managed-streams.md#sendrecv-hybrid-receive-ownership).
   Both share one ordered queue and repost claim. The reader keeps a
   partial payload until copied, and reposts the
   full slot on consumption, not on lease drop. Post directly, with no
   suspension between admission and saving the ticket. Allow **at most one
   deferred repost**. On confirmed `WouldBlock`, retain the unposted slot
   and return any bytes already copied. Before consuming another receive
   ticket, retry that slot. If still contended, arrange a cooperative wake
   and return `Pending`; `try_submit` registers no waker. Cancelling a read
   preserves the slot. Once posting stops, release it without retrying and
   keep draining accepted tickets. An ambiguous post fails the stream.
   The connection driver retries even if the reader never polls again.
3. Both sides stop data reposts on peer FIN. The acceptor never reuses
   FIN's buffer. The connector normally has a receive left for DRAINED.
   If FIN took the last FIFO entry, the connector uses that completed
   buffer for exactly one DRAINED receive. Resolve this post, including
   retries, before sending a still-pending local FIN. This needs neither
   reader consumption nor another allocation. Never repost DRAINED.
   Write shutdown checks for premature DRAINED before posting its own FIN.
   Only the connection driver waits for and consumes a valid DRAINED.
   No independent refill, lease destructor or split
   writer can post a receive. Keep posted tickets for terminal collection.

```text
Connector                                      Acceptor
send FIN               -------- FIN -------->  consume FIN; stop reposts
consume FIN; ensure DRAINED RQ <--- FIN -----  send FIN
                                               wait for local FIN success
consume DRAINED        <----- DRAINED -------  post once; collect its ticket
after local FIN success ---- disconnect ---->  keep polling through retirement
```

The FINs can cross in either order. Arrows denote wire messages, not CQE
ordering. The acceptor must observe connector FIN **and** complete its own
FIN before posting DRAINED. Stopping on local FIN alone could prevent a
long final reply from arriving. The connector never sends a second marker,
so after its FIN the acceptor needs no new receive to finish the exchange.

The acceptor's last possible repost precedes DRAINED; the connector's
last repost precedes disconnect. Neither waits for unused receives to
flush before disconnect. Abort or a nonconforming peer can still violate
the ordering; use bounded recovery rather than inferring retirement.

**Message-only limit:** the connector cannot prove the acceptor's DRAINED
SEND ticket succeeded. A CM event can overtake a CQE. Collect that ticket
through retirement and fail the acceptor on any error, including a flush.
Another ACK would just move this uncertainty to a different SEND.

### Ring finish barrier

The connector reads **four bytes at offset 4** of the acceptor's
[control region](#ring-control-region). Both protocols reuse the completed
setup token receive buffer for one-byte marker SENDs and then a four-byte
registered slice for finish READs. These operations cannot overlap, so
neither ring needs an additional registration for probes. Check
nonzero negotiated `read_capacity` at establishment on both read-ring
endpoints and on the credit-ring connector. Fail unsupported setup rather
than switching protocols. SEND/RECV needs neither grant nor READ.

```text
Connector                                      Acceptor
exchange FINs; for credit ring also exchange DRAINEDs
                                               validate last inbound marker
                                               stop notification reposts
                                               collect last successful SQ ticket
                                               store READY locally
READ control[4..8]     --------------------->  RNIC responds, no receive WR
collect READY          <---------------------  no acceptor SEND or send CQE
request QP close       ------ disconnect --->  keep grant through retirement
```

1. Each ring progress future owns its ordered receives, repost decisions
   and marker tickets. Classify the last inbound control **before** the
   [usual repost](../../../rdma-io/src/v3/stream/ring_io.rs). It is FIN for
   read ring and DRAINED for credit ring. Stop reposts at that marker.
   Continue collecting prior events, deferred credits and ticket results.
2. The acceptor stores `READY = u32::MAX` exactly once, only after both
   directions' markers are accounted for, no post is provisional, receive
   reposts have stopped and **every** local SQ ticket, including the last
   marker, succeeded. No more SQ posts are legal. Until then the word is
   zero. Immediately before the store, check `qp.close_reason()` and
   locally latched failures. If closure or failure is already observable,
   fail the barrier without publishing READY. The check and store are not
   atomic with CM dispatch. Never publish READY to escape an error,
   cancellation or deadline.
3. The connector waits for the same local conditions, then issues one
   `op::Read::new(sample, peer_control, 4)` at a time. Retain the ticket
   across polls. Only a successful four-byte result of all ones authorizes
   disconnect. On zero, schedule another progress turn under the caller's
   deadline; post at most one probe per turn and never spin inside `poll`.
   Arm the next ticket's waker even when polling otherwise idle FDs.
   Any other value, failed completion or premature disconnect is an error.
   No outstanding READ may be abandoned on the successful path.

The read can race the acceptor's store. Unlike receiving a final SEND,
observing READY on a conforming peer establishes that the peer **already
collected** its last send completion. The connector collects the READ's own
CQE before disconnect. The acceptor does not need to post an ACK or service
a receive for it. Never poll this word during normal traffic. The read-ring
fast path still reads only `0..4`, with one outstanding head READ at most.
The local head can advance independently as buffered bytes are consumed,
even after READY. Neither READ requires an atomic eight-byte snapshot.

The word changes only from all-zero to all-one bytes. Use the documented
[coherent publication assumptions](ring-streams.md#head-publication-and-grant-release);
CPU atomics alone do not give portable RNIC atomicity. Reject mixed samples.
READY is a protocol assertion, not proof of peer honesty, DMA quiescence,
application consumption or eventual CM success.

### Capacity

For SEND/RECV, `D` is the configured **receive data slot count**
(`recv.buffer_count`), not the application pipeline depth. A consumed slot
awaiting repost is unavailable even though it no longer holds unread data.
Allow for `D` unconsumed data records (including a partial record), one
deferred repost and every inbound control. Prepost the entire budget as
full-sized receives; holding an extra buffer outside the RQ does not help.

| Stream | Preposted receives including setup |
|---|---|
| SEND/RECV connector | `D + 3`: data + one deferred repost + FIN + DRAINED |
| SEND/RECV acceptor | `D + 2`: data + one deferred repost + FIN |
| Read ring | One token + inbound pipeline + one FIN |
| Credit ring | One token + both credit windows + FIN + DRAINED |

For example, with `D = 2`, the connector can consume A but fail to repost
its slot before B, C, FIN and DRAINED arrive. Four preposted slots leave
no receive for DRAINED; five suffice. Do not rely on RNR retries: [SIW
terminates on a missing receive](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_qp_rx.c#L445-L451).

Use checked arithmetic and validate the resulting QP, operation and
aggregate shared-FD budgets on both endpoints. Reject overflow at setup.
For example, two seven-record windows need 17 receives, not 16. Grow the
RQ rather than shrink the window. Account for the new depths in the
[benchmark reservations][supervisor].

[supervisor]: https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/streams.rs
Size the explicit receive pool as well as the RQ. Both rings use a single
32-byte setup receive and one-byte notification slots on both endpoints.
One registered byte suffices for either ring marker.
For a shared driver, sum each local endpoint's role-specific reservation.
Reuse freed SQ slots for markers and the final READ; preserve credit and
head-read headroom.
One FIFO RQ is not a reserved control lane. With `D = 1`, for example,
three unread messages and FIN can consume all four connector entries.
Rearming the last buffer before local FIN lets the peer send DRAINED
even if the application never reads again. If local FIN was already sent,
the peer can race the refill; it still must not overrun an iWARP RQ.
SEND/RECV has no negotiated
data window and read-ring pipeline depth does not bound queued doorbells.
Keep normal receive sizing, pacing and timely reposts; the extra slots do
not guarantee progress against an arbitrary producer or a stalled reader.

## What counts as success

Connection drivers report **only this
endpoint's result** using the [existing public QP API](../../../rdma-io/src/v3/qp.rs).
Success requires **all** of:

1. The role-specific barrier completed. All data, marker, credit and READ
   tickets succeeded. Drain the explicit receive FIFO through retirement;
   a successful extra message behind the final marker is a protocol error.
2. `qp.closed()` returned `LocalClose` on the connector or
   `PeerDisconnected` on the acceptor. No local abort, timeout or failure
   was latched before committing success. An abort racing completion wins
   until that point, even if the QP's first close reason is already set.
3. `qp.retired()` succeeded. The barrier progresses independently
   of application reads after sealing, so unread data may outlive disconnect.

**Remote abort is not always observable.** The connector can abort while
the word is still zero. If the acceptor collects its last successful ticket
and publishes READY before its driver reports the disconnect, it can see
the same `PeerDisconnected` and successful retirement as on a clean close.
The same applies to abort after READY but before READ collection. The first
local close reason does not timestamp the peer's decision.
Do not infer peer success from FIN, DRAINED, READY or disconnect. A claim
of bilateral success requires independent successful results from both
endpoints; no extra protocol ACK is implied.

**Independent core limitation:** the [driver](../../../rdma-io/src/v3/driver.rs)
can publish `PeerDisconnected`, fail its reciprocal CM call, log the failure
and still retire successfully. Even a successful driver join cannot identify
that late failure. Neither an earlier marker nor a memory word can report a
future CM error. Track final CM error propagation as a separate core fix.
Do not add a QP shutdown primitive or claim the connection driver verifies unreported
provider results. The control grant extends memory publication only.

Observe faults concurrently with tickets that might never resolve. A
known failure can fail a waiter immediately while supervised cleanup
continues. Do not infer clean EOF from a flush, CM disconnect or driver
shutdown. Drain successful ordered receives before declaring a missing
FIN (`UnexpectedEof`). A missing required DRAINED fails shutdown even after read
EOF. Only unused receives may flush on a clean path. Never suppress failed
data or control completions, including WC 21/vendor 1023.

Ring progress checks the receive FIFO before collecting outbound tickets.
An outbound failure stops admission and fails writers, but progress keeps
draining posted receives without reposting. Successful inbound data and
FIN remain readable; the original outbound failure still fails the
connection driver. If retirement fails and outstanding operations are
quarantined, SEND/RECV drains the ready ordered prefix, not tickets that
can no longer complete. A missing FIN still fails the reader.
All connection drivers register for
stream abort independently of the QP's first close notification. An abort
can therefore fail a pending wait after CM closure without claiming that
the outstanding WRs have retired.

## Ownership and supervision

For [managed streams](managed-streams.md), poll the connection driver from
establishment through retirement. Normal stream drop releases the reader;
the driver resumes shutdown and discards abandoned records without copying.
Dropping an unfinished connection driver aborts the connection.

The [HTTP/2 and TLS pre-handoff deadlock](../../bugs/credit-ring-tls-pre-handoff-deadlock.md)
is a separate flow-control issue. Neither FIN nor post-handoff draining
can unblock upper-layer writes that prevent handoff in the first place.

Keep the RDMA
driver and both peers' protocol progress alive during the entire exchange.

For HTTP/TLS the caller drives a supervisor concurrently. The
[benchmark supervisor][supervisor] uses
one Tokio `JoinSet` entry per admitted transport, bounded by `--connections`.
The task ID identifies the connection; completed tasks are checked before
admitting reconnects. The caller-owned task drives protocol progress
and watches for cancellation even before the adapter is dropped.
Before exposing
each adapter, including on reconnect, reserve a bounded entry with:

- a unique connection ID and a connection driver;
- a cloneable **abort-only** handle targeting that connection, usable
  before, during and after release. It cannot submit, read or hold the
  QP alive. Use a weak reference to [connection state](managed-streams.md#abort-handle-lifetime)
  holding a public `QueuePair`. `stream.abort_handle()` returns
  this capability. On upgrade, latch failure, wake I/O and call `qp.abort()`.
  No private driver reference is needed. Failure to upgrade is not evidence
  of successful retirement;
- separate upper-layer and transport outcomes, plus cancellation and
  join handles for caller-owned connection tasks.

If registration fails, do not expose the adapter. Normal drop publishes
[release](managed-streams.md#shutdown-release-and-cancellation) and wakes
the connection driver, without transferring ownership or spawning a task.
Only after the upper layer relinquishes the reader
may it discard bytes. This cannot synthesize TLS `close_notify` or prove
TLS success. Preserve the adapter's [posted-write BIO flush](../../../rdma-io-tonic/src/stream.rs);
shutdown must still await actual completions.

The HTTP/TLS owner reports its result independently, even if the transport
has already drained. For [HTTP/1.1](https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/h1.rs),
retain and join client connection drivers and server handlers instead of
detaching them. Propagate handshake, request/body and connection errors
rather than only tracing them. A panic, cancellation or missing expected
result fails the run. For [tonic](https://github.com/youyuanwu/net-bench/blob/41f14ace1bf5050cdfdabea71110f33ee465bc4c/crates/rdma-bench/src/grpc.rs),
retain incoming, TLS, server and RPC results where exposed. Fail the run on
any observed error, including errors captured directly at the TLS owner.
`tonic-tls` 0.7.1 logs handshake failures and continues accepting without
yielding those errors to `TlsIncoming::inspect_err`. Neither a clean server
exit nor transport retirement proves TLS success. Label outcomes the
framework does not expose **unobserved** and report only the observed
workload and transport results. If verified TLS success is required,
instrument the TLS owner and require its result; a missing required result
is a failure, not an unobserved optional outcome.

On success, stop admission and reconnects, release upper-layer owners,
and concurrently collect their results and protocol results.
Never wait for all owners to exit before driving connections. Release a
reservation only when its required results have been accounted for.
Then request driver shutdown and check its join and return value. The
[benchmark][supervisor] joins connection
drivers before successful RDMA driver shutdown.
Each endpoint reports its own workload, transport and driver outcomes.
The [cross-VM stream test](../../../tests/e2e/playbooks/stream_smoke.yml)
and [net-bench](https://github.com/youyuanwu/net-bench), not either
stream, require success from both endpoints. A missing endpoint result
fails the run.

## Deadlines and escalation

The benchmark bounds client setup across all attempts to 15 seconds plus
one second per configured connection. Only RDMA setup is retried. Once
connected, the client sets one deadline for warmup, measurement and four
seconds of shutdown. The server starts its four-second budget at the stop
signal independently of the HTTP accept loop. A terminal gRPC incoming
error fails the workload without waiting for existing RPCs to drain.
Owner joins, retirement and graceful driver exit share the
remaining time. A timer for a replaced deadline cannot expire the new
phase. Check the clock again before accepting successful protocol and
driver joins, even when their futures are already ready. On failure the benchmark
signals the per-stream aborts, allows one second for cleanup and escalates
to driver-wide abort, still awaiting the driver result.

1. Bound setup and graceful shutdown with caller-owned absolute deadlines.
   Include active owners that have not released the stream, marker waits, protocol
   progress and retirement. Do not reset the budget on release or retry.
   A half-close alone does not start a peer-response timer; a long reply
   is legal. The core CM timeout does not cover these waits.
2. On timeout, latch failure, stop new work, signal the registered abort
   handles **without waiting for adapter drop**, cancel outstanding setup
   and connection tasks, and keep driving cleanup. Observe task termination
   and late releases without allowing them to clear the failure.
3. A QP abort stops admission but starts **no forced-drain timer**. If
   cleanup exceeds its separate bounded budget, the driver owner calls
   `DriverHandle::abort()` and awaits the driver, not the stalled stream.
   This affects every QP on that driver. Benchmarks own their driver;
   applications sharing one must delegate escalation to its owner and
   cannot promise bounded per-QP retirement. Bound waits for unresponsive
   owners separately; missing results remain failures.

The [driver abort deadline](teardown.md#controlled-shutdown) bounds waiting
for completions, not synchronous provider calls. Never cancel the driver
task as a substitute for abort. Neither a marker nor a timeout proves DMA
quiescence. Retain unread leases, ring grants and active
[copy-out holds](ring-streams.md#receive-copy-boundary) through their last
use. Follow the [reclamation and quarantine rules](teardown.md#safe-public-reclamation).

## Validation

### SEND/RECV review fixes

**Status (2026-12-20):** both fixes were verified locally against `fb398ac`
and committed in `e67b83e`. Neither changes the wire protocol,
queue depths, public API or RDMA core. Physical MANA validation for
[#99](https://github.com/youyuanwu/rust-rdma-io/issues/99) remains separate.

#### FIN consumes the last connector receive

With one configured data slot, let the acceptor send three messages and
FIN before the connector seals writes or releases its stream. All four
receives are now occupied. On `fb398ac`, takeover processed FIN and stopped
reposting before consumption or discard could free a slot. Even reading
all the way to EOF could not restore the missing DRAINED receive.

Across dedicated FD, shared FD and busy poll, all nine exact-exhaustion
cases on RXE stalled with DRAINED posted, and all nine on SIW disconnected
with a connector error. All 18 controls with one receive left succeeded.
The failure also occurred with the default eight data slots and ten
messages followed by FIN.

The [receive barrier](#sendrecv-receive-barrier) now reuses the completed
FIN buffer for one control receive **only** if the connector has no ticket
left. A pending local FIN waits for that post, not for the reader. The
`connector_fin_in_last_receive_leaves_room_for_drained` regression in
[send_recv.rs](../../../rdma-io/src/v3/stream/send_recv.rs) requires both
drivers to retire, including with a live reader that consumes the entire
reply **after** retirement. This is not a negotiated receive window:
if local FIN was already sent, SIW can still fail when a sender overruns
the RQ before the refill.

#### Failed retirement strands the receive drain

On `fb398ac`, a dedicated CQ failure could remove the route and signal
failed retirement while leaving receive tickets quarantined. The driver
waited for those tickets before polling retirement. It stalled in all six
injected cases across RXE and SIW. Without FIN the reader also stalled,
even after delivering the available bytes.

The driver now observes retirement during the [failure drain](managed-streams.md#outbound-failure-and-receive-draining).
Only terminal retirement failure, **not** ordinary disconnect, permits it
to detach an unresolved receive suffix without an explicit abort. It first
preserves the ready prefix across batch boundaries, wakes the reader and
reports the original error. The core retains quarantined DMA storage.

The regression tests `failed_retirement_drains_only_the_ready_receive_prefix`
and `failed_send_drains_reply_even_when_receive_dispatch_is_delayed` model
failed retirement with CQ dispatch paused, allowing the test QPs to be
cleaned up. A separate disposable build injected `IBV_EVENT_CQ_ERR` through
the real event handler on both providers. All ten cases returned a driver
error without caller abort, preserved 0, 4 or 132 available bytes and
returned EOF only with FIN. The RDMA driver still reported quarantine.

### Implemented streams

The [read-ring barrier tests](../../../rdma-io/src/v3/stream/read/tests.rs)
separate publication, CQ dispatch and ticket collection. The acceptor's
word stays zero until it collects its FIN. With READY published, the
connector stays open both while the READ is outstanding and after its CQE
is dispatched. Collecting the result starts disconnect. Aborting instead
fails the connector even if the acceptor cannot distinguish it from normal
disconnect. Both schedules passed on RXE in all three completion modes.

The [SEND/RECV repost test](../../../rdma-io/src/v3/stream/send_recv.rs)
uses independent drivers and one data slot per endpoint. It holds the
registry's free receive operation slot without posting a hardware WR.
While the replacement is deferred, the peer must complete the remaining
data SEND and FIN, plus DRAINED when it is the acceptor. Cancelling two
read attempts must not consume the next ticket. Releasing the slot lets
the reader drain the final bytes and both endpoints finish.

The driver-based version passed in dedicated FD, shared FD and busy-poll
modes on RXE and SIW in both roles. A separate test pauses local CQ
dispatch while an independent peer sends a reply. It injects a failed
SEND, verifies prompt flush failure and preserves the original WC error.
The reader gets the ordered suffix even after a partial read, then EOF
only with FIN. Explicit abort can interrupt the paused drain. Another test
withholds FIN after release, expires a borrowed wait, aborts through the
weak handle and checks shared CQ admission before and after retirement.

On 2026-12-20 an isolated x86-64 QEMU guest used Ubuntu kernel
`7.0.0-1020-azure`, two vCPUs, no external NIC, SIW on a dummy interface,
and `RDMA_V3_TEST_DEVICE=siw0` with `RDMA_REQUIRE_PROVIDER=1`. Three passes
of 24 tests covered the review fixes, blocked writer wakeups,
[concurrent takeover and release](../../../rdma-io-tests/tests/safe_api_tests/send_recv.rs),
zero-byte FIN, invalid controls, RPCs and TLS. SIW reported zero live RDMA
resources after every pass. These are software loopback checks, not
hardware performance or MANA qualification. SIW does not support the
immediate-data operations required by the rings.

### Earlier feasibility probes

**Feasibility probe, not a stream implementation.** A temporary public-API
probe on `950e143` used independent RXE drivers in dedicated FD, shared FD
and busy-poll modes. All nine protocol/mode combinations retired both QPs.
SEND/RECV delivered a one-byte `0x02` payload, FIN and DRAINED in order.
That probe used the earlier 13-byte acceptor FIN and a separate four-byte
finish grant. For each ring the connector read zero while the acceptor deliberately
withheld collection of its final SEND ticket, then all ones after collection
and publication. The acceptor reclaimed the word. This tested the control
exchange, not the revised token and control layout, full data paths,
actual hardware CQE delays, SIW or MANA.

Follow-up probes on the same baseline found:

- Across all three modes, connector abort after posting the READY READ
  and ordinary close were indistinguishable to the acceptor.
- In nine independent-driver RXE runs (three schedules per mode), the
  connector read zero before the acceptor collected its last SEND. On
  abort, driving acceptor CM first exposed `PeerDisconnected` before the
  store. Pausing that driver until after connector retirement and local
  publication gave the acceptor the same observations as clean close:
  no close reason at the check, then `PeerDisconnected` and successful
  retirement. This used a standalone four-byte word.
- In 18 RXE runs (both FIN encodings, three modes, three schedules),
  a pre-FIN poll detected early DRAINED only when already dispatched.
  With dispatch withheld, the ticket was pending just as for a valid
  response. Both later delivered the same plain one-byte `0x02` message.
- With in-memory OpenSSL input, `tonic-tls` logged a failed handshake.
  `inspect_err` saw only the subsequent injected terminal incoming error.
- With `D = 2` and one forced deferred repost, the previous depths hit
  RNR in all six role/mode combinations. The revised depths hit none.
- With a registry lock held for 25 ms, both explicit abort and last
  endpoint drop waited for the lock. Each allocated once even without
  contention. This measured cleanup, not a successful adapter transfer.

### Before rollout

1. Verify zero-byte FIN on RXE and SIW. Send `0x02` as ordinary data before
   FIN. Ordinary QPs must still deliver empty SENDs as messages. For both
   protocols using DRAINED, reject missing, duplicate, wrong-role and
   observably premature markers. Compare a valid reply before local FIN
   completion with an early marker whose dispatch is delayed until after
   FIN acceptance; do not require distinguishing those two histories.
2. Run the EOF-delimited request/reply above in both directions, simultaneous
   shutdown, partial final reads, full queues, wrap padding and a response
   larger than a credit window. Hold a credit SEND or head READ completion
   and assert disconnect cannot start. Check unchanged steady-state WRs.
3. Use independent SEND/RECV drivers. Delay reading a partial reply with
   FIN already queued. Force one deferred repost, fill the data window and
   send all controls without another read poll. Require no RNR or missing
   receives in either role. Repeat contention and cancel the reader; no
   second deferred slot may accumulate. Returning the acceptor's FIN slot
   must not post another receive. Check no repost after
   either side's final inbound marker and no wait for unused receives before
   disconnect. Exercise the SIW disconnect window. Compare RXE receive
   pressure and CPU with the managed-pool baseline at the same depth.
4. Check both 32-byte tokens against independent wire fixtures. Reject old
   tags, invalid capacities, misaligned or overlapping grants, malformed
   markers and missing READ capability. Verify one-byte FIN in both roles.
   Advance the head across wrap before and after READY; check independent
   four-byte reads at offsets 0 and 4 and an untouched credit-ring reserved
   word. Test zero and mixed finish samples and a peer that never sets READY.
   Delay the acceptor's last SEND CQE after the connector receives the
   marker: the word must remain zero. Delay the successful READY READ CQE:
   disconnect must not start. Fail either ticket and require an error.
   Abort the connector while the word is zero. Deliver closure before the
   acceptor's final check: require acceptor failure and no READY store.
   Repeat with CM delivery delayed until after publication. Also abort
   after READY but before READ collection. Every abort must fail the
   connector and rule out bilateral success; do not require the acceptor
   to detect an abort hidden by event ordering. Verify no extra READs
   during data transfer and no grant release on timeout.
5. Delay CM relative to CQEs and vice versa. Cancel waits before and after
   posting. Check exactly one FIN per side, no replay and no double release.
   Test reciprocal CM error propagation separately in the core; a
   stream-level test cannot observe a log-only failure.
6. Check release under contention for allocation-free, nonblocking
   signaling. Drop an unfinished driver and verify abort and failed
   supervision instead. Inject TLS failures before and after server shutdown
   begins. Require a failed run for exposed or instrumented errors. For a
   framework-hidden outcome require `unobserved`, never verified TLS
   success. Separately hold an adapter past the deadline, race abort with
   drop and withhold a terminal CQE. Verify owner cancellation, driver-wide
   escalation, quarantine and no successful report. Exercise all three
   completion modes on supported providers.
7. Keep the [tonic fixture](../../../rdma-io-tests/tests/tonic_common/mod.rs)
   on independent drivers and join connection drivers before either RDMA driver stops.
   Repeat the [MANA matrix](https://github.com/youyuanwu/rust-rdma-io/issues/99)
   without the retired API selector: HTTP/1.1 and gRPC, dedicated and shared
   FD, both rings and SEND/RECV. Require clean exits at **both** endpoints,
   zero request and protocol errors, successful retirement and no leaked
   registrations. Passing loopback tests alone does not close the issue.
