# rrsocket (Rust rsocket): wire protocol and v3 design

`rrsocket` is the native Rust implementation of the rsocket wire protocol.
`rsocket` refers to the librdmacm implementation used as the reference peer.

**Experimental.** The generic CM handshake, prepared remote-write grants,
[v1 header codec](../../../rdma-io/src/v3/stream/rrsocket.rs),
[message codecs](../../../rdma-io/src/v3/stream/rrsocket/wire.rs) and
hardware-independent [send](../../../rdma-io/src/v3/stream/rrsocket/send.rs)
and [receive](../../../rdma-io/src/v3/stream/rrsocket/receive.rs) windows
back the [async stream](../../../rdma-io/src/v3/stream/rrsocket/live.rs)
and [connection driver](../../../rdma-io/src/v3/stream/rrsocket/live/driver.rs).
[MANA loopback](#live-validation-status) passed full-duplex credit rollover.
The existing
[Rust rsocket wrapper](../rsocket/README.md) calls librdmacm directly, so it provides an
independent wire implementation without a separate C test peer. Keep the
credit ring until both mixed pairings pass. The native stream must not
negotiate a native ring tag or fall back to the wrapper.

Target Linux `SOCK_STREAM` over IP-addressed RC with WRITE_WITH_IMM
(RoCE or InfiniBand). This describes [rdma-core v61.0
rsocket.c](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c),
not a standardized ABI. Exclude AF_IB headers, iWARP's separate SEND path,
datagrams, mapped I/O and active keepalive timers. Keep provider workarounds
out of the protocol.

## Connection setup

Both peers send the same **40-byte** `rs_conn_data` layout in RDMA CM
private data. All multibyte fields here are **big-endian**, including both
16-byte scatter/gather entries (SGEs). Encode fields explicitly, without
casting a Rust struct. See [format and save](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L1101-L1147).

| Byte offsets (inclusive) | Field | Meaning |
|---|---|---|
| 0 | version | 1 |
| 1 | flags | Bit 0: sender is big-endian. Bit 1: IOMAP extension present. |
| 2-3 | credits | Initial DATA message limit, `u16`, advertised by this endpoint |
| 4-6 | reserved | Send zeros |
| 7 | target_iomap_size | Scaled mapping count; advertise zero |
| 8-15, 16-19, 20-23 | target_sgl | `u64` address, `u32` rkey, `u32` **entry count** (2) |
| 24-31, 32-35, 36-39 | data_buf | `u64` address, `u32` rkey, `u32` **byte length** of the first receive half |

Match librdmacm's default peer: set bit 1 even with zero mappings. Never use
any advertised mapping extension. Parse the first 40 bytes, allowing
CM padding. Native validation is stricter than librdmacm's version check:
reject a short header, unknown version, unsupported flags,
nonzero reserved bytes, zero credits, an unexpected slot count, an empty
half or overflowing address ranges. Check the table as **32 bytes**, not
two bytes. Never allocate local buffers based on the peer's queue size.

Example: endpoint A is little-endian, with 384 credits, table at `0x1000`, key
`0x11223344`, first 64 KiB at `0x20000`, key `0x55667788`:

```text
01 02 01 80 00 00 00 00
00 00 00 00 00 00 10 00 11 22 33 44 00 00 00 02
00 00 00 00 00 02 00 00 55 66 77 88 00 01 00 00
```

### CM integration in v3

1. **Own event data before acknowledgement.** In [the CM wrapper](../../../rdma-io/src/cm.rs),
   `CmEvent::into_rc_event` validates the ID, copies handshake data before
   acknowledgement and takes ownership of a request's child ID afterward.
   The [v3 event reader](../../../rdma-io/src/v3/cm.rs) consumes the owned
   `RcEvent` and migrates the child. Never retain native event pointers or
   expose private data in logs.
2. **Expose the request before accepting.** Carry the owned `CONNECT_REQUEST`
   data with the child through [driver setup](../../../rdma-io/src/v3/driver.rs)
   to the passive `PreparedQueuePair::request()`. Validate it before `rdma_accept`;
   reject malformed requests without closing the listener. On the active
   side return the response from `ESTABLISHED` through the establishment
   reply. With a managed QP, [librdmacm converts CONNECT_RESPONSE](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/cma.c#L2696-L2720)
   to this event. By then the [active QP is established](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/cma.c#L2365-L2387).
   On a malformed response, fail setup, disconnect and retire the QP;
   it is too late to reject the request. Do not wait for a second header
   on the passive side.
3. **Publish before connecting.** Extend [PreparedQueuePair](../../../rdma-io/src/v3/qp.rs)
   with the same PD checks and [lifecycle-owned exports](../../../rdma-io/src/v3/remote.rs)
   as `QueuePair::publish_shared`. Register separate remote-write grants
   for the two-slot table and the full receive buffer. Prepost receives
   and reserve the write completion lane before sending either CM header.
   The peer can write and disconnect before the local establishment future
   resumes. After a successful ESTABLISHED event, rrsocket can still drain
   those queued receives after peer-initiated retirement. It does not reopen
   posting or infer EOF from CM alone. Ordinary QP setup still requires a
   live QP when collecting the handshake. A timeout, cancellation,
   reject or malformed response must retire the QP before freeing grants.
4. **Send owned parameters.** `establish_with_handshake` passes an owned
   `CmHandshake` through `Control::Establish`. Check lengths before narrowing
   to the CM API's `u8`; build raw pointers only for the synchronous CM call.
   Match [active setup](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L1438-L1469)
   (flow control on, retry count 7, no READ resources) and respect the
   [incoming negotiation](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L1321-L1336)
   on accept. Set `rnr_retry_count = 7` (unlimited receiver-not-ready
   retries) on both connect and accept: each side specifies the **peer's**
   retry policy. Ordinary `retry_count` is ignored on accept. Preserve
   the current no-data `establish()` and READ defaults for other users.
   Keep the CM layer unaware of rsocket field layouts.

## Messages after establishment

Use RDMA WRITE_WITH_IMM, including for empty notifications. Each consumes
one posted receive. The 32-bit immediate is `(opcode << 29) | value` in
**network order**. The [v3 operation API](../../../rdma-io/src/v3/op.rs)
passes raw words: use `to_be()` on submission and `from_be()` on receipt
exactly once. Check the receive opcode, immediate and completion byte length
before changing state. See [message definitions](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L138-L233)
and [CQ handling](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L2007-L2090).

| Opcode | Value (low 29 bits) | WRITE payload |
|---|---|---|
| 0 DATA | Nonzero byte count, **not** an offset | Exactly that many bytes in the current grant |
| 4 SGL | Cumulative message limit | 0 bytes for credits alone, or one 16-byte SGE in the next table slot |
| 7 CTRL | 0 DISCONNECT, 1 KEEPALIVE, 2 SHUTDOWN | 0 bytes |

Reject other operations, including IOMAP_SGL (6), for this profile.
Use a valid peer table descriptor at offset zero for an empty WRITE;
send no payload and do not advance the slot. Never use uninitialized
address/key fields. Empty controls are not SEND_WITH_IMM. The C
[keepalive timer](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L4556-L4569)
actually posts an empty plain WRITE with a local work ID; it needs no reply.

### Two independent limits per direction

- **Messages.** `W_local` is the DATA window we advertise in CM; `W_peer`
  is the window we receive. They need not match. Start `sent = consumed = 0`
  with send limit `W_peer`. Each accepted DATA consumes one credit.
  SGL and CTRL consume receive work requests but no DATA credits. Reserve
  metadata for `W_local` unread records. A full record read advances
  `consumed`; a partial read releases bytes only. Repost notifications
  independently of application reads. Defer credit updates until the
  corresponding receives have been reposted.
- **Credit updates.** [C sends](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L1926-L2005)
  `consumed + W_local` after `floor(W_local / 2)` records have been
  consumed since the last update **or** a half-buffer is available.
  Reset the threshold after either update. For a one-record native window,
  use a threshold of one to avoid sending empty updates continuously.
  C adds two `u16` values as integers:
  `0xffff + 384` gives immediate bytes `80 01 01 7f`, not `80 00 01 7f`.
  Match that widened sum when sending. On receipt accept the carry and
  use the low 16 bits as the **new limit**, not a delta. With wrapping
  `u16` arithmetic, reject an advance greater than
  `sent - (old_limit - W_peer)`, the outstanding DATA count. A zero
  advance can carry a new byte grant. Never order sequence numbers with
  ordinary integer comparisons.
- **Bytes.** Initialize the private send cursor with the peer's CM grant
  (logical slot 0). Each endpoint initially has its second receive half
  available: advertise it in peer slot **1** on first progress, without
  waiting for data or a read. Thereafter advertise fully reusable halves
  alternately in slots 0, 1, ... . Only a descriptor-bearing SGL advances
  the slot. Count bytes copied out in stream order, subtract one half per
  accepted grant and never advertise unread bytes. A local WRITE completion
  releases local storage only; it does not replenish either peer limit.
- **Placement.** Write consecutive DATA at the current grant cursor. Never
  straddle grants, skip a tail or advance to the next grant until the
  current one is full. Even a tail shorter than 2048 bytes must be used:
  the send low-water mark applies to local storage, not the remote grant.
  The [receiver](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L2557-L2581)
  locates bytes with its own sequential cursor, wrapping at the buffer
  end. Neither the immediate nor the completion supplies a byte offset.
- **SGE byte order changes after CM.** Write `addr, key, length` in the
  **recipient's host byte order**, using its CM flag. Suppose little-endian
  B advertises a table at `0x9000`. A advertises its second half at
  `0x30000` by writing `00 00 03 00 00 00 00 00 88 77 66 55 00 00 01 00`
  to **B's** slot 1 at `0x9010` using B's table key. The reverse update
  from B targets A's slot 1 at `0x1010` using `0x11223344`.
  After a 16-byte SGL completion, copy the expected slot through
  [shared memory](../../../rdma-io/src/v3/shared.rs) into private storage.
  Validate bounds and slot availability before use. A completion does
  not prove a destination address or freeze DMA memory. Never follow
  peer data as a local pointer or mutate a live remote-write table.

## rrsocket stream and progress

`RrsocketStream::connect(&handle, addr, config)` and
`RrsocketStream::accept(&listener, config)` return a stream and its
`RrsocketDriver`. Run the connection future alongside the core driver
from establishment, including while the application is idle. Supervise
setup and driver completion with deadlines. `flush` waits for local DATA
completions, not peer consumption. Write shutdown is directional. By default,
dropping the stream requests full close; dropping the unfinished driver aborts.
The `released()` observer reports stream drop, not successful retirement.

`SendWindow::try_write` plans one application call. Each `DataWrite`
identifies a source range in the concatenated input, up to two local
ranges and one remote destination. A local wrap uses two
[FIFO leases](registered-buffers.md#variable-size-local-ranges) and two
stack SGEs in one WRITE. The cursor traverses vectored input without
restarting at each local range. The completion lane returns both leases
in posting order before `completed()` restores the local byte budget.
A `WriteError` includes the already accepted byte
count so the stream can return that prefix and report the fault separately.

`Message::decode` checks ordered receive completions. Route DATA to
`ReceiveWindow::on_data` and confirm successful reposts with `reposted`.
`read_prefix` commits consumption only after a successful copy. Call
`try_update` on startup and after reads, reposts or renewed control SQ
capacity. The driver separates update planning and commit to avoid holding
the shared mutex over verbs. Reads racing with a post count toward the next
update. Route incoming SGLs to `SendWindow::on_credit`, copying from
the requested byte offset in the local table. The [protocol tests](../../../rdma-io/src/v3/stream/rrsocket/protocol_tests.rs)
exercise both windows without a driver or registered memory.

Follow the existing [stream split](../../../rdma-io/src/v3/stream/mod.rs):
`RrsocketStream` handles application I/O, `RrsocketDriver` processes ordered
notifications, reposts, credits and shutdown, and the v3 driver polls the
hardware. The protocol must progress even with no reader or writer polling.
Use separate `rrsocket` state, not the credit ring's offset, fixed-size
record, padding, or final READ logic.

Match [C send policy](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L2797-L2878)
for comparisons, not as a condition for accepting a peer. Require a free
data SQ entry, 2048 local send bytes, a message credit and a nonempty
target. Start each scalar or vectored call at 2048 bytes; double up to
65536 when the remaining input exceeds the current step. Clip each step
to input, free send bytes and remaining target bytes. With a fresh 64 KiB
grant and no stalls, a 64 KiB call produces 2, 4, 8, 16, 32, 2 KiB WRITEs.
Support 65536-byte DATA (`00 01 00 00`); `u16` record lengths are too small.

Keep local send storage independent of the remote cursor. Hold each lease
through local completion. Serialize admission without holding a state
lock over verbs. Commit cursors only for accepted posts. On backpressure
return the accepted prefix or, if none, arm wakeups and return pending.
After partial success surface a later fault through the driver and next I/O;
never retry a possibly posted prefix. Keep uncertain DMA ownership until
retirement. Apply the same rules to control buffers and slot rotation.
On an outbound failure, abort the QP and drain the ordered receive queue
before reporting the original error. An uncertain control WRITE may never
produce a completion, so reporting failure must not wait for successful
retirement. The core driver retains unresolved DMA resources. Successful
stream completion still requires retirement.

Reference defaults are 128 KiB per direction and requested SQ/RQ depths
of 384, with four SQ entries for controls. Account for actual local QP,
CQ and memory budgets; these values are not wire requirements. For example,
eight 384-entry receive queues cannot share a 1024-entry v3 busy CQ.
Reserve SQ space for controls even when DATA is blocked. The reference
[preposts exactly its advertised window](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L950-L959).
The native driver preposts `recv_window + 4` receives for DATA plus
control headroom, so `RrsocketConfig::default().queue_depths()` reserves
384 sends and 388 receives while advertising 384 DATA credits. This is
not a wire requirement or a guarantee against RNR. Budget all physical
receives, but never include extra slots
in credit updates. With `W_local = 32`, 36 posted receives and 16 records
consumed, advertise 48, not 52. Do not silently increase shared CQ limits
or advertise unposted receives.

### Shutdown

Follow [rshutdown](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L3484-L3538).
Order local write shutdown after accepted DATA. Send SHUTDOWN
(`e0 00 00 02`) if still reading, otherwise DISCONNECT (`e0 00 00 00`).
Peer SHUTDOWN ends inbound DATA, not outbound writes. Deliver queued bytes
before EOF and continue processing feedback for the reverse direction.

Peer DISCONNECT, local DISCONNECT or crossed SHUTDOWNs end both directions.
Either role may initiate CM teardown after its accepted DATA and any required
final control complete locally. Do not wait for another control, a native
DRAINED message or an RDMA READ. Drain ordered completions even when CM
disconnect is observed first. A bare CM disconnect is not proof of clean
EOF, even though [librdmacm can report it as EOF](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L4611-L4625).

The reference [updates credits before polling completions](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L2132-L2163),
so an SGL can follow even DISCONNECT. After a one-way SHUTDOWN, still
apply credits for the open direction. After both directions close, retire
late SGL notifications without reopening admission. Keep both the table
and payload registered through [local retirement](teardown.md#remote-access).
Treat a flushed, now-redundant credit update as expected only after
confirming terminal protocol closure. Preserve active-operation errors,
failed DATA or required close controls, and retirement failures. A flush
alone does not establish the cause of shutdown.

By default, dropping the stream while the peer can still write requests a full
close, even after a completed local SHUTDOWN. This matches librdmacm v61's
[rclose](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L3555-L3577),
which calls `rshutdown(SHUT_RDWR)` if still connected. Error reporting differs:
`rclose` ignores that call's result, and `rshutdown` ignores the return value
of its [final send completion wait](https://github.com/linux-rdma/rdma-core/blob/v61.0/librdmacm/rsocket.c#L3524-L3525).
A successful reference close therefore does not prove that every close WRITE
succeeded.

The follow-up DISCONNECT can race with a peer sending its own DISCONNECT
and closing the QP. For this follow-up WRITE only, defer `IBV_WC_WR_FLUSH_ERR`
until ordered receives drain and the QP retires. Require a peer DISCONNECT
control, `PeerDisconnected` and no [late CM failure](teardown.md).
Otherwise report the failure. Never retry the WRITE or count a flush as a
successful local DISCONNECT. All other completion errors remain fatal,
regardless of CM event ordering. Applications expecting no more data can
avoid the race by reading through EOF under a deadline before dropping
the stream.

For frameworks that release the reader as soon as write shutdown completes,
use `driver.drain_on_release(true)` before spawning the connection driver.
On stream drop it seals writes and finishes the normal half-close instead
of requesting a second DISCONNECT. While the peer can still send, the driver
discards abandoned input in bounded prefixes without copying and continues
to return credits. Explicit write shutdown alone leaves the reader intact.
Bound driver completion with a deadline and abort if the peer never closes.
Transport retirement does not verify the contents of abandoned TLS records.

## Live validation status

On 2026-12-27, Azure MANA loopback with rdma-core 61 and the MANA-specific
provider and rsocket compatibility libraries passed both mixed client/server
directions: 524,301 patterned request bytes, write shutdown, 393,233 reply
bytes and EOF. Native wraparound, crossed shutdown and half-close tests
also passed in dedicated FD, shared FD and busy-poll modes. These are
neither stock-library qualifications nor cross-host measurements.

A separate full-duplex attempt with a 13-credit native window and 13
posted receives timed out after 20 seconds with 31 requester and 31
responder RNR notifications. Forced process teardown produced a kernel
warning and an extra reported protection domain. Do not use a forced
timeout as a normal shutdown mechanism.

After reboot, the revised driver advertised the same 13 DATA credits but
posted 17 receives. Both mixed pairings passed again. The [duplex test](../../../rdma-io-tests/tests/rsocket_async_tests.rs)
with a native client and librdmacm server passed three times (0.22, 0.21
and 0.23 seconds). Each trial checked 65,539 one-byte writes **in each
direction** before the larger request, reply and shutdown. Neither RNR
counter advanced and aggregate RDMA resources returned to baseline. The
test now has an in-process deadline for orderly teardown. Since the VM
also rebooted, this does not isolate receive headroom as the sole cause
of the improvement.

### MANA close race versus CM failure

The observed failure was a **work completion error**, not a reported
RDMA CM disconnect failure. Cross-host MANA testing reproduced client
WC 21/vendor `0x3ff` with eight dedicated-FD connections, 4,097-byte
echoes and depth 16. The
failed WRITE was the follow-up DISCONNECT after successful SHUTDOWN;
the peer DISCONNECT and CM event had both arrived. `PeerDisconnected`
means the peer initiated CM teardown, not that CM failed. The timing
does not establish the cause of the WRITE error.

MANA defines `0x3ff` as the [hardware error range
maximum](https://github.com/linux-rdma/rdma-core/blob/v61.0/providers/mana/gdma.h#L287-L289),
not a [flush](https://github.com/linux-rdma/rdma-core/blob/v61.0/providers/mana/cq.c#L386-L395).
An experimental exception for this code was rejected because the result
depended on when CM stopped admission. In the same experiment, waiting for
EOF before drop passed six eight-connection and three two-connection
dedicated-FD repetitions plus two-connection SharedFd and busy checks
without invoking the exception.

On 2026-12-27, a review of 1,018 archived client and server logs from
four net-bench campaigns (`rrsocket-mana`, `credit-regions`, `small-pipeline`
and `rsocket-matched`) found no `CM disconnect failed` or
`timed out waiting for CM disconnect` messages. Three client logs recorded
WC 21/vendor `0x3ff`: two runs failed and one experimental run logged it
at debug level and returned success under the rejected exception.
These are log counts, not a failure rate.

The [late CM failure check](teardown.md) addresses a separate case found
in code review. A [local lifecycle test](../../../rdma-io/src/v3/remote.rs)
injects `CmFailure` after `PeerDisconnected` and verifies that the failure
remains observable even when DMA retirement succeeds. This case was not
observed on the VMs.

### gRPC connection release

In a separate cross-host gRPC investigation on 2026-12-27, five SharedFd
connections reproduced client WC 21/vendor `0x3ff` on the second DISCONNECT
after SHUTDOWN. The peer DISCONNECT and CM disconnect were observed, with no
CM failure. Both roles sometimes posted a second close in successful runs.

With drain-on-release enabled on both endpoints, all 25 instrumented trials
passed. None of the 180 endpoint traces across 90 connections posted a second
close. Twelve uninstrumented trials also passed. Together they completed
2,424,823 RPCs across SharedFd, dedicated FD and busy polling. A separate
[one-credit test](../../../rdma-io-tests/tests/safe_api_tests/rings.rs)
checked that a peer could finish a reply larger than the window after a
partially read record was abandoned, with and without explicit write shutdown.

### FIFO send storage

On 2026-12-27 the registered lease, wrapped vectored WRITE, half-close,
both mixed-peer directions and duplex rollover tests passed on MANA.
Cross-host `rrsocket-busy` comparisons against `78a0bbb` used two
connections, alternating build order, one second of warmup and three
measured seconds per run. Both endpoints used the same build.

| Echo / depth | Workers per endpoint | Pairs | Original echoes/s | FIFO echoes/s | Client CPU us/echo, original to FIFO | FIFO throughput wins |
|---|---:|---:|---:|---:|---:|---:|
| 64 B / 256 | 1 | 6 | 969,735 | 1,236,671 | 1.031 to 0.809 | 6 |
| 64 B / 256 | 2 | 6 | 1,256,385 | 1,391,017 | 1.553 to 1.407 | 5 |
| 64 KiB / 4 | 1 | 8 | 9,201 | 9,080 | 108.60 to 110.36 | 4 |

Values are medians of individual runs. The 40 runs completed 88,814,464
echoes without reported errors. FIFO improved deep small-message throughput;
the large-message control showed no consistent change.

## Implementation and acceptance gates

1. Test generic CM request/response round trips, empty data, acknowledgement
   lifetime, rejected children, cancellation and early writes to prepared
   grants. Existing streams must still establish without private data.
2. Test codecs against the bytes above, including padded and truncated CM
   data, both descriptor byte orders, credit rollover and invalid advances.
   Exercise partial reads, a stall with a sub-2048-byte grant tail, distinct
   peer table addresses, extra receive headroom, stalled reposts, exhausted
   slots and failed posts. Test late SGLs after half-close and full close,
   crossed shutdowns and both orders of terminal control and local flush.
3. Write interoperability tests in Rust using the [existing async rsocket
   tests](../../../rdma-io-tests/tests/rsocket_async_tests.rs) as a model.
   Exercise both mixed pairings below with deadlines, patterned duplex
   traffic over repeated wraps, more than 65536 DATA records, asymmetric
   queues, half-close with a reply, and immediate close after the last
   reply. Vary native queue depths first; no wrapper changes are needed
   for basic interoperability. Drive wrapper I/O when progress is needed:
   its [poller](../../../rdma-io-rsocket/src/driver.rs) watches sockets
   with waiters, not idle streams. Check payloads and byte counts, not
   EOF alone, including on abort. Verify WRITE_WITH_IMM completion lengths
   for empty controls, descriptors and DATA on RXE or hardware. A skipped
   device test or successful build does not qualify.
4. Benchmark all four pairings with matched loads. Record the exact loaded
   librdmacm version and patches; [prior scaling results](../rsocket/README.md#connection-scaling-and-blocking-overhead)
   do not establish a minimum working version. Report requested and
   effective queue depths separately. For reference-side configuration
   and reporting, extend the Rust wrapper using the existing bindings:
   set `RDMA_SQSIZE` and `RDMA_RQSIZE` before connect or listen, and
   query them on connected or accepted streams. These are librdmacm's
   queue sizes, not necessarily hardware allocations. Only then consider
   removing the custom credit ring and migrating its callers.

| Client | Server | Purpose |
|---|---|---|
| `rrsocket` | `rsocket` | Verify native connection initiation and data exchange |
| `rsocket` | `rrsocket` | Verify native acceptance and data exchange |
| `rrsocket` | `rrsocket` | Verify native end-to-end behavior |
| `rsocket` | `rsocket` | Establish the librdmacm baseline |
