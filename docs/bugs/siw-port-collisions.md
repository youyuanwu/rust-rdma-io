# SIW: TCP port collisions during RDMA connection setup

**Reproduced on Linux `7.0.0-1024-azure`. Mitigated in unit and integration tests.**
RDMA CM can select a local port that is free for RDMA but already in use
by TCP. Soft-iWARP (SIW) discovers the conflict when it binds a TCP socket.
The tests retry **setup with a fresh CM ID**, not the whole test.

## Symptoms

The following SIW jobs reported `EADDRINUSE` (Linux errno 98):

- [cm_loopback_send_recv](https://github.com/youyuanwu/rust-rdma-io/actions/runs/48716929462/job/149753634631)
  failed at `rdma_connect` after address and route resolution succeeded.
- [safe_v3_stream_setup_and_abort](https://github.com/youyuanwu/rust-rdma-io/actions/runs/50707707617/job/156470933578)
  passed four times, then failed during connection setup on the fifth
  repetition. [The same commit passed all five on the next run](https://github.com/youyuanwu/rust-rdma-io/actions/runs/50717796178/job/156502846329).
- [send_collection_wakes_only_a_blocked_writer](https://github.com/youyuanwu/rust-rdma-io/actions/runs/50731072188/job/156544853742)
  failed at listener creation in a library unit test, before exercising
  writer wakeups. Retrying only in the integration crate missed this path.
- [busy_poll_streams](https://github.com/youyuanwu/rust-rdma-io/actions/runs/50970941570/job/157355909133)
  failed on ARM during the second rsocket connection setup on repetition
  three. The [async rsocket tests](../../rdma-io-tests/tests/rsocket_async_tests.rs)
  now retry listener creation and outgoing connections independently.
  A client retry leaves the same accept pending and the first pair intact.

The CI logs did not record which socket held the port. The experiments below
reproduced the failure mechanism, not the exact socket history of those jobs.

## Why SIW is different

1. For a port-zero bind or an automatically assigned client address,
   [RDMA CM](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/core/cma.c#L3748)
   picks a port from the network namespace's ephemeral range. It checks
   RDMA CM bindings, but does not reserve the port in TCP.
2. SIW carries iWARP over TCP. Its [connect](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_cm.c#L1374)
   and [listen](https://github.com/torvalds/linux/blob/v7.0/drivers/infiniband/sw/siw/siw_cm.c#L1808)
   paths create a TCP socket and bind the selected port. This is why
   retrying only `rdma_resolve_addr` misses some failures.
3. SIW already sets `SO_REUSEADDR`. Under [Linux TCP bind rules](https://github.com/torvalds/linux/blob/v7.0/net/ipv4/inet_connection_sock.c#L157),
   an unrelated socket without reuse can still block the bind while
   established or in `TIME_WAIT`. The conflict is on the **local** port;
   the two connections need not share a destination.

RXE and MANA RoCE use the InfiniBand CM path, not this per-connection TCP
bind. This is also distinct from the [SIW loopback limitation](../background/siw-vs-rxe.md#loopback):
the collisions occurred with a wildcard listener and a non-loopback IP.

## Reproduction and evidence

Each row used a fresh QEMU guest with the same kernel build as the second
CI job, SIW on a dummy interface, and the default port range `32768-60999`.
No errors were injected.

1. Create ordinary TCP connections to port `20001` on the same interface IP.
   Record the client ports. Keep the connections open, or close the clients
   first so their ports enter `TIME_WAIT`. For the reuse control, set
   `SO_REUSEADDR` on the TCP clients before connecting.
2. Run [cm_tests](../../rdma-io-tests/tests/cm_tests.rs) and the
   [SEND/RECV tests](../../rdma-io-tests/tests/safe_api_tests/send_recv.rs)
   serially, three times per guest, with `RDMA_REQUIRE_PROVIDER=1`.
3. Trace `inet_bind` entry ports and return values, recording the call stack
   on failure. Match SIW's bind attempts against the recorded TCP client
   ports and verify socket states with `ss -tan`.

| Unrelated TCP clients | SIW bind attempts | Overlapping ports | Connect bind failures | Listen bind failures |
|---|---:|---:|---:|---:|
| None | 246 | 0 | 0 | 0 |
| 1,024 established | 257 | 11 | 8 | 3 |
| 1,024 in `TIME_WAIT` | 256 | 10 | 7 | 3 |
| 1,024 in `TIME_WAIT` with reuse | 246 | 11 | 0 | 0 |

Attempts include retries. All 21 failed binds returned `-98` and matched
unrelated TCP sockets. All 21 retries succeeded. These are controlled
workloads, not estimates of the CI failure rate.

For example, the kernel traced `cma_connect_iw -> iw_cm_connect ->
siw_connect -> inet_bind`. TCP rejected source port `54764`, still in
`TIME_WAIT` from a connection to `20001`. The retry used source port `35905`
and reached the **same** SIW listener on `54410`.

### Async rsocket regression check

In an x86-64 guest with the ARM job's kernel version and rdma-core
`61.0-2ubuntu3`, we narrowed the ephemeral range to `40000-42047` and
held 300 unrelated TCP connections open. Before the fix, two of eight
suite runs failed, including `busy_poll_streams` at the second connection.
With setup retries, all eight runs passed. All nine failed kernel binds
matched occupied TCP ports and triggered retries (five listener binds and
four outgoing connections). The two runs used independently selected ports.

## Why retry setup

- **Get another port.** Repeating `connect` on the same ID retains the
  selected address. A fresh ID lets CM choose again without waiting for
  `TIME_WAIT` to expire. Probing for a free TCP port and closing the probe
  would leave a race before SIW binds it. Serializing tests cannot exclude
  unrelated TCP traffic.
- **Keep failures visible.** The [shared retry loop](../../rdma-io/tests/support/port_retry.rs)
  and [blocking wrapper](../../rdma-io-tests/src/lib.rs)
  retry only `Error::Verbs` with `ErrorKind::AddrInUse`. They log each retry
  and wait 100, 200, 300, then 400 ms. The fifth failure is returned, as is
  any other error immediately. The one-second total backoff limits repeated
  attempts; it is not a TCP timeout or a deadline for setup.
- **Do not replay work.** Discard failed setup resources before restarting.
  The synchronous client drops its QP before its CM ID and the ID before its
  event channel. Once connected, never retry application I/O, completion
  errors, or teardown. This policy belongs to the test harness, not the
  production transport.
