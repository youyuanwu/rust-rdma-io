# just/test.just
#
# Connectivity testing for the RDMA VMs via Ansible.

E2E := RDMA_ROOT / "tests/e2e"
AZURE_DIR := E2E / "azure"
LOCATION := env("AZURE_LOCATION", "")
NAME_PREFIX := env("AZURE_NAME_PREFIX", "rdma")
ADMIN_USER := env("AZURE_ADMIN_USER", "azureuser")
SSH_KEY := env("AZURE_SSH_KEY", home_directory() / ".ssh/id_ed25519")

# Generated Ansible inventory path (under the gitignored build/ dir).
INVENTORY := "build/inventory.json"

PLAYBOOKS := E2E / "playbooks"

# Connection-check playbook (SSH network + RDMA subnet).
PLAYBOOK := PLAYBOOKS / "test_connectivity.yml"

# Hardware RDMA preparation playbook (installs userspace stack; no rxe).
PREPARE_PLAYBOOK := PLAYBOOKS / "setup_rdma_hw.yml"

# Reboot playbook (clears an accumulated read-ring RDMA-CM wedge).
REBOOT_PLAYBOOK := PLAYBOOKS / "reboot_vms.yml"

# rping test playbook.
RPING_PLAYBOOK := PLAYBOOKS / "rdma_ping_test.yml"

# perftest / qperf bandwidth + latency benchmark playbook.
PERF_BENCH_PLAYBOOK := PLAYBOOKS / "perf_bench.yml"

# Stock-perftest reproduction of the MANA rdma_cm connection hang.
CM_REPRO_PLAYBOOK := PLAYBOOKS / "perftest_cm_repro.yml"

# Benchmark deploy / run playbooks.
DEPLOY_BENCH_PLAYBOOK := PLAYBOOKS / "deploy_bench.yml"
RUN_BENCH_PLAYBOOK := PLAYBOOKS / "bench_run.yml"

# Playbook that builds the rdma-io integration tests and runs them on an RDMA host.
UNIT_TEST_PLAYBOOK := PLAYBOOKS / "run_unit_tests.yml"

# Directory (controller-side) where bench result JSON is collected.
BENCH_OUT := justfile_directory() / "build/bench"

_require-location:
    @if [ -z {{quote(trim(LOCATION))}} ]; then echo "Set AZURE_LOCATION to the target Azure region." >&2; exit 1; fi

# Create a dedicated resource group for the two Guest RDMA VMs.
azure-group: _require-location
    az group create --name {{quote(RESOURCE_GROUP)}} --location {{quote(LOCATION)}}

# Validate the Azure deployment in an existing resource group.
azure-validate: (_azure "validate")

# Deploy both VMs and refresh their inventory after a successful deployment.
azure-deploy: (_azure "create") inventory-refresh

_azure action: _require-location
    #!/usr/bin/env bash
    set -euo pipefail
    AZURE_SSH_PUBLIC_KEY="$(cat {{quote(SSH_KEY + ".pub")}})"
    export AZURE_SSH_PUBLIC_KEY
    export AZURE_LOCATION={{quote(LOCATION)}}
    az deployment group {{action}} --resource-group {{quote(RESOURCE_GROUP)}} --name main \
      --parameters {{quote(AZURE_DIR / "main.bicepparam")}} \
      --parameters namePrefix={{quote(NAME_PREFIX)}} adminUsername={{quote(ADMIN_USER)}} \
      --query properties.provisioningState -o tsv

# Delete the entire resource group only after confirming its name.
azure-destroy:
    #!/usr/bin/env bash
    set -euo pipefail
    group={{quote(RESOURCE_GROUP)}}
    subscription="$(az account show --query id -o tsv)"
    read -r -p "Type '$group' to delete the entire group in subscription $subscription: " answer
    if [[ -z "$group" || "$answer" != "$group" ]]; then
        echo "Deletion cancelled." >&2
        exit 1
    fi
    az group delete --subscription "$subscription" --name "$group" --yes

# Install Ansible via pipx (user-local, isolated venv).
install-ansible:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v ansible-playbook >/dev/null 2>&1; then
        echo "✓ ansible already installed: $(ansible --version | head -1)"
        exit 0
    fi
    # Ubuntu/Debian ship Python without pip and enforce PEP 668, so use pipx.
    if ! command -v pipx >/dev/null 2>&1; then
        echo "pipx not found; installing via apt (requires sudo)..."
        sudo apt-get update
        sudo apt-get install -y pipx
    fi
    pipx ensurepath
    pipx install --include-deps ansible
    export PATH="$HOME/.local/bin:$PATH"
    ansible --version | head -1
    echo "Note: ensure ~/.local/bin is on your PATH (open a new shell or run 'source ~/.bashrc')."

# Generate the Ansible inventory from the deployed VMs (skips if it already exists).
inventory: (_inventory "cached")

# Force-regenerate the Ansible inventory from the deployed VMs.
inventory-refresh: (_inventory "refresh")

_inventory mode:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "{{mode}}" = cached && -f {{quote(INVENTORY)}} ]]; then
        exit 0
    fi
    python3 {{quote(AZURE_DIR / "generate-inventory.py")}} \
        -g {{quote(RESOURCE_GROUP)}} -p {{quote(NAME_PREFIX)}} -u {{quote(ADMIN_USER)}} \
        -k {{quote(SSH_KEY)}} -o {{quote(INVENTORY)}}

# Check connectivity to the VMs and between them (uses existing inventory if present).
check-connection: inventory
    ansible-playbook -i {{quote(INVENTORY)}} {{PLAYBOOK}}

# Install the RDMA/RoCEv2 stack on the VMs (uses existing inventory if present).
prepare-rdma: inventory
    ansible-playbook -i {{quote(INVENTORY)}} {{PREPARE_PLAYBOOK}}

# Reboot the RDMA VMs to clear an accumulated read-ring RDMA-CM wedge.
# Reboot both by default, or one: `just reboot target=vm1`. Follow with
# `just prepare-rdma` if the userspace stack needs reinstalling.
reboot *ARGS: inventory
    #!/usr/bin/env bash
    set -euo pipefail
    extra=()
    for kv in {{ARGS}}; do extra+=(-e "${kv}"); done
    ansible-playbook -i {{quote(INVENTORY)}} {{REBOOT_PLAYBOOK}} "${extra[@]}"

# Run an rping RDMA test between the VMs (uses existing inventory if present).
rping-test: inventory
    ansible-playbook -i {{quote(INVENTORY)}} {{RPING_PLAYBOOK}}

# Run perftest (ib_write_bw / ib_write_lat) and qperf (tcp_bw / tcp_lat) between
# the VMs. Defaults to the Azure MANA device; override e.g.:
#   just perf-bench bench_dev=roceP30832p0s0
perf-bench *ARGS: inventory
    #!/usr/bin/env bash
    set -euo pipefail
    extra=(-e "bench_dev=mana_0")
    for kv in {{ARGS}}; do extra+=(-e "${kv}"); done
    ansible-playbook -i {{quote(INVENTORY)}} {{PERF_BENCH_PLAYBOOK}} "${extra[@]}"

# Reproduce the Azure MANA rdma_cm connection hang with STOCK perftest (no
# rdma-bench). Runs back-to-back `ib_write_bw -R -q 64` clients and flags any
# that HANG the full timeout (the NIC-level bug). Override e.g.:
#   just cm-repro repro_tool=ib_send_bw repro_iters=30 repro_qps=64
cm-repro *ARGS: inventory
    #!/usr/bin/env bash
    set -euo pipefail
    extra=()
    for kv in {{ARGS}}; do extra+=(-e "${kv}"); done
    ansible-playbook -i {{quote(INVENTORY)}} {{CM_REPRO_PLAYBOOK}} "${extra[@]}"

# Build the rdma-io-bench server/client binaries (release).
build-bench:
    #!/usr/bin/env bash
    set -euo pipefail
    [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    cd {{quote(RDMA_ROOT)}}
    cargo build --release -p rdma-io-bench

# Deploy the benchmark binaries and TLS certs to the VMs (builds first).
deploy-bench: inventory build-bench
    ansible-playbook -i {{quote(INVENTORY)}} {{DEPLOY_BENCH_PLAYBOOK}}

# Build the rdma-io integration tests and run them on a remote RDMA host.
# Runs on a single host (single-process loopback tests), default vm1.
# Override tunables, e.g.: just test-remote host=vm2 filter=read_ring rust_log=info
test-remote *ARGS: inventory
    #!/usr/bin/env bash
    set -euo pipefail
    extra=()
    for kv in {{ARGS}}; do extra+=(-e "test_${kv}"); done
    ansible-playbook -i {{quote(INVENTORY)}} {{UNIT_TEST_PLAYBOOK}} "${extra[@]}"

# Run the gRPC-over-RDMA benchmark between the VMs (uses existing inventory if present).
# Override any tunable, e.g.: just run-bench mode=rh3 transport=read-ring connections=16 threads=16
# Debugging: add `save_logs=true` (optionally `rust_log="rdma_io_bench=trace,rdma_io=debug"`)
# to keep the client/server RUST_LOG output under build/bench/ for one run.
run-bench *ARGS: inventory
    #!/usr/bin/env bash
    set -euo pipefail
    extra=(-e bench_out_dir={{quote(BENCH_OUT)}})
    for kv in {{ARGS}}; do extra+=(-e "bench_${kv}"); done
    ansible-playbook -i {{quote(INVENTORY)}} {{RUN_BENCH_PLAYBOOK}} "${extra[@]}"

# Compare modes and transports. `cpus` sets both connections and worker threads.
# TCP runs once regardless of transport. `in_flight` applies to rh2 and tcp, not rh3.
# Between runs, wait `settle` seconds or reboot both VMs with `reboot_between=true`.
# Example: just bench-matrix "rh2 tcp" "read-ring" 1
bench-matrix modes="rh2 rh3 tcp" transports="send-recv read-ring credit-ring" cpus="8" duration="10" payload="64" require_mw="false" settle="15" reboot_between="false" in_flight="1": inventory
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p {{quote(BENCH_OUT)}}
    count=0
    failed=()
    first=1
    run_one() {
      local m="$1" x="$2"
      # Between combos (not before the first), let the NIC recover. Precedence:
      # reboot (reliable clean NIC at high cpus) > idle `settle`.
      if [ "$first" -eq 0 ]; then
        if [ "{{reboot_between}}" = "true" ]; then
          echo "--- rebooting both VMs before next combo (clean NIC) ---"
          ansible vms -i {{quote(INVENTORY)}} -b -m reboot
          sleep 5   # let RDMA come up after SSH is back
        elif [ "{{settle}}" -gt 0 ]; then
          echo "--- settling {{settle}}s before next combo ---"
          sleep {{settle}}
        fi
      fi
      first=0
      echo "=== mode=$m transport=$x connections={{cpus}} threads={{cpus}} in_flight={{in_flight}} duration={{duration}} payload={{payload}} require_mw={{require_mw}} ==="
      if ansible-playbook -i {{quote(INVENTORY)}} {{RUN_BENCH_PLAYBOOK}} \
        -e "bench_out_dir={{BENCH_OUT}}" \
        -e "bench_mode=$m" \
        -e "bench_transport=$x" \
        -e "bench_require_mw={{require_mw}}" \
        -e "bench_connections={{cpus}}" \
        -e "bench_threads={{cpus}}" \
        -e "bench_in_flight={{in_flight}}" \
        -e "bench_duration={{duration}}" \
        -e "bench_payload={{payload}}"; then
        count=$((count + 1))
      else
        echo "!!! FAILED: mode=$m transport=$x" >&2
        failed+=("$m/$x")
      fi
    }
    for m in {{modes}}; do
      if [ "$m" = "tcp" ]; then
        # TCP baseline has no RDMA transport — run once.
        run_one tcp tcp
      else
        for x in {{transports}}; do
          run_one "$m" "$x"
        done
      fi
    done
    echo "=== matrix complete: $count run(s); results in {{BENCH_OUT}}/bench-*.json ==="
    if [ ${#failed[@]} -gt 0 ]; then
      echo "=== ${#failed[@]} combo(s) failed: ${failed[*]} ===" >&2
      exit 1
    fi

# Sweep the direct transport-level echo benchmark (`--mode echo`) across
# transports x in-flight depths. Unlike bench-matrix, `tcp` here is a *transport*
# (raw-TCP echo baseline), not a mode — it runs once per in-flight value alongside
# the raw RDMA transports. This bypasses tonic/TLS/gRPC entirely, so the numbers
# reflect the transport itself (see docs/design/EchoBenchmark.md). `--in-flight N`
# controls how many requests each connection keeps outstanding, so sweeping it
# shows how pipelining depth affects raw throughput/latency.
# Parameters are positional: transports in_flights cpus duration payload mw_fallback settle reboot_between.
# mw_fallback=true makes the ring transports use the MR rkey instead of a Type-2
# Memory Window (required on Azure MANA NICs). `settle`/`reboot_between` behave as
# in bench-matrix (pause vs power-cycle the NIC between combos).
# Examples:
#   just echo-matrix                                   # default sweep at 8x8
#   just echo-matrix "send-recv tcp" "1 8 32" 8 10 1024
echo-matrix transports="send-recv read-ring credit-ring tcp" in_flights="1 4 16 64" cpus="8" duration="10" payload="64" mw_fallback="true" settle="15" reboot_between="false" ring_queue_depth="0": inventory
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p {{quote(BENCH_OUT)}}
    count=0
    failed=()
    first=1
    run_one() {
      local x="$1" nf="$2"
      # Between combos (not before the first), let the NIC recover. Precedence:
      # reboot (reliable clean NIC at high cpus) > idle `settle`.
      if [ "$first" -eq 0 ]; then
        if [ "{{reboot_between}}" = "true" ]; then
          echo "--- rebooting both VMs before next combo (clean NIC) ---"
          ansible vms -i {{quote(INVENTORY)}} -b -m reboot
          sleep 5   # let RDMA come up after SSH is back
        elif [ "{{settle}}" -gt 0 ]; then
          echo "--- settling {{settle}}s before next combo ---"
          sleep {{settle}}
        fi
      fi
      first=0
      echo "=== mode=echo transport=$x in_flight=$nf connections={{cpus}} threads={{cpus}} duration={{duration}} payload={{payload}} mw_fallback={{mw_fallback}} ring_queue_depth={{ring_queue_depth}} ==="
      if ansible-playbook -i {{quote(INVENTORY)}} {{RUN_BENCH_PLAYBOOK}} \
        -e "bench_out_dir={{BENCH_OUT}}" \
        -e "bench_mode=echo" \
        -e "bench_transport=$x" \
        -e "bench_in_flight=$nf" \
        -e "bench_mw_fallback={{mw_fallback}}" \
        -e "bench_connections={{cpus}}" \
        -e "bench_threads={{cpus}}" \
        -e "bench_duration={{duration}}" \
        -e "bench_ring_queue_depth={{ring_queue_depth}}" \
        -e "bench_payload={{payload}}"; then
        count=$((count + 1))
      else
        echo "!!! FAILED: transport=$x in_flight=$nf" >&2
        failed+=("$x/if$nf")
      fi
    }
    for x in {{transports}}; do
      for nf in {{in_flights}}; do
        run_one "$x" "$nf"
      done
    done
    echo "=== echo matrix complete: $count run(s); results in {{BENCH_OUT}}/bench-echo-*.json ==="
    if [ ${#failed[@]} -gt 0 ]; then
      echo "=== ${#failed[@]} combo(s) failed: ${failed[*]} ===" >&2
      exit 1
    fi

# Summarize all build/bench/bench-*.json results into a Markdown report with charts.
bench-report:
    python3 {{E2E}}/summarize-bench.py -i {{quote(BENCH_OUT)}} -o {{quote(BENCH_OUT / "bench-report.md")}}
