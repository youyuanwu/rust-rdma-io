# E2E Tests with Ansible

Run the Ansible playbooks on local QEMU/KVM VMs provisioned with Terraform
or on [Azure Boost Guest RDMA VMs](azure/README.md). The local workflow
does not require an Azure subscription or the Azure CLI.

## Prerequisites

```bash
sudo apt install -y ansible
```

## Setup

1. Deploy VMs:
   ```bash
   ./tests/infra-local/scripts/start-vm.sh -y
   ```

2. Verify inventory:
   ```bash
   ./tests/e2e/inventory_local.py --list
   ```

## Run Tests

```bash
# Full suite (setup rxe + connectivity + cross-node rping)
./tests/e2e/run_tests.sh

# Individual playbooks
./tests/e2e/run_tests.sh playbooks/hello_world.yml          # Basic connectivity
./tests/e2e/run_tests.sh playbooks/test_connectivity.yml     # Ping between VMs
./tests/e2e/run_tests.sh playbooks/setup_rdma.yml            # Load rxe, verify RDMA
./tests/e2e/run_tests.sh playbooks/rdma_ping_test.yml        # Cross-node rping
```

## Playbooks

| Playbook | Description |
|----------|-------------|
| `hello_world.yml` | Basic connectivity, OS info |
| `test_connectivity.yml` | Ping between VMs over both the SSH network and the RDMA subnet (`rdma_ip`) |
| `setup_rdma.yml` | **Local/software RDMA:** load rxe module, create rxe0 device, verify with loopback rping |
| `setup_rdma_hw.yml` | **Hardware RDMA (e.g. Azure RoCEv2):** install the RDMA userspace stack (no rxe) |
| `rdma_ping_test.yml` | Cross-node rping (server on VM1, client on VM2) |
| `run_tests.yml` | Full suite: setup + connectivity + rping |
| `deploy_bench.yml` | Generate certs, copy benchmark binaries to VMs |
| `bench_facts.yml` | Read benchmark host topology, memory, OS, RDMA and SKU metadata |
| `bench_run.yml` | Parameterized gRPC benchmark: server on VM1, client on VM2 |
| `perf_bench.yml` | Bandwidth/latency micro-benchmark: perftest (`ib_write_bw`/`ib_write_lat`) + qperf (`tcp_bw`/`tcp_lat`) |

## Benchmarking

```bash
# Build release binaries
cargo build -p rdma-io-bench --release

# Setup RDMA on VMs (load rxe module, create rxe0 device)
./tests/e2e/run_tests.sh playbooks/setup_rdma.yml

# Deploy binaries + certs to VMs (generates certs in build/certs/ if missing)
./tests/e2e/run_tests.sh playbooks/deploy_bench.yml

# Run a single benchmark
./tests/e2e/run_bench.sh --mode rh2 --transport send-recv --connections 4 --threads 2

# Run full benchmark matrix
./tests/e2e/run_bench.sh --matrix

# Raw transport bandwidth/latency (perftest + qperf)
./tests/e2e/run_tests.sh playbooks/perf_bench.yml

# Results saved to /tmp/bench-*.json
```

See [v3 stream benchmarks](#v3-stream-benchmarks) for completion modes and
queue sizing, or the [fixed-workload grid](../../docs/benchv3/README.md)
for cross-host comparisons.

### Hardware-sized benchmark collection

Use `just bench-collect` for the [peak-finding workloads](../../docs/bench/README.md).
It shares the transport mapping and launcher with [bench v3](../benchv3/README.md)
but does **not** change that tool's fixed-workload grid. It never provisions or
deploys VMs. Use Linux hosts with Python 3.10+, `lscpu` and the benchmark binaries
already deployed. Run from the repo root with `build/inventory.json` (Azure:
`just inventory-refresh`), or export `ANSIBLE_INVENTORY` for another inventory.

```bash
# Offline preview: assumes one physical core per vCPU; no Ansible or VMs needed.
just bench-collect dry_run=true vcpus=16 profile=full scenarios=grpc

# Read both hosts and show the upper bound before launching a sweep.
just bench-collect dry_run=true profile=standard
just bench-collect profile=smoke
just bench-collect profile=standard scenarios=echo,grpc

# Identical grid across sizes: set both axes explicitly and disable pruning.
just bench-collect threads=1 connections=1,4,8 in_flight=1,4 payload=64,8192 \
    transports=read-ring,tcp adaptive=false repeats=3
just bench-collect resume=true
just bench-report build/bench/<environment>/<timestamp>
```

| Profile | Defaults |
|---|---|
| `smoke` | One 3 s sample after 1 s warmup, 64 B, 1 connection, depth 1, read-ring vs TCP on echo, gRPC and HTTP/1.1 |
| `standard` (default) | Three 10 s samples after 3 s warmup, 64 B and 8 KiB, all transports, connections up to 4x workers (16x for HTTP/1.1) |
| `full` | As standard, up to 8x workers (64x for HTTP/1.1), deeper scenario-specific pipelines |

`bench-collect` uses `shared-fd` for all native v3 streams. Select one
mode per sweep: `completion_mode=fd` for dedicated queues or
`completion_mode=busy-poll` with `scenarios=echo` for a separate polling
experiment. TCP is unchanged. A different mode requires a new collection.

Standard and full sweeps can take hours. Start with a dry run. Workers default
to the smaller logical CPU count across the pair. Override with `threads`.
HTTP/1.1 always uses depth 1. The collector sets the ring WRITE limit to
the larger of the 4096-byte default and the payload plus 1024 bytes for gRPC and HTTP framing
(no allowance for echo). Override with `ring_max_msg`. At 8 KiB, echo
uses 8192 and framed workloads use 9216. Avoid large fractions of the
64 KiB ring: the collector rejects ring sizes over 16384. Smaller sizes
fragment large byte-stream writes rather than truncating them.

Pass `key=value` overrides or `config=path/to/sweep.yaml` (requires `python3-yaml`
on the controller). CLI values override YAML, which overrides profile defaults.
Use comma-separated lists on the CLI or YAML lists:

```yaml
profile: standard
scenarios: [echo, grpc, http1]
transports: [send-recv, read-ring, credit-ring, tcp]
threads: [1, 2]
connections: [1, 4, 16]
in_flight: [1, 4, 16]
payload: [64, 8192]
duration: 10
warmup: 3
repeats: 3
min_available_mb: 256
adaptive: true
patience: 2
gain_pct: 3
settle: 0
reboot: never
```

- `adaptive=true` stops increasing connections after `patience` consecutive
  points whose median throughput fails to beat the previous best by more than
  `gain_pct` percent. Each path, payload, worker count and depth starts afresh.
  This is a bounded search, not proof of a global maximum. Use `adaptive=false`
  for an exhaustive run. Optional `ring_max_msg` and `ring_queue_depth` override
  ring settings (queue depth 0 = automatic).
- Before each sample both hosts must have `min_available_mb` MiB available.
  This is a headroom check, not a memory allocation limit. `settle` pauses in
  seconds. **Reboots are opt-in**: `reboot=sweep` before a new RDMA mode,
  transport or payload after the first sample; `reboot=each` between all samples.
  Use only on dedicated VMs; see [MANA recovery](../../docs/bench/methodology.md).
- `build/bench/<environment>/<UTC timestamp>/` contains `environment.json`,
  `config.json` (resolved settings and ordered points), `results/<point>-<repeat>.json`
  (zero-based point, one-based repeat), `status.json`, `summary.csv` and `report.md`.
  The recorded commit defaults to this Rust checkout's HEAD. Pass `commit=<revision>`
  if deployed binaries differ. Inventory `bench_sku` overrides Azure size discovery.
  Unavailable driver/firmware fields are not inferred.
- A failed play, timeout, bad result or request error stops the run. Inspect
  Ansible output and `failures.jsonl`; rejected JSON is kept under `failures/`.
  After recovery use `resume=true` for the latest run in this environment or
  `resume=<directory>`. Repeat any non-default reboot policy and commit override.
  Settings, hosts and plan must match. Validated samples are not rerun.
  See [adding benchmark results](../../docs/bench/README.md#adding-results) when publishing.

`just run-bench` remains independent. `just bench-matrix`, `just echo-matrix`
and `run_bench.sh --matrix` use the collector's compatibility path: original
flat filenames and playbook defaults, no hardware probes or adaptive tuning.
The matrix recipes no longer take `require_mw` or `mw_fallback`; `settle`
now follows `payload`. `just bench-report` without a directory still summarizes
flat JSON into Markdown and HTML.

### V3 stream benchmarks

For single-host RXE iteration without Ansible, see
[`just bench-local`](../benchv3/README.md#local-rxe-stream-comparison).

Deploy the same release build to both hosts. `rh1`, `rh2` and `stream-echo`
always use v3. The `api_version` selector has been removed.
Archived v1/v3 collections can still be reported.

The stream servers wait for connections without an idle timeout. An RDMA
accept error ends the run instead of retrying. The [runner](playbooks/bench_run.yml)
bounds the run, signals the server to drain after the client finishes, and
writes result JSON only after both processes exit successfully. It collects
the server log on failure or when `save_logs=true`.

```bash
just deploy-bench
just run-bench mode=rh2 transport=send-recv threads=1 connections=1 in_flight=8

for completion in fd shared-fd; do
    just run-bench mode=stream-echo transport=send-recv \
        completion_mode="$completion" threads=1 connections=16 in_flight=1 \
        payload=64 warmup=2 duration=5
done

just bench-collect profile=smoke per_load=true transports=send-recv \
    in_flight=8 repeats=3 duration=5 warmup=2
```

- V3 uses a routed CM context, one completion driver per process and
  a supervised handoff per connection, including protocol progress for
  rings. A failed owner, handoff, transport or driver fails the run. The
  client checks for late failures before printing its report. Setup retries
  are limited to the transport; an observed TLS error fails the run.
  `tls_shutdown: "unobserved"` in `rh1` and `rh2` JSON means the framework
  does not independently certify TLS shutdown. Tonic can also hide individual
  server handshake failures. Require clean exits at **both** endpoints.
  The [shutdown budget](../../docs/design/rdma-io-v3/stream-shutdown.md#deadlines-and-escalation)
  includes adapters still held by HTTP or TLS.
  Bind the server to its RDMA IP.
  Client CPU measurements include all these tasks. The `rh2` tonic/TLS and
  `rh1` hyper/TLS workloads use the `rdma-io-tonic` adapter, which gives
  OpenSSL socket-style flush semantics for writes already posted to the NIC; it
  still delegates shutdown to the underlying v3 stream. `stream-echo` compares ordered
  bytes without TLS. The `echo` mode now requires `transport=tcp`.
- For v3, `run-bench` passes the same completion mode to **both** endpoints.
  `shared-fd` (benchmark default) uses one CQ pair per driver. `completion_mode=fd`
  uses one pair per connection and remains the library default. Both park on
  notifications. `completion_mode=busy-poll` requires `mode=stream-echo`.
  When invoking the binaries directly, match `--completion-mode`,
  `--connections`, `--in-flight` and ring settings on both ends. Each shared
  CQ must fit the sum of its per-connection queue depths, including the extra
  READ, token and FIN receive slots for read-ring. See [queue sizing](../../docs/design/rdma-io-v3/completion-modes.md#sizing-shared-fd-queues).
  The benchmark sizes both queues for the requested workload rather than
  using the library's 4096-entry preset. If either queue exceeds device
  capacity, reduce the load or explicitly select `fd` in a separate run.
  V3 JSON records the effective `completion_mode`; result and log filenames
  include the mode suffix even when it was selected by default.
- The collector's RDMA `echo` scenario always uses `stream-echo`.
  TCP remains a separate baseline. `per_load=true` selects the
  per-load stream report instead of a peak summary.
  The stream report shows per-metric medians across repeats at each load. The CSV
  includes each RDMA sample's `api_version` as metadata.
- Use `send-recv`, `read-ring` or `credit-ring`. For `send-recv`, match
  `--payload` on **both** `stream-echo` endpoints. The runners pass it to
  both automatically. Slots are `min(payload, 65536)` bytes for echo and
  64 KiB for `rh1` and `rh2`. There are `in_flight + 1` send slots and `max(8, 2 * in_flight)`
  receive data slots per endpoint, plus three receives on the connector
  and two on the acceptor for shutdown and a deferred repost.
  Read-ring uses `max(16, 2 * in_flight)` by default. V3 credit-ring needs room
  for both notification windows plus the token, FIN and DRAINED. The benchmark
  default and maximum window of 7 uses 17 receives. The v1 `--require-mw`,
  HTTP/3 and raw RDMA echo paths were removed.
- On MANA try `transports=read-ring,credit-ring` with the same command. V3
  uses [CM READ limits](../../docs/design/rdma-io-v3/resources.md) and
  [acknowledged RESET](../../docs/design/rdma-io-v3/teardown.md#safe-public-reclamation)
  when the provider lacks QP queries. A failed setup or driver shutdown is
  **not** a valid performance result.

## Dynamic Inventory

The `inventory_local.py` script reads VM IPs from libvirt DHCP leases.

## Remote / hardware hosts

For Azure provisioning, inventory generation, and `just` recipes, see the
[Azure guide](azure/README.md). The shell runners default to libvirt. To use
a generated inventory instead, run from the repository root:

```bash
ANSIBLE_INVENTORY=build/inventory.json ./tests/e2e/run_tests.sh playbooks/test_connectivity.yml
ANSIBLE_INVENTORY=build/inventory.json ./tests/e2e/run_bench.sh --mode rh2 --transport read-ring
```

With a custom inventory, specify a playbook explicitly: the default suite
installs software RXE. Deploy the benchmark binaries before running a benchmark.

The playbooks also work against non-libvirt hosts (e.g. cloud VMs with a real
RoCEv2 NIC). Supply your own inventory with a `vms` group containing `vm1`
(server) and `vm2` (client). Two optional per-host vars:

- `rdma_ip` — the address used for RDMA traffic, if different from the SSH
  address (defaults to `ansible_host`).
- `bench_out_dir` — directory on the controller where `bench_run.yml` writes
  result JSON (defaults to `/tmp`).

For hardware hosts, run `playbooks/setup_rdma_hw.yml` instead of
`playbooks/setup_rdma.yml` (the latter loads the software rxe provider).

## Adding New Tests

Create a new playbook in `playbooks/` directory:

```yaml
---
- name: My Test
  hosts: vms
  tasks:
    - name: Run something
      ansible.builtin.shell: echo "test"
```

## RDMA Setup Details

The `setup_rdma.yml` playbook handles rxe module loading:

1. Tries `modprobe rdma_rxe` (works if VM kernel ships it)
2. If that fails, copies host-built `rdma_rxe.ko` from `build/` and uses `insmod`
3. Auto-detects the VM's primary NIC and creates `rxe0` device
4. Verifies with `ibv_devices` and loopback `rping`

Set `PROJECT_DIR` env var if running from a non-standard location:
```bash
PROJECT_DIR=/path/to/rust-rdma-io ./run_tests.sh
```
