# Azure Boost Guest RDMA tests

Run these commands from the repository root. The [Bicep template](main.bicep)
creates two Ubuntu 26.04 LTS VMs on one subnet. Both Ethernet NICs use API
`2026-07-01` with Guest RDMA and Accelerated Networking enabled. Each VM has
a static public IP for SSH. The network security group allows inbound SSH
from any address and all traffic within the subnet. Placement is not pinned.

## Prerequisites

- Azure CLI with Bicep, `az login`, and quota for two [supported VM sizes](https://learn.microsoft.com/azure/virtual-network/guest-rdma).
- Python 3, `just`, Ansible (`just install-ansible`), and an SSH key pair.
- For Rust tests and benchmarks, install Rust and run `just check-build-deps`.
  On Ubuntu/Debian, `just ensure-build-deps` installs missing build packages.

## Configure and deploy

Use a **dedicated resource group**. Confirm the active subscription with
`az account show`. Set the region before creating the group, validating, or
deploying. Other recipes do not require a region.

| Environment variable | Default | Purpose |
|---|---|---|
| `AZURE_RESOURCE_GROUP` | `rdma-bench-rg` | Group containing only the test infrastructure |
| `AZURE_LOCATION` | **Required** | Region for the group and resources |
| `AZURE_NAME_PREFIX` | `rdma` | Resource names and inventory filter |
| `AZURE_ADMIN_USER` | `azureuser` | VM login |
| `AZURE_SSH_KEY` | `~/.ssh/id_ed25519` | Private key path for Ansible; use an absolute path |

Both [main.bicep](main.bicep) and [main.bicepparam](main.bicepparam) default
to two `Standard_F1als_v7` VMs (1 vCPU, 2 GiB each). Check SKU availability
in your region and edit `vmSizes` in the parameters file to select another pair.

```sh
export AZURE_LOCATION="<your-azure-region>"
just azure-group       # skip if the dedicated resource group already exists
just azure-validate    # Azure provider validation, no VM deployment
just azure-deploy      # creates billable resources and refreshes inventory
```

The recipes read the corresponding `.pub` file into `AZURE_SSH_PUBLIC_KEY`
for Bicep. No private key is sent to Azure. Older Bicep type catalogs may
report `BCP081` for the NIC API; check the provider validation result.

Changing `imageReference` does not upgrade existing VMs. To switch images,
back up any data and recreate the VMs, retaining the NICs and public IPs.
Detached OS disks remain billable. Reapply the template's NIC settings and
verify `enableGuestRdma` is `true` on both NICs: an active link in the guest
alone does not confirm cross-VM RDMA. Verify the new SSH host keys before
reconnecting, then rerun `just prepare-rdma` and `just deploy-bench`.

## Connect and test

If the VMs already exist, skip deployment and run `just inventory-refresh`.
The [inventory generator](generate-inventory.py) sorts VM names so `vm1`
is the server and `vm2` is the client. It uses public IPs for SSH and
private IPs for RDMA. Both addresses are stored in the ignored inventory file,
not printed by the generator. Recipes reuse `build/inventory.json` if present;
refresh it after changing groups, hosts, or SSH settings.

```sh
just check-connection
just prepare-rdma                         # hardware stack, not software RXE
just rping-test
just test-remote filter=tonic_tests       # one integration test binary on vm1
```

On each VM check `uname -r`, `dpkg-query -W rdma-core`, `ibv_devices`, and
`rdma link show`. Guest RDMA requires kernel `6.8.0-1044-azure` or later
and `rdma-core` `50.0-2ubuntu0.2` or later.

Ubuntu 26.04 can default to an 8 MiB locked-memory limit. This can cause
`ibverbs` to report `Cannot allocate memory` during connection setup even
with free RAM. `just prepare-rdma` raises the benchmark login's allowance
to one eighth of guest RAM if lower. Check `ulimit -l` in a fresh SSH session
(the value is in KiB).

## Benchmark

`just deploy-bench` builds locally. The x86-64 release binaries built on
Ubuntu 24.04 work on the Ubuntu 26.04 x86-64 guests after `just prepare-rdma`;
the VMs do not need a Rust toolchain.

```sh
just deploy-bench
just run-bench mode=rh2 transport=read-ring connections=1 threads=1 in_flight=1
just run-bench mode=tcp connections=1 threads=1 in_flight=1
just bench-report
```

For [hardware-sized sweeps](../README.md#hardware-sized-benchmark-collection),
preview `just bench-collect dry_run=true` and start with `just bench-collect profile=smoke`.
The collector separates payloads and repetitions automatically.

`just bench-matrix` and `just echo-matrix` run legacy sweeps; choose the CPU count
for your VM size. JSON and the generated report are under `build/bench/`.
Use a separate output directory for a different payload, for example
`just BENCH_OUT="$PWD/build/bench-8k" run-bench payload=8192 ring_max_msg=9216`.
The filenames do not include payload size.

For other targets, see the [E2E playbooks and local setup](../README.md).

## Tear down

`just azure-destroy` prompts for the group name and deletes **everything in
that resource group**. Verify the subscription and group before confirming.
