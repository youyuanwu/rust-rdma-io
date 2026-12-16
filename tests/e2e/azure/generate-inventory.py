#!/usr/bin/env python3
"""Generate an Ansible inventory (JSON) for the deployed RDMA VMs.

Queries ``az vm list-ip-addresses`` for a resource group and writes an Ansible
inventory using the rust-rdma-io e2e convention: a ``vms`` group with host
aliases ``vm1`` (server), ``vm2`` (client), ... Public IPs are used for SSH
(``ansible_host``); private IPs are exposed as ``rdma_ip`` for the RDMA/RoCEv2
traffic between the VMs in tests/e2e/playbooks.

Defaults match tests/e2e/azure/main.bicep.

Example:
    python3 tests/e2e/azure/generate-inventory.py -g rdma-bench-rg
    ansible -i build/inventory.json vms -m ping
"""

import argparse
import json
import os
import shutil
import subprocess
import sys


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("-g", "--resource-group", default="rdma-bench-rg")
    parser.add_argument("-p", "--name-prefix", default="rdma")
    parser.add_argument("-u", "--admin-user", default="azureuser")
    parser.add_argument(
        "-k",
        "--ssh-key",
        default=os.path.expanduser("~/.ssh/id_ed25519"),
    )
    parser.add_argument("-o", "--output", default="build/inventory.json")
    return parser.parse_args()


def query_vm_ips(resource_group: str) -> list:
    if shutil.which("az") is None:
        sys.exit("error: az CLI not found")
    result = subprocess.run(
        [
            "az",
            "vm",
            "list-ip-addresses",
            "--resource-group",
            resource_group,
            "--output",
            "json",
        ],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        sys.exit(f"error: az query failed:\n{result.stderr.strip()}")
    return json.loads(result.stdout)


def build_inventory(data: list, args: argparse.Namespace) -> dict:
    # Collect matching VMs, sorted by name for deterministic vm1/vm2 ordering.
    matched = []
    for entry in data:
        vm = entry.get("virtualMachine", {})
        name = vm.get("name", "")
        if not name.startswith(args.name_prefix):
            continue
        net = vm.get("network", {})
        public_ips = net.get("publicIpAddresses") or []
        private_ips = net.get("privateIpAddresses") or []
        matched.append(
            (
                name,
                public_ips[0].get("ipAddress") if public_ips else None,
                private_ips[0] if private_ips else None,
            )
        )

    if not matched:
        sys.exit(f"error: no VMs with prefix '{args.name_prefix}' found")

    matched.sort(key=lambda t: t[0])

    # Map to the rust-rdma-io e2e convention: group 'vms' with host aliases
    # vm1 (server), vm2 (client), ...  ansible_host = public IP (SSH);
    # rdma_ip = private IP (the RDMA/RoCEv2 subnet used between hosts).
    hosts = {}
    for idx, (name, public_ip, private_ip) in enumerate(matched, start=1):
        hosts[f"vm{idx}"] = {
            "ansible_host": public_ip,
            "rdma_ip": private_ip,
            "vm_name": name,
        }

    return {
        "vms": {
            "hosts": hosts,
            "vars": {
                "ansible_user": args.admin_user,
                "ansible_ssh_private_key_file": args.ssh_key,
                "ansible_ssh_common_args": "-o StrictHostKeyChecking=accept-new",
            },
        }
    }


def main() -> None:
    args = parse_args()
    print(
        f"Querying VMs in resource group '{args.resource_group}' "
        f"(prefix '{args.name_prefix}')...",
        file=sys.stderr,
    )
    data = query_vm_ips(args.resource_group)
    inventory = build_inventory(data, args)

    output_dir = os.path.dirname(args.output)
    if output_dir:
        os.makedirs(output_dir, exist_ok=True)
    with open(args.output, "w") as f:
        json.dump(inventory, f, indent=2)
        f.write("\n")

    count = len(inventory["vms"]["hosts"])
    print(f"Wrote inventory for {count} VM(s) to '{args.output}'.", file=sys.stderr)


if __name__ == "__main__":
    main()
