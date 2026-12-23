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
| `deploy_e2e.yml` | Install the cross-VM test and generate a server certificate |
| `stream_smoke.yml` | Verify v3 TLS gRPC or stream echo and both endpoints' shutdown |
| `perf_bench.yml` | Bandwidth/latency micro-benchmark: perftest (`ib_write_bw`/`ib_write_lat`) + qperf (`tcp_bw`/`tcp_lat`) |

## Cross-VM stream tests

CI builds the [rdma-e2e example](../../rdma-io-tests/examples/rdma-e2e.rs)
from the library checkout under test. It needs neither a benchmark crate
nor a second checkout. On the QEMU pair:

```bash
# Build the release test
just build-e2e

# Setup RDMA on VMs (load rxe module, create rxe0 device)
./tests/e2e/run_tests.sh playbooks/setup_rdma.yml

# Install the test under ~/rdma-e2e on both guests
./tests/e2e/run_tests.sh playbooks/deploy_e2e.yml

# Exercise each CI case using the bundled Ansible config and libvirt inventory
./tests/e2e/run_tests.sh playbooks/stream_smoke.yml -e stream_mode=grpc
./tests/e2e/run_tests.sh playbooks/stream_smoke.yml -e stream_mode=echo

# Raw transport bandwidth/latency (perftest + qperf)
./tests/e2e/run_tests.sh playbooks/perf_bench.yml
```

Each case opens one SEND/RECV connection with SharedFd queues sized for
depth one. Echo checks 32 distinct 64-byte requests and replies, then EOF.
gRPC checks 32 unary replies over TLS using the integration suite's Greeter.
Deployment generates a one-day test certificate with OpenSSL on `vm1`;
only the certificate goes to `vm2`. Redeploy to renew it.

Both processes must report success after connection and driver shutdown
and exit with status zero. Each has a 40-second Rust deadline and a guest
timeout of 46 seconds plus a five-second kill grace. Ansible also bounds
the client task to 60 seconds and waits for server exit on failure.

For performance measurements, build and deploy the Rust endpoints from
[net-bench](https://github.com/youyuanwu/net-bench). Its
[hardware preflight](https://github.com/youyuanwu/net-bench#hardware-preflight)
checks queue and registration requirements. See the
[original endpoint notes](https://github.com/youyuanwu/rust-rdma-io/blob/a6ad35959bea47a8960233f7a5da2dbefb4a9de7/tests/e2e/README.md#v3-stream-benchmarks)
when reproducing runs from this repository's earlier revisions.

## Dynamic Inventory

The `inventory_local.py` script reads VM IPs from libvirt DHCP leases.

## Remote / hardware hosts

For Azure provisioning, inventory generation, and `just` recipes, see the
[Azure guide](azure/README.md). The shell runners default to libvirt. To use
a generated inventory instead, run from the repository root:

```bash
ANSIBLE_INVENTORY=build/inventory.json ./tests/e2e/run_tests.sh playbooks/test_connectivity.yml
ANSIBLE_INVENTORY=build/inventory.json ./tests/e2e/run_tests.sh playbooks/stream_smoke.yml -e stream_mode=grpc
```

With a custom inventory, specify a playbook explicitly: the default suite
installs software RXE. Run `just deploy-e2e` before the stream tests.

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
