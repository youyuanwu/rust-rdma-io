# Benchmark methodology

How the benchmarks are run — the fd-limit fix, run parameters, reboot cadence, and
`TCP_NODELAY` — for the historical results here. For new local RXE and
two-host runs see [net-bench](https://github.com/youyuanwu/net-bench). The original
[message echo design](../archive/v1/design/EchoBenchmark.md) applies only to v1.

## The fd wall (fixed)

Each RDMA connection uses ~3 fds (CM id + QP + event channel) and TCP ~1, so at
high connection counts the client would otherwise hit the distro-default soft
`ulimit -n = 1024`. The hard limit is already 1048576, so the bench playbooks
raise the soft limit to match — the connection counts in these docs are therefore
**not** fd-bound:

- **`tests/e2e/playbooks/setup_rdma_hw.yml`** writes
  `/etc/security/limits.d/99-rdma-bench.conf` (persistent soft+hard `nofile`).
- The [original benchmark playbook](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/e2e/playbooks/bench_run.yml) ran `ulimit -n "$(ulimit -Hn)"` before
  launching the client and server (guaranteed at launch, independent of
  pam_limits on the non-interactive Ansible session).

## Run parameters

64 B message-rate runs typically use `duration≈8–10 warmup=3 threads=64` (the
HTTP/1.1 baselines recorded `duration=8`; echo re-validations used `duration=10`).
**Each result block records its own parameters** — large-payload and thread-per-core
sweeps vary these, and where a run's duration was not recorded it is left unstated
rather than assumed. Peaks reported in the results are the **last clean point**
before throughput regresses or CM setup starts failing.

## Reboot cadence and NIC wedges

Earlier MANA sweeps used reboots between workloads after repeated connection
setup failures. Record the [reboot policy](../benchv3/run-procedure.md#reboot-cadence)
for each sweep. Report failures separately and repeat them in isolation
before attributing them to host state or a transport change.

## TCP_NODELAY

The TCP baselines (`tcp1` client + server, and the gRPC `tcp` server) run with
**`TCP_NODELAY`** (Nagle disabled), matching the `echo`/`rh1` paths so the
comparison against RDMA (which has no Nagle) is fair. Measured effect on these
numbers: **none** (within run-to-run noise) — the workload keeps one request in
flight per connection, so a request is never queued behind unacked small data and
Nagle's trigger condition is never met. It is kept as the correct low-latency
setting (and it matters for configs that emit many small writes per message, e.g.
HTTP/1.1 pipelining).
