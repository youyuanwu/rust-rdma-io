# Regular MANA collection · 2026-12-22

[Scoreboard](scoreboard.md) · [Confirmed loads](details.md) · [Earlier runs](../README.md)

Two `Standard_F1als_v7` VMs each ran one worker on a single physical core
(no SMT, 1,893 MiB usable RAM). Both ran Ubuntu 26.04.1 LTS, kernel
`7.0.0-1024-azure`, and `ibverbs-providers` `61.0-2ubuntu3` on MANA RoCEv2.
Each login allowed 242,309 KiB locked memory and 1,048,576 open files.
The Ubuntu 24.04 x86-64 release build was `64bf196` (same tree as `475d812`).
Both deployments matched the local binary hashes. Ten cross-VM `rping`
exchanges passed before measurement.

## Method

The run lasted **2 h 45 min 33 s** (19:44:32–22:30:05 UTC). The local
controller used the [collector](https://github.com/youyuanwu/rust-rdma-io/blob/475d8125dc53da5e8d70cd61ce18a1eb10ab9aaf/tests/benchv3/README.md) with
the following base plan. This preview **does not apply the exclusions below**:

```sh
just bench collect --profile full --comparison regular --sampling two-stage \
    --runner ssh --save-logs --reboot never --dry-run --vcpu 1
```

Use the [same load grid as the exhaustive run](../archive/2026-12-22-full/README.md),
but use SharedFd for all native paths and also busy-poll for native echo.
TCP runs once per load per pass. Ring messages are 4,096 B at 64 B payload,
8,192 B for 8 KiB echo and 9,216 B for 8 KiB TLS. Credit-ring uses a
seven-record window. Each sample starts fresh endpoints with at least
256 MiB available per host, warms up for 3 s and measures for 10 s.

The controller filtered the grid before calling the collector. It measured
454 loads once, then repeated the two fastest loads in each of 30
workload/payload/transport/completion groups and the matching TCP controls.
After deduplication, 70 loads received two more passes. The 594 samples
comprise 332 SharedFd, 128 busy-poll and 134 TCP. Discovery-only results
do not compete for peaks. A noisy first pass can miss a better load.

## Exclusions and diagnostics

- **80 rsocket points:** blocking and busy-poll failed preflight at both
  64 B and 8 KiB, one connection and depth one. The endpoints reported
  I/O errors or unexpected EOF. No rsocket throughput was measured.
- **26 CQ limits:** for 64 B echo at depth `d`, multiply the connections
  by `max(8, 2*d) + 3` for SEND/RECV or `max(16, 2*d) + 2` for read-ring.
  Exclude receive reservations above 2,048 entries for SharedFd (10 points)
  or the driver's 1,024 for busy-poll (16 points). No completion mode was
  substituted. The unfiltered CLI plan has 560 points.
- No scheduled attempt failed. Both endpoints exited successfully and all
  servers reported graceful shutdown. The TCP echo server logged 58
  `Broken pipe` warnings across 14 samples. As in the
  [previous run](../archive/2026-12-22-full/echo/message-rate-64b.md#tcp-echo-shutdown),
  the client stops reading at the deadline without draining all echoes.
  Those samples were retained. No recovery reboots occurred. Both hosts
  returned to their preflight RDMA counts with no benchmark processes.

Sample IDs in the tables refer to the local `regular-20261222/current`
archive: zero-based filtered plan index, then one-based pass. The raw
plan, samples, CSV and endpoint logs are not committed.
