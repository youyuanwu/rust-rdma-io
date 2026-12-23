# rdma-io-bench v3 — fixed-workload benchmark framework

> Historical grid and commands for the [original runner](https://github.com/youyuanwu/rust-rdma-io/tree/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3).
> Use [net-bench](https://github.com/youyuanwu/net-bench) for new collections.

This directory documents **how the `rdma-io-bench` RDMA-vs-TCP benchmark is run as a fixed
workload grid, and how results are organized over time**. It is the framework glue tying the
benchmark binaries, the orchestration, and the curated result tables together — modeled on the
[tonic-h3 bench framework](https://github.com/youyuanwu/tonic-h3/blob/main/docs/bench/README.md).

> **Bench v3 names the grid, not the transport API.** The
> [July 2026 results](../archive/v1/benchv3/results/README.md) used the retired
> v1 implementation. Use the current [v3 streams](../design/rdma-transport-comparison.md)
> for new runs. See [benchmarks](../bench/README.md) for experiments
> outside this fixed grid.

## Audience & purpose

You want to showcase RDMA throughput/latency/CPU-efficiency vs the kernel TCP baseline across
transports, scenarios, and VM SKUs — and to **collect those numbers repeatedly** as the code, the
SKUs, or the transports evolve. This framework standardizes the workload (a fixed grid), the run
procedure, and the result-table shapes so the dataset can grow without re-deciding what to measure.

## How the pieces fit

| Piece | Where | Role |
| ----- | ----- | ---- |
| Benchmark binaries (`rdma-bench-client` / `rdma-bench-server`) | [`tests/rdma-io-bench/`](../../tests/rdma-io-bench) | The actual load test across the transports and scenarios. |
| Orchestration | [`tests/e2e/`](../../tests/e2e) | Ansible deploys binaries and certificates, discovers hosts and remains available for debugging individual samples. |
| Benchmark CLI | [`just bench`](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md) | Plans each coordinate, runs SSH or Ansible, validates each result, and emits CSV and Markdown tables. |
| Fixed-workload docs (this tree) | `docs/benchv3/` | Defines the grid, the run procedure, and the result-table scaffolds. |

A run flows: **build** the release binaries → **deploy** them + TLS certs to the two VMs →
**run** each grid coordinate (server on `vm1`, client on `vm2`, `--report json`) → **collect** the
result JSON to the control node under collision-proof names → **generate** the result tables with
the original `tests/benchv3/` runner + report (or transcribe by hand). See the
[run-procedure](run-procedure.md) for the exact commands.

## Design principle: fixed workload, repeated across SKUs

Every data point is a coordinate in the **fixed grid** defined once in the
[scenario matrix](scenario-matrix.md). That document is the source of truth for the thread,
connection, in-flight, payload, scenario, and transport-path axes; this README only describes how
the pieces fit together.

Because the coordinates are fixed and vCPU-relative, any two cells at the same coordinate are
directly comparable, and the **same grid** re-run on a new SKU or commit extends the dataset
without changing the framework.

## Adding data / a new SKU

To publish a new sweep:

1. Run `just bench collect --profile fixed` per the [run procedure](run-procedure.md).
2. Use the generated `report.md` or regenerate it with `just bench report <directory>`.
   See the [results template](results-template.md) for Table A/B definitions.
3. State the fixed axes + provenance (SKU, vCPU, duration/warmup, git commit, date) in the table
   caption. Record any unsustainable coordinate as `n/a` / `fail`.

No framework edits are needed — the grid definition and table shapes are reused as-is.

## Quick links

| Doc | Purpose |
| --- | ------- |
| [V3 performance roadmap](../design/rdma-io-v3/performance.md) | Optimization decisions and the experiments behind them |
| [scenario-matrix.md](scenario-matrix.md) | What/why we measure — transports, scenarios, the fixed grid, and the open-loop offered-load scenarios (single source of truth) |
| [results-template.md](results-template.md) | Reusable blank result tables + how to fill a cell |
| [V1 results archive](../archive/v1/benchv3/results/README.md) | Historical two-VM measurements and coverage caveats |
| [run-procedure.md](run-procedure.md) | How to run the grid with the real tooling + caveats |
| [Original benchmark CLI](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md) | Single runs, collections and reporting |
| [../bench/metrics.md](../bench/metrics.md) | Authoritative metric definitions (req/s, p50/p99 tail latencies, CPU/op, cores busy, peak RSS, Gbps; v3 also reports p95) |
