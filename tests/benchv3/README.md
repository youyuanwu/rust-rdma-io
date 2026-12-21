# Bench v3 data-collection tooling

Self-contained, in-repo tooling to **run the [bench v3 fixed-workload grid](../../docs/benchv3/scenario-matrix.md),
collect the results without collision, and turn them into the v3 result tables**. It is the concrete
in-repo launcher referenced by the [run procedure](../../docs/benchv3/run-procedure.md); the grid
itself (what/why) is pinned by the [scenario matrix](../../docs/benchv3/scenario-matrix.md) and the
table shapes by the [results template](../../docs/benchv3/results-template.md).

Two pure-Python (stdlib-only) tools:

| Tool | Role |
|---|---|
| `run_matrix.py` | Expand the grid → drive each coordinate through the existing e2e orchestration → save each result under a collision-proof identity name. |
| `report.py` | Aggregate collected result JSON → emit paste-ready Table A / Table B Markdown. |

Both import the shared grid model in `grid.py` (the single in-code source of truth for the grid
contract), so the runner and the report agree on the path↔`(mode,transport)` mapping.

## Local RXE stream comparison

See the [v1/v3 results and CPU investigation](../../docs/bench/local-rxe-streams.md)
for measured throughput, latency and retry counts at different depths.

Use one Linux host for quick v3 and rsocket iterations. This is a separate `stream-echo`
comparison, not the two-VM grid. It needs an existing active `rxe*` link with
one global IPv4 address, two physical cores available to the process, Python 3,
`rdma`, `ip`, `taskset` and the usual Rust build dependencies. It does not
configure devices, require certificates or use Ansible.

```sh
just bench-local                             # read-ring, depth 4
just bench-local transport=send-recv in_flight=1,4,8
just bench-local transport=credit-ring repeats=1 warmup=1 duration=3
just bench-local transport=send-recv,rsocket completion_mode=default,busy-poll in_flight=1,4
```

The recipe builds both release binaries, pins each to a different physical
core and runs each workload for the requested repeats. Both
endpoints use the RXE interface address and a dynamically allocated RDMA port.
Use `device=rxe0` to select among multiple active RXE links. Defaults are one
worker per endpoint, `connections=1 payload=64 repeats=3 warmup=2 duration=5`
(times in seconds). `transport`, `in_flight`, `connections` and `payload` accept
comma-separated lists. Ring settings follow the [stream collector](../e2e/README.md#v3-stream-benchmarks),
including a credit window of seven. Without `just`, build with
`cargo build --release -p rdma-io-bench` and run `python3 tests/benchv3/local.py`
with the same options from the repository root.

Omitting `completion_mode` or selecting `default` uses `shared-fd` on native
v3 streams and `blocking` on [rsocket](../../docs/design/rsocket/README.md).
Use `completion_mode=fd` to reproduce dedicated FD runs, or
`completion_mode=fd,shared-fd` for a local comparison. Both native and
rsocket echo support `busy-poll`. Each selected mode is passed to both endpoints
as `--completion-mode` and reported separately. Rsocket is not a v3 API
and is opt-in for local echo only, not part of the fixed two-host grid.
CPU/op includes all client threads, including the blocking poller.
For multi-connection rsocket runs, check the [librdmacm version and
shutdown caveat](../../docs/design/rsocket/README.md#connection-scaling-and-blocking-overhead).
Record any private native library overrides separately; the runner does
not detect them when matching baselines.

The runner prints the collection path under `build/bench/local-rxe/`. Pass
`baseline=<previous-collection-directory>` with the same workload, completion
mode and host settings to compare throughput and CPU/op against that run.
Plans without completion metadata cannot be used as new baselines. Archived v1/v3
pairs can still be reported, but do not match a new v3-only plan.
`just bench-report <collection-directory>` regenerates the CSV and Markdown.
Only validated samples with clean client and server exits enter `results/`;
`logs/` retains both process logs and raw client output, including failures.
Retry counters cover the entire RXE link, including warmup and concurrent
traffic. Keep it otherwise idle. Use hardware to confirm performance changes:
RXE shares the host CPU and doesn't traverse the physical network.

## Two-VM prerequisites

- Two RDMA-capable VMs already provisioned and described by the e2e inventory
  (`../e2e/inventory_local.py`; server `vm1`, client `vm2`). Provisioning the VMs is out of scope
  for this tooling.
- The release binaries built and deployed to the VMs — see
  [run-procedure Steps 0–2](../../docs/benchv3/run-procedure.md).
- `python3`, `ansible`, and `just` on the control node.

## Quickstart

**1. Preview the plan (no VMs touched).** Always dry-run first to see the exact coordinates:

```
python3 tests/benchv3/run_matrix.py --vcpu 64 --scenario echo --dry-run
```

`--vcpu` is the target VM's vCPU count — it sets `threads = vcpu` and `connections = mult × vcpu`.
Determine it once with `nproc` on the VM.

**2. Run a sweep.** Drop `--dry-run` to execute. Each coordinate is driven through
`../e2e/playbooks/bench_run.yml`; results land under `results/` (git-ignored):

```
python3 tests/benchv3/run_matrix.py --vcpu 64 --scenario echo
```

**3. Generate tables.** Emit a full board (every Table A + Table B for a scenario/payload) in one
call, or a single table:

```
# whole echo / 64 B board:
python3 tests/benchv3/report.py --results-dir tests/benchv3/results --all --scenario echo --payload 64

# one Table A coordinate:
python3 tests/benchv3/report.py --results-dir tests/benchv3/results \
  --table a --scenario echo --payload 64 --connections-mult 1 --in-flight 64

# one Table B (concurrency grid for a transport path):
python3 tests/benchv3/report.py --results-dir tests/benchv3/results \
  --table b --scenario echo --payload 64 --transport "read-ring (arm-park)"
```

Paste the emitted Markdown into a curated copy under
[`docs/benchv3/results-template.md`](../../docs/benchv3/results-template.md) (the `SKU:` field is
left blank for you to fill). **Only the curated tables are committed — never the raw `results/`
artifacts.**

## `run_matrix.py` reference

| Flag | Meaning |
|---|---|
| `--vcpu N` (required) | Target VM vCPU count → `threads=N`, `connections=mult×N`. |
| `--scenario {echo,grpc,http1}` | Limit to scenario(s) (repeatable). Default: all. |
| `--path LABEL` | Limit to transport-path label(s) (repeatable). Default: all. |
| `--connections-mult {1,2,4}` | Limit to connection multiple(s) (repeatable). |
| `--in-flight N` | Limit to in-flight depth(s) (repeatable). HTTP/1.1 stays at 1 regardless. |
| `--payload {64,8192}` | Limit to payload size(s) (repeatable). |
| `--duration S` / `--warmup S` | Fixed run controls (default 10 s / 3 s). |
| `--results-dir DIR` | Where identity-named results land (default `tests/benchv3/results`). |
| `--inventory PATH` | Ansible inventory (default the in-repo `tests/e2e/inventory_local.py`). |
| `--playbook PATH` | Orchestration playbook driven per coordinate (default `tests/e2e/playbooks/bench_run.yml`). |
| `--reboot-playbook PATH` | Playbook used by `--reboot-between` (default `tests/e2e/playbooks/reboot_vms.yml`). |
| `--reboot-between` | Reboot the VMs at each sweep boundary (a change of `(scenario, transport-path)` group). |
| `--loaded-latency` | Open-loop loaded tail-latency sweep: one `--scenario` (echo/http1) across `--rate` levels. |
| `--matched-throughput` | Open-loop matched-throughput comparison: every transport path at one `--rate`. |
| `--rate N` | Open-loop target request rate (req/s), repeatable for `--loaded-latency`. Maps to the client's `--target-rps` (`bench_target_rps`). |
| `--dry-run` | List the planned coordinates and exit — run nothing. |

The default closed-loop grid and the open-loop offered-load scenarios are mutually exclusive per
invocation: pass `--loaded-latency` or `--matched-throughput` (with `--scenario` + `--rate`) to run
the open-loop coordinates, or omit both for the fixed saturation grid. `report.py` mirrors this with
its own `--loaded-latency` / `--matched-throughput` / `--rate` board renderers. See the
[offered-load scenarios](../../docs/benchv3/scenario-matrix.md#offered-load-scenarios-open-loop).

Defaults for the inventory/playbook/results paths are resolved relative to the repo root, so the
tool works regardless of the caller's working directory.

The fixed grid runs each native coordinate once with `shared-fd`, not once
per completion mode. TCP has no RDMA completion mode. The grid axes,
path→mode/transport mapping, and the invalid-coordinate rules (no gRPC busy/park;
HTTP/1.1 in-flight=1; 8 KiB → ring message size on ring transports only: 8192 for echo,
9216 for the framed gRPC / HTTP-1.1 paths) are encoded once in
`grid.py` from the [scenario matrix](../../docs/benchv3/scenario-matrix.md) — this tool does not
re-document them.

### Result naming (collision-proof)

Each result is saved as:

```
results/bench-<scenario>-<path>-<mode>-<transport>-<conns>conn-<threads>thr-<inflight>if-<payload>B-<utc>-<commit>-<runid>.json
```

with a `.meta.json` provenance sidecar carrying what the result JSON does not record (duration,
warmup, vCPU, connection multiple, commit, run id). Because the name embeds the **mode/transport**,
the **payload**, a UTC timestamp, the git commit, and a per-invocation run id, runs across
coordinates, payloads, repeats, days, and machines never overwrite each other. A
`run-summary-<runid>.json` records which coordinates succeeded or failed (a single coordinate
failure — including a launcher error such as a missing `ansible-playbook` — never aborts the sweep).
When a `results/` directory accumulates multiple sweeps or SKUs, pass `report.py --run-id <id>` to
scope a report to one sweep. The fixed-grid report rejects mixed RDMA stream API versions
and completion modes, including missing versus explicit metadata. TCP baselines remain
unversioned. `report.py` ignores the `.meta.json` sidecars and the run summary
when parsing results (it reads the sidecars only for caption provenance).

A single coordinate failure never aborts the sweep — it is recorded and the sweep continues.

## Validating without a cloud

You can smoke-test the **Python tooling and `--dry-run` planning** locally without two cloud VMs by
bringing up a software-RDMA device:

```
just setup-siw    # or: just setup-rxe
```

A full two-VM (`vm1`/`vm2`) sweep still needs the two-host inventory above; the loopback path only
validates the tool wiring and the planned coordinates. The unit tests
(`python3 -m unittest discover -s tests/benchv3/tests`) exercise grid expansion, result naming, and
table rendering with no VMs at all.
