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

# Use the local Ansible configuration and libvirt inventory, as in CI
(cd tests/e2e && python3 ../benchv3/cli.py run --mode rh2 --runner ansible)

# Raw transport bandwidth/latency (perftest + qperf)
./tests/e2e/run_tests.sh playbooks/perf_bench.yml
```

See [v3 stream benchmarks](#v3-stream-benchmarks) for completion modes and
queue sizing, or the [fixed-workload grid](../../docs/benchv3/README.md)
for cross-host comparisons.

### Hardware-sized benchmark collection

Use the [benchmark CLI](../benchv3/README.md) from the repository root.
`just bench` uses `build/inventory.json` unless you set `ANSIBLE_INVENTORY`
or pass `--inventory`. New runs store the plan, hardware, CSV, Markdown
and validated JSON in a unique directory under `build/bench/`.

```sh
just bench collect --dry-run --vcpu 1 --profile full
just bench collect --profile smoke
just bench collect --comparison fd-compare --scenario grpc
just bench collect --profile full --sampling exhaustive
just bench collect --resume latest
just bench report build/bench/ENVIRONMENT/TIMESTAMP
```

### V3 stream benchmarks

For single-host RXE iteration without Ansible, see
[`just bench run --local`](../benchv3/README.md#local-rxe-stream-comparison).

Deploy the same release build to both hosts. Single remote runs use
Ansible by default. Use `--save-logs` to keep the server and client logs
and `--rust-log` to select a tracing filter. The playbook waits for the
server to drain and exit successfully before publishing results.

```sh
just bench run --runner ansible --mode rh2 --transport send-recv \
    --in-flight 8 --save-logs --rust-log rdma_io_bench=trace,rdma_io=debug
just bench run --mode stream-echo --transport rsocket --completion-mode blocking
just bench run --mode stream-echo --transport rsocket --completion-mode busy-poll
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
- For v3, `bench run` passes the same completion mode to **both** endpoints.
  `shared-fd` (benchmark default) uses one CQ pair per driver. `--completion-mode fd`
  uses one pair per connection and remains the library default. Both park on
  notifications. `--completion-mode busy-poll` requires `--mode stream-echo`.
  When invoking the binaries directly, match `--completion-mode`,
  `--connections`, `--in-flight` and ring settings on both ends. Each shared
  CQ must fit the sum of its per-connection queue depths, including the extra
  READ, token and FIN receive slots for read-ring. See [queue sizing](../../docs/design/rdma-io-v3/completion-modes.md#sizing-shared-fd-queues).
  The benchmark sizes both queues for the requested workload rather than
  using the library's 4096-entry preset. If either queue exceeds device
  capacity, reduce the load or explicitly select `fd` in a separate run.
  V3 JSON records the effective `completion_mode`; `plan.json` maps each
  result's numeric ID to its complete workload.
- The collector's RDMA `echo` scenario always uses `stream-echo`.
  TCP remains a separate baseline. `--per-load` selects the
  per-load stream report instead of a peak summary.
  The stream report shows per-metric medians across repeats at each load. The CSV
  includes `completion_mode` and, for native RDMA, `api_version` as metadata.
- `--transport rsocket` uses `blocking` by default. Match the mode on both
  endpoints and check the [librdmacm shutdown caveat](../../docs/design/rsocket/README.md#connection-scaling-and-blocking-overhead)
  before testing many connections. Client CPU includes the blocking poller.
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
- On MANA try `just bench collect --transport read-ring,credit-ring`. V3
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
just bench run --inventory build/inventory.json --mode rh2 --transport read-ring
```

With a custom inventory, specify a playbook explicitly: the default suite
installs software RXE. Deploy the benchmark binaries before running a benchmark.

The playbooks also work against non-libvirt hosts (e.g. cloud VMs with a real
RoCEv2 NIC). Supply your own inventory with a `vms` group containing `vm1`
(server) and `vm2` (client). Two optional per-host vars:

- `rdma_ip` — the address used for RDMA traffic, if different from the SSH
  address (defaults to `ansible_host`).
- `bench_out_dir` — scratch directory on the controller when using
  `bench_run.yml` directly (defaults to `/tmp`). The CLI manages it automatically.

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
