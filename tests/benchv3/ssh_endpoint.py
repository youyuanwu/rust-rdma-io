"""Run on a benchmark VM via SSH; stdin controls the endpoint lifetime."""

import os
from pathlib import Path
import resource
import select
import subprocess
import sys


def main():
    role, timeout, minimum, *args = sys.argv[1:]
    timeout = int(timeout)
    memory = Path("/proc/meminfo").read_text().splitlines()
    available = next(int(line.split()[1]) // 1024 for line in memory if line.startswith("MemAvailable:"))
    if available < int(minimum):
        sys.exit(f"Only {available} MiB available; require {minimum} MiB")
    _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))
    os.environ.update(RUST_LOG="info", RUST_BACKTRACE="1")
    os.chdir(Path.home())
    cmd = [f"bin/rdma-bench-{role}", *args]
    with subprocess.Popen(cmd, stdin=subprocess.DEVNULL) as child:
        try:
            # Wait for child exit or controller EOF without polling during measurement.
            with os.fdopen(os.pidfd_open(child.pid), "rb") as exited:
                readable, _, _ = select.select([sys.stdin, exited], [], [], timeout)
            if not readable:
                sys.exit(f"{role} timed out")
            if role == "client":
                if sys.stdin in readable:
                    sys.exit("client controller disconnected")
                sys.exit(child.wait())
            if child.poll() is not None:
                sys.exit(f"server exited early ({child.returncode})")
            if sys.stdin.readline() != "stop\n":
                sys.exit("server controller disconnected")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
                    sys.exit(f"{role} shutdown timed out")
        sys.exit(child.returncode)


if __name__ == "__main__":
    main()
