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

See [docs/future/RdmaBenchmark.md](../../docs/future/RdmaBenchmark.md) for full design.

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
