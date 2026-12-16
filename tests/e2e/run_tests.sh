#!/bin/bash
# Run Ansible E2E tests
# Usage: ./run_tests.sh [playbook] [extra ansible args]
#        ./tests/e2e/run_tests.sh [playbook]  (from repo root)

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

PLAYBOOK=""
EXTRA_ARGS=()

for arg in "$@"; do
    if [[ -z "$PLAYBOOK" && "$arg" == *.yml ]]; then
        PLAYBOOK="$arg"
    else
        EXTRA_ARGS+=("$arg")
    fi
done

if [[ -n "${ANSIBLE_INVENTORY:-}" && -z "$PLAYBOOK" ]]; then
    echo "Specify a playbook for a custom inventory; the default suite installs software RXE." >&2
    exit 1
fi

# Default playbook
PLAYBOOK="${PLAYBOOK:-playbooks/run_tests.yml}"
# Strip prefix if running from repo root
PLAYBOOK="${PLAYBOOK#tests/e2e/}"

if [[ -z "${ANSIBLE_INVENTORY:-}" ]]; then
    cd "$SCRIPT_DIR"
elif [[ "$PLAYBOOK" == playbooks/* ]]; then
    PLAYBOOK="$SCRIPT_DIR/$PLAYBOOK"
fi
INVENTORY="${ANSIBLE_INVENTORY:-inventory_local.py}"

echo "=== Running RDMA E2E Tests ==="
echo "Playbook: $PLAYBOOK"
echo "Inventory: $INVENTORY"
if [[ ${#EXTRA_ARGS[@]} -gt 0 ]]; then
    echo "Extra args: ${EXTRA_ARGS[*]}"
fi
echo ""

# Check inventory
echo "=== Inventory ==="
ansible-inventory -i "$INVENTORY" --graph vms
echo ""

ansible-playbook -i "$INVENTORY" "$PLAYBOOK" -v "${EXTRA_ARGS[@]}"
