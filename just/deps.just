# Ubuntu/Debian packages for the Rust workspace and hardware RDMA tests.
BUILD_PACKAGES := "build-essential libibverbs-dev librdmacm-dev protobuf-compiler cmake libclang-dev libssl-dev pkg-config"
RUNTIME_PACKAGES := "rdma-core ibverbs-utils iproute2"
RDMA_PACKAGES := BUILD_PACKAGES + " " + RUNTIME_PACKAGES

# Install missing packages for building the workspace.
ensure-build-deps: (_packages "install" BUILD_PACKAGES)

# Install missing packages for building and testing the workspace.
ensure-rdma-deps: (_packages "install" RDMA_PACKAGES)

# Check packages and run the workspace's header, library and tool checks.
check-build-deps: (_packages "check" BUILD_PACKAGES)
    {{RDMA_ROOT}}/scripts/check-build-deps.sh
    @command -v cmake

# Check build and RDMA runtime dependencies without installing anything.
check-rdma-deps: check-build-deps (_packages "check" RUNTIME_PACKAGES)
    @command -v ibv_devices
    @command -v rdma

_packages action packages:
    #!/usr/bin/env bash
    set -euo pipefail
    missing=()
    for pkg in {{packages}}; do
        if ! dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q 'install ok installed'; then
            missing+=("$pkg")
        fi
    done
    if [ ${#missing[@]} -gt 0 ]; then
        echo "Missing packages: ${missing[*]}" >&2
        if [ "{{action}}" = check ]; then exit 1; fi
        sudo apt-get update
        sudo apt-get install -y "${missing[@]}"
    fi
