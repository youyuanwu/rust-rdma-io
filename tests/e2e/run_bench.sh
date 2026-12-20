#!/bin/bash
# Run RDMA benchmarks
# Usage:
#   ./run_bench.sh --mode rh2 --connections 4   # Specific config
#   ./run_bench.sh --matrix                     # Full matrix

set -e
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -z "${ANSIBLE_INVENTORY:-}" ]]; then
    cd "$SCRIPT_DIR"
fi

# Defaults
MODE=""
TRANSPORT=""
CONNECTIONS=""
THREADS=""
DURATION="10"
PAYLOAD="64"
MATRIX=false

# Matrix defaults
MATRIX_MODES="rh2"
MATRIX_TRANSPORTS="send-recv"
MATRIX_CONNECTIONS="1 4 16"
MATRIX_THREADS="1 2"

while [[ $# -gt 0 ]]; do
    case $1 in
        --mode)          MODE="$2"; shift 2 ;;
        --transport)     TRANSPORT="$2"; shift 2 ;;
        --connections)   CONNECTIONS="$2"; shift 2 ;;
        --threads)       THREADS="$2"; shift 2 ;;
        --duration)      DURATION="$2"; shift 2 ;;
        --payload)       PAYLOAD="$2"; shift 2 ;;
        --matrix)        MATRIX=true; shift ;;
        --matrix-modes)       MATRIX_MODES="$2"; shift 2 ;;
        --matrix-transports)  MATRIX_TRANSPORTS="$2"; shift 2 ;;
        --matrix-connections) MATRIX_CONNECTIONS="$2"; shift 2 ;;
        --matrix-threads)     MATRIX_THREADS="$2"; shift 2 ;;
        -h|--help)
            echo "Usage: $0 [OPTIONS]"
            echo ""
            echo "Single run:"
            echo "  --mode <rh2|tcp|rh1|tcp1|stream-echo|echo>  Protocol mode [default: rh2]"
            echo "  --transport <send-recv|read-ring|credit-ring|tcp>  Use tcp for echo [default: send-recv]"
            echo "  --connections <N>          Concurrent connections [default: 1]"
            echo "  --threads <N>             Worker threads [default: 1]"
            echo "  --duration <SECS>         Test duration [default: 10]"
            echo "  --payload <BYTES>         Payload size [default: 64]"
            echo ""
            echo "Matrix run:"
            echo "  --matrix                  Run full matrix"
            echo "  --matrix-modes <LIST>     Modes to test [default: 'rh2']"
            echo "  --matrix-transports <LIST>  Transports to test [default: 'send-recv']"
            echo "  --matrix-connections      Connection counts [default: '1 4 16']"
            echo "  --matrix-threads          Thread counts [default: '1 2']"
            echo ""
            echo "Examples:"
            echo "  $0 --mode rh2 --connections 4"
            echo "  $0 --matrix"
            echo "  $0 --matrix --matrix-connections '1 4'"
            exit 0
            ;;
        *) echo "Unknown option: $1"; exit 1 ;;
    esac
done

INVENTORY="${ANSIBLE_INVENTORY:-inventory_local.py}"

run_one() {
    local m="$1" x="$2" c="$3" th="$4"
    echo "=== mode=$m transport=$x connections=$c threads=$th ==="
    ansible-playbook -i "$INVENTORY" "$SCRIPT_DIR/playbooks/bench_run.yml" \
        -e "bench_mode=$m" \
        -e "bench_transport=$x" \
        -e "bench_connections=$c" \
        -e "bench_threads=$th" \
        -e "bench_duration=$DURATION" \
        -e "bench_payload=$PAYLOAD"
}

if [[ "$MATRIX" != "true" ]]; then
    # Single run
    run_one "${MODE:-rh2}" "${TRANSPORT:-send-recv}" "${CONNECTIONS:-1}" "${THREADS:-1}"
else
    exec python3 "$SCRIPT_DIR/../benchv3/collect.py" --inventory "$INVENTORY" --legacy shell \
        "$MATRIX_MODES" "$MATRIX_TRANSPORTS" "$MATRIX_CONNECTIONS" "$MATRIX_THREADS" \
        "$DURATION" "$PAYLOAD"
fi
