# Azure MANA RoCEv2: single-core VMs

[RDMA vs TCP scoreboard and coverage](scoreboard.md) · [Collection protocol](../collection.md) · [Metrics](../metrics.md)

This pair tests what each transport can do when **both endpoints share their
only CPU with the OS**. A busy-poll worker occupies that CPU even when idle.
Compare against the kernel baseline here, not the absolute rates of the
[64-vCPU environment](../azure-mana-rocev2/README.md).

## Environment

| Field | Server and client |
|---|---|
| VM size | Two `Standard_F1als_v7` VMs, 2 GiB each (1,893 MiB reported by Linux) |
| CPU | 1 vCPU, 1 physical core, no SMT, 1 NUMA node |
| OS | Ubuntu 24.04.5 LTS, kernel `7.0.0-1020-azure` |
| Network | Azure Boost Guest RDMA, MANA RoCEv2, `mana_0` |
| Driver | `mana`; separate module and firmware versions not reported |
| Device limits per endpoint | 256 QPs, 2,048 WRs/QP, 1,024 CQs, 2,048 entries/CQ, 8,192 MRs |
| Process limits | 242,420 KiB locked memory, 1,048,576 file descriptors at launch |

## Workloads

- [Ubuntu 26.04 follow-up](ubuntu-26-04.md): same-binary comparisons with
  Ubuntu 24.04 and selected v3 loads against the historical scoreboard.
- [v1 vs v3 streams](stream-apis.md): dedicated vs shared FD at 1 to 64
  connections, plus single-connection comparisons for SEND/RECV, read-ring
  and credit-ring, separate from the peak scoreboard.
- [Echo](../scenarios/echo.md): [64 B message rate](echo/message-rate-64b.md)
  including [busy-poll](echo/busy-poll.md) and [pinned park](echo/thread-per-core-park.md);
  [8 KiB bandwidth](echo/large-payload-8kib.md).
- [gRPC](../scenarios/grpc.md): [64 B pipelining](grpc/throughput-64b.md),
  [8 KiB payload](grpc/payload.md), [client CPU and memory](grpc/cpu-memory.md).
- [HTTP/1.1](../scenarios/h1.md): [64 B throughput](h1/throughput-64b.md)
  including [pinned workers](h1/thread-per-core.md);
  [8 KiB bandwidth](h1/large-payload-8kib.md).

## Collection starting 2026-12-16 (UTC)

The release binaries on both VMs matched the controller's build at `a9ab5fc`.
The full profile uses one worker, a 3 s warmup and a 10 s measured window.
Three passes cover the eligible grid in increasing depth and connection count;
adaptive stopping is off so all transports see the same loads where supported.
Each sample requires 256 MiB available on both hosts before launch. No periodic
reboots: only an RDMA connection failure or timeout triggers a reboot of both
VMs and one retry. Results with request errors are not counted as clean.

| Workload | Connections | Requests in flight per connection |
|---|---|---|
| Echo, 64 B | 1, 2, 4, 8 | 1, 4, 16, 64, 256, 512 |
| Echo, 8 KiB | 1, 2, 4, 8 | 1, 4, 8, 16 |
| gRPC, 64 B | 1, 2, 4, 8 | 1, 4, 8, 16, 32, 64 |
| gRPC, 8 KiB | 1, 2, 4, 8 | 1, 2, 4 |
| HTTP/1.1, both sizes | 1, 2, 4, 8, 16, 32, 64 | 1 |

The CPU/memory board reuses the matched gRPC 64 B samples. The pinned modes
are measured at 64 B only. Rings use 1,500-byte messages at 64 B, 8,192 bytes
for raw 8 KiB echo and 9,216 bytes for framed 8 KiB requests. Queue depth is
automatic. Each detail page records the command and sample IDs; raw JSON stays
in the controller's ignored `build/bench/Standard_F1als_v7-1cpu/full-20261216/`
archive. The earlier three-second smoke tests are not part of this collection.

### Hardware exclusions

Ten of the 422 planned configurations exceed advertised limits, leaving
412 configurations and 1,236 planned samples. These are **not measured
timeouts** and a reboot cannot enlarge the queues. All exclusions are 64 B echo:

| Mode / transport | Connections | In flight | Reason |
|---|---|---|---|
| `echo-busy` / read-ring | 4, 8 | 256 | Shared send CQ needs 2,575 or 4,635 entries |
| `echo-busy` / read-ring | 1, 2, 4, 8 | 512 | Even one connection needs 2,054 entries |
| `echo` / send-recv | 8 | 512 | 8,224 client buffer registrations |
| `echo` / read-ring and `echo-park` / read-ring | 8 | 512 | At least 8,224 registrations per endpoint |
| `echo` / credit-ring | 8 | 512 | At least 8,208 registrations per endpoint |

The [retired v1 busy pool](../../design/rdma-read-ring-busy-poll.md) reserved one extra
connection's flush capacity. At these depths its send CQ needs
`(connections + 1) * (2 * in_flight + 3)` entries on one worker. At depth 512
the rings register 1,024 doorbells per connection **in addition to** the ring
buffers. See [read-ring](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/read_ring_transport.rs),
[credit-ring](https://github.com/youyuanwu/rust-rdma-io/blob/9ef75ae971fb912b1fb0bf634df85c1bc03b1806/rdma-io/src/credit_ring_transport.rs) and the
[send-recv client](../../../tests/rdma-io-bench/src/client.rs).
