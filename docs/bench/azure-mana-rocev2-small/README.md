# Azure MANA RoCEv2: single-core VMs

[Benchmarks](../README.md) · [Metrics](../metrics.md) · [V1 scoreboard and setup](../../archive/v1/bench/azure-mana-rocev2-small/README.md)

This pair tests what each transport can do when **both endpoints share their
only CPU with the OS**. A busy-poll worker occupies that CPU even when idle.
Compare against the kernel baseline on the same hosts, not the absolute
rates of the archived 64-vCPU environment.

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
