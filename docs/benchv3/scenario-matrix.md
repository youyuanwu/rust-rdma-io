# Benchmark scenario matrix (bench v3)

This document defines **what** bench v3 measures and **why**. It is the single source of
truth for the **fixed-workload grid**; the other v3 docs
([results-template](results-template.md), [run-procedure](run-procedure.md)) reference this
grid rather than redefining it. For the framework overview start at the
[bench v3 README](README.md).

## The fixed-workload principle

The [archived v1 peak scoreboards](../archive/v1/README.md#benchmarks) report each
transport's best result, which may occur at a different load. Some peaks came from
systematic sweeps: the [single-core MANA collection](../archive/v1/bench/azure-mana-rocev2-small/README.md#collection-starting-2026-12-16-utc)
ran three passes over the same eligible loads with adaptive stopping disabled.
Those samples support matched-load comparisons even when the reported peaks do not.

Bench v3 reports a **small, fixed grid of coordinates** instead of selecting peaks.
Compare transports at the same coordinate. The grid specifies each table cell in
advance, with **no peak-finding or per-run tuning**.

The grid is defined **relative to the machine's vCPU count**, so the same document applies to
any VM SKU: record the SKU's vCPU count and the multiples below resolve to concrete numbers.

A single data point is one `rdma-bench-client` invocation against one `rdma-bench-server`,
pinned to a `(scenario, transport, threads, connections, in-flight, payload)` coordinate, run
on a specific VM SKU. The executor budget (`--threads`) is **always the vCPU count** and is
**not** a load dimension — offered load is `connections × in-flight` (see
[`--threads` semantics](../bench/metrics.md)).

## The axes

### Transport paths

The [v3 RDMA streams](../design/rdma-io-v3/transport-migration.md) plus a kernel
baseline. The baseline is a **path, not a uniform `--transport` value**: for `echo` it is
`--transport tcp`; for gRPC and HTTP/1.1 it is a distinct *mode* (`tcp` / `tcp1`).

| Path | Stack | Role |
|---|---|---|
| `send-recv` | Two-sided RDMA SEND/RECV, per-connection recv-buffer pool | RDMA transport under test |
| `read-ring` (arm-park) | One-sided RDMA READ ring, shared arm-park tokio runtime (default) | RDMA transport under test |
| `credit-ring` | Credit-based ring with explicit credit round-trips | RDMA transport under test |
| **kernel baseline** | Raw TCP over the same application stack (`--transport tcp` for echo; mode `tcp`/`tcp1` for gRPC/HTTP-1.1) | The reference every RDMA path is compared against |

Archived echo and HTTP/1.1 reports can also contain the retired v1
read-ring busy-poll and thread-per-core park paths. New grids omit both.

### Scenarios

Each scenario adds or removes application layers so a number maps to a specific part of the
stack. See the shared scenario docs: [echo](../bench/scenarios/echo.md) ·
[gRPC](../bench/scenarios/grpc.md) · [HTTP/1.1](../bench/scenarios/h1.md).

| Scenario | RDMA mode | Kernel baseline | What it isolates |
|---|---|---|---|
| **echo** | `--mode stream-echo --transport <rdma>` | `--mode echo --transport tcp` | Fixed-size byte echo without gRPC/TLS/HTTP |
| **gRPC** | `--mode rh2 --transport <rdma>` | `--mode tcp` | tonic over TLS 1.3 + HTTP/2 + protobuf + hyper |
| **HTTP/1.1** | `--mode rh1 --transport <rdma>` | `--mode tcp1` | hyper `http1` + TLS, one request in flight per connection |

All RDMA paths use v3 byte streams with shared FD queues. Completion mode
is not a grid axis. Keep archived dedicated FD runs and v1 message echo
separate from new results; select `--run-id` when needed.

### Threads (fixed)

`--threads = vCPU count`, always. It is the executor budget (Tokio worker
threads), **not** a load axis. Both peers use the same value for a fair CPU
comparison.

### Connections

Fixed multiples of the vCPU count — the fan-out axis.

| Multiple | Example (64-vCPU VM) | What it isolates |
|---|---|---|
| **1×** | 64 | One connection per core |
| **2×** | 128 | Light fan-out |
| **4×** | 256 | Moderate fan-out — flow-control / CM-setup ceiling |

### In-flight

Requests kept outstanding **per connection** — fixed points, not a hunt.

| In-flight | What it isolates |
|---|---|
| **1** | Round-trip latency / request-response regime (no pipelining) |
| **64** | Moderate pipeline depth |
| **512** | Deep pipeline |

> **HTTP/1.1 is fixed at in-flight 1.** The `rh1`/`tcp1` path keeps exactly one request in
> flight per connection and the client always reports `in_flight = 1`, so the **{64, 512}**
> points do **not** apply to HTTP/1.1 — its concurrency scales with the connection multiple
> alone. The `{1, 64, 512}` axis applies to **echo** and **gRPC** only.

### Payload

Fixed sizes — message-rate vs bandwidth.

| Size | What it isolates |
|---|---|
| **64 B** | Per-request overhead — doorbells, completions, syscalls. Message-rate dominated. |
| **8 KiB** | Bandwidth regime — copy costs and goodput (report `Gbps`). |

> **8 KiB on the ring transports needs matched message sizing — and the size is
> scenario-dependent.** For `read-ring` / `credit-ring` the on-wire ring message is
> `payload + framing`, and a payload larger than `--ring-max-msg` (default 4096 B) is
> **fragmented** across writes. So 8 KiB ring runs must raise
> `--ring-max-msg` on **both** peers:
>
> | Scenario | Ring message | `--ring-max-msg` at 8 KiB |
> |---|---|---|
> | **echo** | raw payload (no framing) | **8192** |
> | **gRPC** | payload + protobuf + gRPC-prefix + HTTP/2 DATA header (≈payload+23) | **9216** |
> | **HTTP/1.1** | payload + request/status line + headers + TLS record | **9216** |
>
> `9216` clears the ~8215 B framed message while still leaving 7 ring slots
> (`65536 / 9216`); don't push it toward the ring capacity or backpressure breaks. The
> grid sets this automatically (`bench_ring_max_msg`). `send-recv` uses the echo
> payload size (capped at 64 KiB) or 64 KiB for framed workloads. At depth 512
> and 256 connections, 64 B echo requests need about 24 MiB per endpoint for
> the registered send and receive pools. See the [run-procedure](run-procedure.md).

## The grid

Every transport path is run at **every** coordinate — no bespoke tuning. Per scenario, each
coordinate is `(connections × in-flight × payload)`:

- **echo** and **gRPC**: 3 × 3 × 2 = **18 coordinates** per path, 72 runs each.
- **HTTP/1.1**: 3 × (in-flight fixed at 1) × 2 = **6 coordinates** per path, 24 runs.

All four paths use the same coordinates for a total of 168 runs. Fixed run
parameters `--duration` / `--warmup` (e.g. `duration=10 warmup=3`) are
recorded per table, not swept.

The headline metrics for each cell — throughput (`req/s`), tail latency (`p50`/`p95`/`p99`),
CPU cost per op, `cores busy`, `peak RSS`, and (8 KiB) `Gbps` — are defined once in the
[results-template](results-template.md#how-to-read--fill-a-cell) and
[`metrics.md`](../bench/metrics.md).

## What a good fixed-grid run looks like

To characterize a SKU you run the **whole grid** for each transport path at that SKU:

- record every coordinate's cell from the client's `--report json`;
- a coordinate a transport cannot sustain (e.g. `credit-ring` at deep pipeline, or 4×
  connections hitting MANA RDMA-CM setup flakiness) is recorded as `n/a` / `fail`, not left
  ambiguous (see [results-template](results-template.md));
- repeat the same grid on new SKUs and commits over time — the dataset grows without changing
  the framework.

See [results-template](results-template.md) for the exact table shapes and
[run-procedure](run-procedure.md) for how to execute each coordinate.

## Offered-load scenarios (open-loop)

Loaded tail-latency and matched throughput.

The fixed grid above is **closed-loop** — every coordinate runs flat-out at saturation, so its
latency numbers are *saturation* latencies and CPU is only ever compared at each transport's own
operating point. Two extra scenarios use an **open-loop** load generator (`--target-rps`) that
issues requests at a fixed rate **independent of completion**, exposing the two dimensions where
RDMA most clearly differs from kernel TCP. They apply to **echo** and **HTTP/1.1** only (gRPC's
tonic/HTTP-2 client paces itself internally and is excluded).

- **Loaded tail-latency** — run a transport at several **sub-saturation** target rates and record
  the latency distribution (p50 / p99 / p99.9) at each. Reveals whether a transport keeps a flat,
  low tail as load rises or whether its tail blows up before saturation.
- **Matched throughput** — run **every** transport at the **same** target rate and compare CPU cost
  (CPU/op, cores busy) to deliver identical work. Makes RDMA's kernel-bypass efficiency directly
  visible instead of inferred.

How the open-loop generator works:

- The run's `--target-rps` is split evenly across `--connections`; each connection issues at a
  **constant interval** (`connections / target_rps` seconds apart). Constant-rate is used for
  simplicity rather than a Poisson process; the trade-off is noted here for readers who need
  bursty-arrival fidelity.
- Latency is measured from each request's **scheduled** time, not its actual send time, so a
  connection that falls behind does not hide its tail (coordinated-omission mitigation).
- `--in-flight` still sizes the transport's queue capacity and bounds outstanding requests, so it
  must be provisioned by Little's law (`in_flight ≥ target_rps × latency` per connection) or it,
  not the network, becomes the limiter. HTTP/1.1 keeps exactly one request per connection, so its
  achievable rate is bounded by `connections / RTT`.
- The result reports the **achieved** rate (`throughput_rps`) alongside the **target** (`target_rps`).
  An achieved rate within **±5%** of target is a valid sub-saturation point; a larger shortfall means
  the transport could not sustain the offered load (a readable saturation signal, not a data bug).

See [run-procedure](run-procedure.md#offered-load-runs-open-loop) for how to run these and
[results-template](results-template.md#offered-load-boards-open-loop) for the table shapes.
