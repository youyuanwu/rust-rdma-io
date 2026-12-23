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
| `bench_smoke.yml` | Check the release binaries over v3 gRPC or stream echo, including server shutdown |
| `perf_bench.yml` | Bandwidth/latency micro-benchmark: perftest (`ib_write_bw`/`ib_write_lat`) + qperf (`tcp_bw`/`tcp_lat`) |

## Benchmark smoke tests

Use [net-bench](https://github.com/youyuanwu/net-bench) for local RXE runs,
hardware comparisons, collections and reporting. This repository owns the
[Rust binaries](../rdma-io-bench) and tests them directly, without checking
out a second repository. On the QEMU pair:

```bash
# Build release binaries
cargo build -p rdma-io-bench --release

# Setup RDMA on VMs (load rxe module, create rxe0 device)
./tests/e2e/run_tests.sh playbooks/setup_rdma.yml

# Deploy binaries + certs to VMs (generates certs in build/certs/ if missing)
./tests/e2e/run_tests.sh playbooks/deploy_bench.yml

# Exercise each CI case using the bundled Ansible config and libvirt inventory
./tests/e2e/run_tests.sh playbooks/bench_smoke.yml -e bench_mode=rh2
./tests/e2e/run_tests.sh playbooks/bench_smoke.yml -e bench_mode=stream-echo

# Raw transport bandwidth/latency (perftest + qperf)
./tests/e2e/run_tests.sh playbooks/perf_bench.yml
```

Both smoke cases use SEND/RECV, SharedFd, one worker, one connection and
one 64-byte request in flight. They require a nonempty, error-free JSON
measurement and a clean exit from both processes. They do not rank
performance, apply throughput thresholds or create benchmark archives.
The guest limits the client to 46 seconds plus a five-second kill grace;
Ansible also bounds the client task to 60 seconds. On Linux the server
host needs Python 3.9+ and `pidfd_open` (kernel 5.3+). The test checks
the server executable and per-run log before signaling it. A server that
does not drain within ten seconds is forcibly stopped and fails the test.

### V3 stream benchmarks

Use the same release build on both hosts. The following settings describe
the binaries themselves, not net-bench's named flavor defaults.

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
- For v3, pass the same completion mode to **both** endpoints.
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
  V3 JSON records the effective `completion_mode` and `api_version`.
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
- On MANA, v3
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
ANSIBLE_INVENTORY=build/inventory.json ./tests/e2e/run_tests.sh playbooks/bench_smoke.yml -e bench_mode=rh2
```

With a custom inventory, specify a playbook explicitly: the default suite
installs software RXE. Deploy the benchmark binaries before running a benchmark.

The playbooks also work against non-libvirt hosts (e.g. cloud VMs with a real
RoCEv2 NIC). Supply your own inventory with a `vms` group containing `vm1`
(server) and `vm2` (client). Set `rdma_ip` per host if the RDMA address
differs from `ansible_host`.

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
