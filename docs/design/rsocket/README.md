# rsocket: a Rust byte stream over librdmacm

**Status:** Experimental. The [shared bindings](../../../rdma-io-sys/build.rs),
[synchronous Rust API](../../../rdma-io-rsocket/src/lib.rs) and
[Tokio driver and streams](../../../rdma-io-rsocket/src/driver.rs) are implemented.

```sh
cargo build -p rdma-io-rsocket
cargo build -p rdma-io-rsocket --no-default-features  # synchronous only
cargo test -p rdma-io-sys --lib
# Requires a local software RDMA provider to run the connection tests.
cargo test -p rdma-io-tests --test rsocket_tests --test rsocket_async_tests
```

The [integration tests](../../../rdma-io-tests/tests/rsocket_tests.rs) passed
on local RXE with a [C peer](../../../rdma-io-tests/tests/rsocket_peer.c)
in both roles. They also cover nonblocking I/O, half-close, ring wraparound
and draining already queued children. The isolated drain test checks open
descriptor counts before process exit; it does not prove race-free teardown.
The [Tokio tests](../../../rdma-io-tests/tests/rsocket_async_tests.rs) exercise
both modes on a current-thread runtime, including multiple connections,
half-close, idle listener wakeups, cancellation and driver shutdown.

## Decision

Evaluate Linux `SOCK_STREAM` rsockets in a new `rdma-io-rsocket` workspace
crate. Keep the [native v3 streams](../rdma-io-v3/README.md) in `rdma-io`.
The two crates share low-level bindings but neither depends on the other.
An rsocket peer speaks librdmacm's protocol, not TCP or any of our
SEND/RECV, credit-ring or read-ring protocols.

Use rsocket as an **experimental interoperability and benchmark transport**,
not a replacement for v3. The [RXE transfer tests](#compatibility-results)
passed, but [closing a listener with queued connections](#listener-shutdown)
leaked native resources. Keep server support experimental until that is
resolved. Unlike v3, librdmacm owns the queue pair, completion queue,
registered buffers and protocol progress. Its socket handle cannot be
plugged into the v3 completion driver.

## Compatibility results

On **2026-12-21**, both endpoints ran on one Ubuntu 24.04 host, kernel
`7.0.0-1020-azure`, with `librdmacm1t64` and `rdmacm-utils` version
`50.0-2ubuntu0.2`. `rdma res show cm_id` showed the listeners on `rxe0/1`
(Soft-RoCE). Both processes exited successfully in each case.

| Tool | Additional mode | Payload | Count (`-C`) |
|---|---|---|---:|
| `rstream` | Default | 64 B, 4 KiB, 64 KiB | 10 each |
| `rstream` | Blocking (`-T b`) | 64 B | 1,000 |
| `rstream` | Polling (`-T a`) | 4 KiB | 1,000 |
| `rstream` | Nonblocking (`-T n`) | 64 KiB | 100 |
| `rstream` | RDMA address resolution (`-T r`) | 4 KiB | 100 |
| `riostream` | Mapped writes | 64 B, 4 KiB | 10 each |
| `riostream` | Mapped writes | 64 KiB | 100 |
| `rping` | Native RDMA control (`-V`) | 64 B | 5 |

Both stream tools used `-I 1 -T v` for payload verification. These were
correctness checks, not performance measurements or tests of Tokio.

**Earlier result (2026-03-14):** On kernel `6.17.0-1008-azure` with
rdma-core 50.0, `rstream` reported connection resets on both SIW and an
out-of-tree RXE build. `riostream` passed at 64 B but timed out at 4 KiB
and above. Native `rping` passed. The cause of the difference is unknown.
The new result covers RXE only; SIW, physical NICs and cross-host operation
were not retested.

### Reproduce the RXE check

On Ubuntu 24.04, `librdmacm-dev` provides `<rdma/rsocket.h>`,
`librdmacm1t64` provides the runtime, and `rdmacm-utils` provides the tools.
Use `rdma link show` and `ip -br addr` to find the IPv4 address of the
netdev associated with the active RXE link. Set `ADDR` to that address
in both terminals, not `127.0.0.1`. Choose an unused port.

```sh
# Terminal 1: start the server first.
timeout 30s rstream -b "$ADDR" -p 43722 -S 4096 -C 1000 -I 1 -T v -T a
```

```sh
# Terminal 2: check the listening device, then run the client.
rdma res show cm_id
timeout 10s rstream -s "$ADDR" -p 43722 -S 4096 -C 1000 -I 1 -T v -T a
```

Expect a transfer summary and exit status zero on **both** endpoints.
Match size, count and mode on both sides for each row. For mapped writes,
replace `rstream` with `riostream` and omit `-T a`. Do not use `-T s`:
that selects ordinary TCP. For the control, run `rping -s -a "$ADDR" -p
43715 -S 64 -C 5 -v -V` and its client with `-c` instead of `-s`.

## How the stream works

The [rdma-core v50.0 implementation](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c)
uses RDMA CM to connect a reliable connected queue pair. Connection private
data supplies the initial receive space and credit information. Each side
maintains a registered send buffer, a receive ring and a shared send/receive
completion queue.

1. `rsend` needs local send resources, a message credit and space in the
   peer's advertised buffer. It can split one call into several transfers.
2. On RoCE, a WRITE with immediate data places bytes in the remote ring
   and delivers an operation and byte count to the receiver. The iWARP
   path uses a WRITE followed by an inline SEND for notification. Both
   paths consume a receive work request (WR). librdmacm
   [pre-posts](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L946-L954)
   and [reposts](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L2079-L2087)
   these WRs. On RoCE, an empty notification queue can still cause
   receiver-not-ready (RNR) retries even when the ring has space.
3. `rrecv` processes completions and **copies** available bytes from the
   ring into the caller's buffer. Direct placement into the ring does not
   make the socket API zero-copy. Reads need not match write boundaries.
4. The receiver replenishes message credits and advertises reusable ring
   space in half-buffer segments. These are distinct limits: a sender can
   have message credits but nowhere to write. See the
   [ring comparison](../rdma-transport-comparison.md#rsocket-ring-buffer).

`riostream` exercises a different interface. `riomap` publishes a mapping
and `riowrite` writes at an offset. The example watches a marker in local
memory; there is no `rioread` function in the
[public header](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.h).
Mapped I/O is **out of scope** for the Rust stream. A borrowed `&mut [u8]`
cannot guarantee that remote writes stop when the borrow ends.

## Crate layout and binding generation

```text
rdma-io (native v3)       rdma-io-rsocket (socket API)
        |                           |
        +-----------+---------------+
                    |
               rdma-io-sys
                    |
           libibverbs + librdmacm
```

`rdma-io-rsocket` owns the safe synchronous API. The default `tokio` feature
adds the async adapter and driver. Disable default features for a
synchronous-only build. Selecting rsocket is a
dependency choice, not a feature on `rdma-io`.

The **single bindgen invocation** in [rdma-io-sys/build.rs](../../../rdma-io-sys/build.rs)
includes `<rdma/rsocket.h>` in the same translation unit as
`<infiniband/verbs.h>`, `<rdma/rdma_cma.h>` and `wrapper/wrapper.h`.
The rsocket header itself includes both RDMA headers. C include guards
handle the overlap in one pass; separate passes would parse them again
and could generate distinct Rust types for the same C declaration.
Follow the [binding design](../Bindings.md): one `OUT_DIR/bindings.rs`,
one crate-root export surface and no per-header features. `librdmacm`
already exports the functions; no separate sys crate or `-lrsocket` is needed.

Keep the rsocket allowlists separate from the existing verbs and CM
patterns **on the same builder**. The `rdma_.*` function pattern misses
`rsocket` and its peers, while `r.*` would pull in unrelated libc functions.

| Group | Explicit additions |
|---|---|
| Lifecycle | `rsocket`, `rbind`, `rlisten`, `raccept`, `rconnect`, `rshutdown`, `rclose` |
| Stream I/O | `rsend`, `rrecv`, `rread`, `rwrite`, `rreadv`, `rwritev` |
| Readiness and controls | `rpoll`, `rfcntl`, `rsetsockopt`, `rgetsockopt`, `rgetsockname`, `rgetpeername` |
| Constants | `SOL_RDMA`; the existing `RDMA_.*` pattern covers the socket option names |

Extend the existing bindgen type blocklist and `libc` imports together.
Reuse `sockaddr` and `socklen_t`, add `pollfd` and `nfds_t` for `rpoll`,
and `iovec` for vectored I/O. Only add `msghdr` if message-based calls
are introduced later. Callers should pass `libc` types without casts.

## Rust interface

The synchronous listener and stream support blocking and nonblocking I/O.
The listener's `is_accept_ready()` checks the queue with `rpoll(..., 0)`
without consuming a connection. The API does not expose datagrams, raw
memory mappings or an untyped socket-option API.

| Layer | Responsibility |
|---|---|
| `RSocketListener` | Bind a `SocketAddr`, listen and accept owned streams. |
| `RSocketStream` | Connect, query addresses, implement `std::io::Read` and `Write`, and expose explicit shutdown. |
| `RSocketHandle` | Connect and bind through the associated driver. |
| `AsyncRSocketListener` / `AsyncRSocketStream` | Async accept and Tokio `AsyncRead` / `AsyncWrite` over nonblocking streams. |
| `RSocketDriver` | Share one readiness loop across the listeners and streams registered through its handle. |

### Handle ownership and I/O

- Keep the C handle private. Transfer ownership on successful accept and
  close exactly once with `rclose`, including on setup failure. Do not use
  `OwnedFd`, `close`, `dup` or a normal socket wrapper for an rsocket.
  Do not infer thread safety from the integer representation.
- Use `rfcntl` with `F_GETFL` and `F_SETFL` to preserve flags when enabling
  `O_NONBLOCK`. Set it explicitly on accepted streams too. Keep variadic
  calls and pointer conversions inside the FFI boundary.
- Return short reads and writes as reported. A successful write means local
  acceptance, not remote consumption; `flush` must not promise a peer
  acknowledgement.

### Receive errors and EOF

On the [RXE test host](#compatibility-results), all three probes delivered
the queued `hello` payload before `rrecv` returned zero into a nonempty
buffer. The failed sends used test-only changes to the local queue pair.

| Peer or local condition | `rpoll` events | First `SO_ERROR` | Second `SO_ERROR` |
|---|---|---|---|
| Graceful peer shutdown | `POLLIN` + `POLLHUP` | 0 | 0 |
| Peer exited, send retry count reduced from 7 to 1 | `POLLIN` + `POLLERR` | `EIO` | 0 |
| Local queue pair forced into error with a send outstanding | `POLLIN` + `POLLERR` | `EIO` | 0 |

Use the same receive rules for synchronous and async streams:

1. Return immediately for an empty destination without changing stream state.
   Return queued bytes before any deferred terminal error. `WouldBlock`
   is not EOF.
2. Give the stream one serialized path for reading and caching errors across
   both directions. `rgetsockopt(SOL_SOCKET, SO_ERROR)` **clears** the
   [native error](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L3865-L3869).
   Record `POLLERR` and preserve the first error even if a writer or the
   poller observes it before the reader. Never discard a failed option query.
3. On a zero-byte receive into a nonempty buffer, check the cached error
   and, if none, query `SO_ERROR`. Surface a pending error, or an I/O error
   for unexplained `POLLERR`. Report EOF only with no failure indication.

With default retries, a send after abrupt peer exit still left the reader
at `WouldBlock` with `SO_ERROR == 0` after 42 seconds. Checking `SO_ERROR`
does not detect a silent peer. Applications needing bounded waits must
enforce deadlines and distinguish timeout from EOF.

### Tokio driver and polling modes

`AsyncFd` on the public handle would miss data events. In v50.0,
[`rpoll`](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L3190-L3355)
checks listener and connection state, processes completions and arms an
internal completion-channel fd for connected streams. Use `rpoll` rather
than depending on private struct layouts. Tokio schedules the driver and
the application tasks; Rust wakers connect the two.

The application explicitly spawns `RSocketDriver::run()`. Choose one
`RSocketDriverMode` per driver. Both modes share the registration table,
readiness handling and shutdown protocol.

```rust
use rdma_io_rsocket::RSocketDriver;
use tokio::io::AsyncWriteExt;

let (handle, driver) = RSocketDriver::new()?;
let progress = tokio::spawn(driver.run());
let result = async {
    let mut stream = handle.connect(addr).await?;
    stream.write_all(b"hello").await?;
    stream.shutdown().await
}.await;
handle.shutdown();
progress.await??;
result?;
```

Use `RSocketDriver::with_mode(RSocketDriverMode::BusyPoll)` instead of
`new()` to opt into busy polling. Servers call `handle.bind(addr).await?`
and `listener.accept().await?` on a mutable listener. Enable Tokio time
for the blocking mode's accept timer.

| Mode | Where the loop runs | Wait strategy |
|---|---|---|
| `Blocking` (default) | One `tokio::task::spawn_blocking` task per driver | `rpoll(fds, n, -1)` including a control `eventfd` |
| `BusyPoll` (opt-in) | The async driver task itself | Bounded `rpoll(fds, n, 0)` scans, then `tokio::task::yield_now().await` |

**Blocking.** `run()` moves the entire poll loop into `spawn_blocking` once,
not once per socket, operation or wakeup. The async driver task batches
stream registrations while awaiting the blocking task's `JoinHandle` and
propagates both join failures and polling errors. No additional task or
thread is needed for batching. The poll loop occupies a Tokio blocking
pool thread for its lifetime, even on a current-thread runtime.

```text
Tokio async tasks                           Tokio blocking pool
  publish stream interest, notify driver
  yield once, signal eventfd       -------> drain eventfd and rebuild poll set
  retry nonblocking I/O            <------- wake ready readers and writers
```

After a connected stream registers a read or write waiter on `WouldBlock`,
the first registration notifies the driver. The driver yields once so other
tasks can join the batch, then clears the batch flag **before** signaling the
nonblocking `eventfd`. Registrations racing that signal can start a new
batch. There is no periodic timer, worker-side `rpoll` scan or retry loop.
Connect, accept, shutdown, deregistration and attempts to use a socket in
an active poll snapshot bypass batching and signal immediately.

The eventfd has a separate flag. The first signal sets it and writes the
fd. Other signals while the flag is set share that wakeup. The poller
drains the fd, then clears the flag **before** rebuilding the snapshot.
Earlier changes are included in the next scan; later changes can signal
again. The control fd stays registered even when no socket is waiting.

This wakeup path was verified on the [RXE test host](#compatibility-results).
With an idle rsocket listener and an ordinary Linux `eventfd` in the same
`rpoll(..., -1)` call, a write after 50 ms woke the caller at 50 ms. Only
the `eventfd` reported `POLLIN`. This works because `rpoll` passes ordinary
descriptors through to `poll`, not because `poll` understands rsockets.

**Listener wakeups.** The control fd test does not establish timely accept
readiness. In [v50.0](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L3224-L3295),
`rpoll` checks the accept queue but waits on the CM channel. The internal
listener service can consume the CM event before it queues the child.
With a client connecting after 120 ms and no other traffic, `rpoll(-1)`
reported readiness **5,005 ms and 5,003 ms after connect**. A nominal
20 ms `rpoll` call also took 104 ms in one run.

In `Blocking` mode each pending `accept()` owns a 20 ms Tokio timer.
On expiry it signals the shared `eventfd` so `rpoll` rechecks readiness
and the task can retry nonblocking `raccept`. Completing or cancelling
the future drops its timer and unregisters its wait. This ties the timer
to the operation without a separate timer task. Periodic `eventfd` writes
in the native probe reduced the measured lag to 17.3 and
17.4 ms. This is a recheck interval, not a latency guarantee. `BusyPoll`
already scans listeners and needs no timer.

**BusyPoll.** No blocking-pool thread or control fd is needed for polling.
Rebuild the poll set and yield between scans. With no pending interests,
await a Tokio `Notify`. With a pending read on an
idle connection, `yield_now()` lets other tasks run but leaves the driver
runnable: it can still consume a full CPU. Never call blocking `rpoll`
on an async worker.

In rdma-core v50.0, [blocking stream I/O](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L2162-L2181)
and [blocking `rpoll`](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L3334-L3355)
already spin for about 10 microseconds by default before sleeping
(`/etc/rdma/rsocket/polling_time`). A zero timeout checks the set **once**
and returns immediately. The caller supplies the busy loop.

### Async readiness and teardown

1. Try nonblocking I/O and register the waker on `WouldBlock` under the
   same per-socket lock used to take a poll snapshot. `rpoll` checks
   readiness before sleeping. No snapshot can race between the attempt
   and registration. Keep independent read and write waiters.
2. Treat readiness as a reason to retry, not a completed operation. For a
   pending connect, check `SO_ERROR` before reporting success. On error or
   hangup, wake both directions and apply the [receive rules](#receive-errors-and-eof).
3. Each snapshot retains the specific socket by `Arc`, preventing handle
   reuse. Mark it as polling and release its lock before entering `rpoll`.
   A task that needs the socket meanwhile requests a retry and interrupts
   the snapshot instead of racing native I/O against `rpoll`. The driver
   clears the mark and wakes waiters outside the lock. A failed poller
   stops the driver and wakes pending operations with an error.
4. Retire the registration before closing. In v50.0,
   [`rshutdown` and `rclose`](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L3480-L3570)
   can wait for sends even on a nonblocking stream. Move blocking teardown
   off both Tokio workers and the shared poller. Explicit shutdown reports
   its result; dropping a future must not abandon ownership or race a close.

`AsyncWrite::poll_shutdown` transfers the stream to a blocking job for
`SHUT_WR`. The job restores the stream and wakes both directions even if
the caller cancelled the shutdown future. Final close runs on the blocking
pool after the last snapshot releases the socket. Joining the driver is
not a barrier for separate close jobs.

**Cancelled waits.** Give owned connect and accept futures a registration
guard that unregisters their own wait on drop. Tokio's `AsyncRead` and
`AsyncWrite` traits provide no such callback. In a Tokio 1.54.2 `select!`
probe, cancelling a pending `read` left the waker stored on the live reader
with no further calls to `poll_read`.

Keep at most one replaceable waiter per stream direction. Remove it on
readiness, successful retry, error or stream drop. In `BusyPoll`, after
256 scans of a socket without progress, atomically take its waiters and
wake them once for a retry. A live operation can re-register; an abandoned one
cannot keep the driver spinning. Never silently expire a waiter or remove
a newer registration. In `Blocking`, an idle waiter can stay parked until
an event, replacement or teardown without spinning.

### Listener shutdown

`rclose(listener)` is insufficient on the tested library. The native
[accept service](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L1295-L1345)
allocates children before `raccept` returns them to Rust. The
[cleanup path](https://github.com/linux-rdma/rdma-core/blob/v50.0/librdmacm/rsocket.c#L1044-L1095)
closes the queue descriptors without reclaiming queued children.

RXE device counts from `rdma res show rxe0`, with clients closed after
each trial in the same server process:

| State | CM IDs | QPs | CQs | MRs |
|---|---:|---:|---:|---:|
| Baseline and after normal accept and close | 0 | 1 | 1 | 0 |
| One listener closed with one queued child | 1 | 2 | 2 | 3 |
| After repeating once | 2 | 3 | 3 | 6 |
| After server process exit | 0 | 1 | 1 | 0 |

For both listener APIs, stop admitting new Rust accepts, retire any poll
registration, then drain `raccept` in nonblocking mode until `WouldBlock`.
Close each unclaimed child exactly once, including any accepted just as its
future was cancelled. Report unexpected drain errors. This is **mitigation,
not a race-free fix**: the native service can queue another child between
the last drain and `rclose`. Run backlog experiments in isolated processes.
Do not claim leak-free server shutdown until a supported way to stop native
admission or a verified upstream fix passes the resource tests below.

### Driver shutdown

Call `handle.shutdown()` and await the driver task
before shutting down Tokio, including on application errors. Shutdown is
idempotent: stop accepting registrations, signal the control `eventfd`
or async command channel, wake pending operations with a shutdown error
and release poll snapshots before returning. Keep a shutdown guard in the
async `run()` future so cancellation also signals the blocking loop.
Dropping a `JoinHandle` detaches the task; `abort()` cannot stop a running
blocking closure.

**Pool capacity.** [Tokio recommends dedicated threads for persistent
loops](https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html).
This design uses Tokio's pool to avoid managing threads directly. Share
drivers across connections and leave capacity for socket teardown and
other blocking work. The polling loop must be able to exit without waiting
for another job queued on the same pool.

### Native polling measurements

On 2026-12-21, a temporary C harness used the [same RXE host](#compatibility-results)
and one connection. Each endpoint ran in a separate process with its I/O
thread pinned to a different physical core (logical CPUs 2 and 4). The
harness rotated mode order across five runs. These are medians of the
per-run **mean round-trip times** and bulk rates, not one-way or tail latencies.

| Wait strategy | 64 B RTT | 4 KiB RTT | 64 KiB bulk | Idle receiver CPU |
|---|---:|---:|---:|---:|
| Blocking `rsend` / `rrecv` | 37.80 us | 59.29 us | 2.20 Gbit/s | 0.07% |
| Retry `MSG_DONTWAIT` directly | 21.58 us | 49.33 us | 2.18 Gbit/s | 99.98% |
| `rpoll(..., -1)` on `EAGAIN` | 43.50 us | 61.59 us | 2.18 Gbit/s | 0.11% |
| Repeat `rpoll(..., 0)` on `EAGAIN` | 21.47 us | 49.26 us | 2.29 Gbit/s | 99.99% |

- **Latency:** After warmup, time 10,000 ping-pongs at 64 B and 4,000 at
  4 KiB on the client, with one request outstanding.
- **Bulk:** Send 64 consecutive 64 KiB transfers, then return the same amount.
  Repeat eight times. Count bytes in both directions over elapsed client time.
- **Idle CPU:** Separately, delay the sender for 120 ms once per mode.
  Divide receiver process CPU time by elapsed wall time during the wait.
  One fully occupied logical CPU is 100%.

Compared with blocking `rpoll`, busy `rpoll` reduced mean RTT by **51% at
64 B** and **20% at 4 KiB**, but occupied a CPU even while waiting for data.
The bulk results overlapped across runs. Direct retries and busy `rpoll`
had similar single-connection latency. This test had no separate reactor
thread, Tokio scheduling or v3 baseline. The comparisons below include
those costs for [one connection](#tokio-stream-echo-vs-v3) and
[multiple connections](#connection-scaling-and-blocking-overhead).

## Tokio stream echo vs v3

The `default` in the historical commands below meant dedicated `fd` for
native v3 and `blocking` for rsocket. Run those commands at the recorded
revisions, not in this checkout. For new comparisons use the
[net-bench flavors](https://github.com/youyuanwu/net-bench#comparisons-scaling-and-experiments)
`rdma`, `rdma-busy`, `rdma-send`, `rdma-send-busy`, `rdma-credit`,
`rdma-credit-busy`, `rsocket` and `rsocket-busy`.

**On local RXE, busy polling made rsocket competitive for small echoes.
Blocking rsocket used more client CPU per request than native v3 FD at
every tested load.** These results are not hardware RDMA measurements.

On 2026-12-21, revision `2a90be2`, the [local runner](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md#local-rxe-stream-comparison)
used the same release `stream-echo` workload for all four transports on
the [RXE host](#compatibility-results) (AMD EPYC 7763). Each endpoint ran
one Tokio worker on the multithread runtime. The server process was pinned
to CPU 4 and client to CPU 6, on different physical cores. There was one
connection, no TLS and no rate limit. Depth is requests in flight.

Each cell is **requests/s; p50/p99 latency in microseconds; client CPU
microseconds/request**. Values are independent medians of three consecutive
runs, each with one second of warmup and two seconds of measurement. CPU
includes all client threads, including the blocking poller. All 72 samples
completed with zero workload errors and no increments in RXE RNR, retry
or out-of-sequence counters.

| Transport | Completion | 64 B, depth 1 | 64 B, depth 4 | 8 KiB, depth 4 |
|---|---|---:|---:|---:|
| v3 SEND/RECV | fd | 18,223.5; 47/84; 28.927 | 76,337; 48/88; 10.087 | 25,311; 151/235; 23.705 |
| v3 read-ring | fd | 15,390; 56/91; 33.439 | 64,969.5; 57/100; 10.508 | 24,609; 153/236; 25.220 |
| v3 credit-ring | fd | 17,944; 48/89; 31.833 | 79,344; 44/92; 11.280 | 23,768.5; 162/239; 26.996 |
| rsocket | blocking | 11,287; 81/117; 51.830 | 42,589.5; 92/130; 16.521 | 27,407; 138/199; 35.940 |
| v3 SEND/RECV | busy-poll | 35,849; 21/38; 27.788 | 136,096; 25/47; 7.384 | 28,086; 138/183; 35.783 |
| v3 read-ring | busy-poll | 37,437; 20/39; 26.712 | 120,196; 28/51; 8.278 | 28,130; 134/183; 35.385 |
| v3 credit-ring | busy-poll | 28,469; 29/50; 35.126 | 115,929.5; 30/54; 8.626 | 27,604; 140/186; 36.227 |
| rsocket | busy-poll | 36,663.5; 22/42; 27.275 | 142,823.5; 24/47; 6.967 | 27,703; 138/180; 36.097 |

At depth four, busy-poll rsocket delivered 4.9% more 64 B echoes than
busy-poll SEND/RECV with the same 47 us p99. At 8 KiB it delivered 1.4%
fewer. Both used about one client core. Blocking rsocket delivered 44.2%
fewer 64 B echoes than SEND/RECV FD, but 8.3% more at 8 KiB at the cost
of 51.6% more CPU per request. These short, fixed-order runs do not isolate
the cost of waking the blocking thread from protocol or scheduling costs.

```sh
cargo build --release -p rdma-io-bench
python3 tests/benchv3/local.py device=rxe0 transport=send-recv,read-ring,credit-ring,rsocket completion_mode=default,busy-poll payload=64 in_flight=1,4 connections=1 repeats=3 warmup=1 duration=2
python3 tests/benchv3/local.py device=rxe0 transport=send-recv,read-ring,credit-ring,rsocket completion_mode=default,busy-poll payload=8192 in_flight=4 connections=1 repeats=3 warmup=1 duration=2
```

### Connection scaling and blocking overhead

**Library compatibility matters.** On Ubuntu's `librdmacm1t64`
`50.0-2ubuntu0.2`, the first four-connection blocking rsocket client
completed without errors, but the server missed the 10-second shutdown
deadline. The runner rejected the collection. That version predates upstream
fixes for [growing the CM service poll set](https://github.com/linux-rdma/rdma-core/commit/24061f015)
and [refreshing events after service changes](https://github.com/linux-rdma/rdma-core/commit/0b10cda9a).
The timing alone does not identify which change fixed the stall.

For this series only, both release binaries loaded **upstream librdmacm
66.0** from a private directory. `libibverbs` and RXE remained the Ubuntu
versions. Do not compare these numbers directly to the v50 series above.
Same host, pinning, single Tokio worker per endpoint, 64 B echoes, one
second warmup, two seconds measured and three repeats. Depth was four
**per connection**, so the total outstanding limit grew from 4 to 16 to
64. This is a scaling test, not a fixed-total-load comparison.

Cells are **requests/s; p99 us; client CPU us/request**, medians across
repeats. The baseline (`1c50266`) and rsocket rerun (`8ffd5b5`) completed
all 54 samples without workload errors or RXE RNR, retry or out-of-sequence
counter increments.

| Transport and wait mode | 1 connection | 4 connections | 16 connections |
|---|---:|---:|---:|
| v3 SEND/RECV FD | 75,830.5; 92; 9.825 | 161,487; 224; 6.038 | 188,934.5; 804; 5.213 |
| rsocket blocking, before | 40,647; 139; 17.221 | 112,457.5; 267; 8.225 | 143,774.5; 669; 6.927 |
| rsocket blocking, coalesced | 39,521.5; 135; 18.091 | 119,522; 251; 7.900 | 152,990.5; 632; 6.524 |
| v3 SEND/RECV busy-poll | 134,775; 48; 7.420 | 231,183; 161; 4.261 | 238,358.5; 665; 4.174 |
| rsocket busy-poll, before | 137,554; 51; 7.234 | 299,507; 128; 3.289 | 329,351; 516; 3.001 |
| rsocket busy-poll, rerun | 143,390; 49; 6.974 | 293,137.5; 158; 3.351 | 318,151; 628; 3.065 |

- Coalescing raised median blocking throughput by 6.3% and 6.4% at four
  and sixteen connections. The single-connection median fell 2.8%. The
  unchanged busy path varied by up to 4.2% between runs, so small changes
  are not conclusive.
- In separate two-second `/proc` samples at sixteen connections, client
  worker writes fell from about 181k/s to 161k/s despite higher throughput.
  These counts include all writes, not just `eventfd`. The poller still
  consumed about 0.44 CPU cores. Blocking rsocket remained 19% behind v3
  FD in throughput; busy rsocket was 33.5% ahead of v3 busy polling but
  used 22.6 vs 12.9 MiB peak client RSS.
- Shortening the private native `polling_time` from 10 to 0 us improved
  one-connection blocking throughput but reduced it at sixteen. Bypassing
  `rpoll` when only the control fd remained also raised sixteen-connection
  p99 from 669 to 838 us. Neither change was retained.

A [follow-up on blocking handoffs](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/local-rxe-streams.md#rsocket-blocking-handoffs)
tested bounded read retries on the Tokio worker before registering with
the blocking poller. At 16 connections and depth four this matched busy-poll
throughput at 64 B and still parked on idle reads. It increased sparse-load
CPU and 8 KiB p99, so it remains an experiment, not the default.

[Batching data waiters on Tokio](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/local-rxe-streams.md#batching-rsocket-blocking-signals-on-tokio)
is the approach used in blocking mode. One scheduler yield before signaling
improved throughput by 25% at 16 connections, depth four and 64 B, with
lower p99 and CPU/echo under load. It cost extra CPU at sparse loads.
Adding a local readiness scan hurt 8 KiB p99 and was not adopted.

The [v66 repoll and CPU placement experiments](https://github.com/youyuanwu/net-bench/blob/main/docs/bench/archive/rdma-io/local-rxe-streams.md#rsocket-repoll-and-blocking-thread-placement)
also favor keeping `rpoll`. The `repoll` handle did not deliver kernel
readiness, and its monitor added a thread rather than replacing the
blocking task. Giving the current poller a second logical CPU helped
small messages at higher connection counts, but not 8 KiB throughput.

To reproduce, configure the [v66.0 release](https://github.com/linux-rdma/rdma-core/releases/tag/v66.0)
with CMake `-DIN_PLACE=1 -DNO_MAN_PAGES=1 -DNO_PYVERBS=1 -DCMAKE_BUILD_TYPE=Release`
and build the `rdmacm` target. Put **only** a symlink to the built
`lib/librdmacm.so.1` in a private directory. Set `CM_DIR` to that directory
and verify with `ldd` that both endpoints still use system `libibverbs`.
Leave the native polling window at its default.

```sh
cargo build --release -p rdma-io-bench
LD_LIBRARY_PATH="$CM_DIR" python3 tests/benchv3/local.py device=rxe0 transport=send-recv,rsocket completion_mode=default,busy-poll payload=64 in_flight=4 connections=1,4,16 repeats=3 warmup=1 duration=2
```

### Read-ring receive coalescing vs rsocket

On 2026-12-21, the same local RXE host and private librdmacm 66.0 setup
above ran three builds/transport combinations: read-ring at `de7603c`,
read-ring with [contiguous receive coalescing](../rdma-io-v3/ring-streams.md#receive-copy-boundary),
and rsocket at `de7603c`. This change combines already available data
records, not eventfd wakeups. It does not change the wire protocol.

Median **echoes/s** across three repeats (one second warmup, two seconds
measured). Both endpoints used the same implementation and one pinned Tokio
worker each. The three combinations rotated order each repeat. Depth is per
connection. Default means FD for read-ring and blocking for rsocket. Change
is new read-ring relative to old read-ring. All 126 runs completed without
workload errors or RXE RNR, retry or out-of-sequence counter increments.

| Mode | Connections | Bytes | Depth | Old read-ring | New read-ring | Change | rsocket |
|---|---:|---:|---:|---:|---:|---:|---:|
| Busy | 1 | 64 | 4 | 120,515 | 120,962 | +0.4% | 146,835.5 |
| Busy | 4 | 64 | 4 | 215,078.5 | 241,100 | +12.1% | 297,956 |
| Busy | 16 | 64 | 4 | 233,394 | 267,503.5 | +14.6% | 322,863.5 |
| Busy | 16 | 64 | 1 | 145,813.5 | 146,520.5 | +0.5% | 184,448.5 |
| Busy | 16 | 1,024 | 4 | 215,038.5 | 219,595 | +2.1% | 295,150.5 |
| Busy | 16 | 8,192 | 4 | 68,625 | 68,903.5 | +0.4% | 60,014.5 |
| Busy | 1 | 8,192 | 4 | 28,258.5 | 28,350.5 | +0.3% | 27,424.5 |
| Default | 1 | 64 | 4 | 66,254 | 62,153 | -6.2% | 41,786.5 |
| Default | 4 | 64 | 4 | 150,585 | 168,207.5 | +11.7% | 120,729 |
| Default | 16 | 64 | 4 | 176,931.5 | 216,455 | +22.3% | 151,725 |
| Default | 16 | 64 | 1 | 72,585 | 71,441.5 | -1.6% | 69,229 |
| Default | 16 | 1,024 | 4 | 166,139 | 177,426 | +6.8% | 142,487.5 |
| Default | 16 | 8,192 | 4 | 67,559 | 67,252 | -0.5% | 60,721 |
| Default | 1 | 8,192 | 4 | 25,072.5 | 25,057 | -0.1% | 27,540 |

At 16 connections, 64 B and depth four, read-ring client CPU fell from
4.285 to 3.720 us/request in busy mode and 5.591 to 4.597 in FD mode.
Busy read-ring remained 17.1% behind rsocket in throughput, but p99 was
429 vs 616 us. FD read-ring delivered 42.7% more than blocking rsocket,
but p99 was 794 vs 630 us. At 8 KiB and 16 connections both read-ring
modes already led rsocket before coalescing.

The single-connection 64 B FD slowdown persisted in a separate six-repeat
check alternating the two read-ring builds (two seconds warmup, five
measured). Median throughput fell 4.5%, from 66,613 to 63,592 echoes/s,
while CPU fell from 10.60 to 10.23 us/request. Treat small differences in
the short runs as inconclusive. These results do not predict hardware RDMA.

To repeat the workloads, build the benchmark at each revision as above
and run the following with `CM_DIR` set to the private library directory.
The local runner groups repeats by point; rotate individual attempts for
the same ordering as this experiment.

```sh
export LD_LIBRARY_PATH="$CM_DIR"
python3 tests/benchv3/local.py device=rxe0 transport=read-ring,rsocket completion_mode=default,busy-poll payload=64 in_flight=4 connections=1,4,16 repeats=3 warmup=1 duration=2
python3 tests/benchv3/local.py device=rxe0 transport=read-ring,rsocket completion_mode=default,busy-poll payload=64 in_flight=1 connections=16 repeats=3 warmup=1 duration=2
python3 tests/benchv3/local.py device=rxe0 transport=read-ring,rsocket completion_mode=default,busy-poll payload=1024 ring_max_msg=1500 in_flight=4 connections=16 repeats=3 warmup=1 duration=2
python3 tests/benchv3/local.py device=rxe0 transport=read-ring,rsocket completion_mode=default,busy-poll payload=8192 in_flight=4 connections=1,16 repeats=3 warmup=1 duration=2
```

## Validation and adoption

### Test ownership

Keep Rust integration and end-to-end tests in [rdma-io-tests](../../../rdma-io-tests/).
Add `rdma-io-rsocket` as a dev-dependency there, not the reverse. Keep
cross-host orchestration in [tests/e2e](../../../tests/e2e/README.md).

| Location | Coverage |
|---|---|
| [rdma-io-sys/src/lib.rs](../../../rdma-io-sys/src/lib.rs) | ABI and linkage: call `rpoll` on an ordinary pipe with a zero timeout using `libc::pollfd` and `libc::nfds_t`. No RDMA device required. |
| `rdma-io-rsocket/src/` | Unit tests for internal state, waker registration, cancellation and waiter expiry. |
| `rdma-io-tests/tests/rsocket_tests.rs` | Synchronous connection lifecycle, data transfer, C interoperability in both roles, EOF, transport errors and listener resource reclamation. |
| `rdma-io-tests/tests/rsocket_async_tests.rs` | Both Tokio driver modes, async stream I/O, delayed accept, cancellation, error propagation and shutdown. |
| `rdma-io-tests/tests/rsocket_tonic_tests.rs` | Future gRPC end-to-end tests if tonic integration is adopted. |
| [tests/e2e/playbooks/](../../../tests/e2e/playbooks/) | Provision providers and run client and server on separate hosts. |

Enable integration tests by default. Reuse the [shared test helpers and
provider guards](../../../rdma-io-tests/src/lib.rs): warn `SKIPPED` only
when a required provider is absent, and fail if the provider is mandatory.
Never skip a failed transfer or timeout. Run listener leak probes in isolated
subprocesses so retained native resources cannot affect later tests. Measure
resource counts while the server is still alive, not after process cleanup.

### Acceptance checks

Build `rdma-io-rsocket` with and without its default `tokio` feature.

1. Test Rust-to-C and C-to-Rust streams in both roles. Cover short I/O,
   ring wraparound, a slow reader, bidirectional traffic, EOF and reset.
2. Run the [EOF cases](#receive-errors-and-eof) through both stream APIs.
   Check that a partial read followed by failure returns all queued bytes
   and then the error, even if the writer observed it first.
3. With no other traffic, connect a delayed client and require accept
   readiness within 250 ms of connect on local RXE. Verify that cancelling
   the last accept stops the timer. Race new arrivals with listener shutdown
   and repeat with a populated backlog. Require CM ID, QP, CQ and MR counts
   to return to baseline **before server process exit**.
4. Test both modes with simultaneous readers and writers, handle reuse and
   a busy sibling connection. Cancel a `select!` read while retaining the
   stream. Check that busy scans for it stop, a subsequent read receives
   data, and an uncancelled wait survives budget expiry. Verify that driver
   shutdown interrupts idle polling and that sibling tasks make progress
   on a current-thread runtime. Bound all waits with timeouts.
5. Compare against the [v3 streams](../rdma-io-v3/transport-migration.md)
   with the same provider, payloads and concurrency. Include polling-thread
   CPU in the endpoint total. Measure latency, throughput and idle CPU before
   considering tonic integration or changing any defaults.
