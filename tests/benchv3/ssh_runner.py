"""Direct, bounded SSH sample execution for the hardware-sized collector."""

import json
import os
from pathlib import Path
import shlex
import subprocess
import time

import grid


def ssh_command(host):
    cmd = ["ssh", "-T", "-oBatchMode=yes", "-oConnectTimeout=10",
           "-oServerAliveInterval=5", "-oServerAliveCountMax=3",
           "-oControlMaster=no", "-oControlPath=none"]
    if host.get("ansible_user"):
        cmd.extend(["-l", host["ansible_user"]])
    if host.get("ansible_port"):
        cmd.extend(["-p", str(host["ansible_port"])])
    if host.get("ansible_ssh_private_key_file"):
        cmd.extend(["-i", os.path.expanduser(host["ansible_ssh_private_key_file"])])
    cmd.extend(shlex.split(host.get("ansible_ssh_common_args", "")))
    return [*cmd, "--", host["ansible_host"]]


def launcher(inventory):
    result = subprocess.run(["ansible-inventory", "-i", inventory, "--list"],
                            text=True, stdout=subprocess.PIPE, check=True, timeout=30)
    hosts = json.loads(result.stdout).get("_meta", {}).get("hostvars", {})
    for name in ("vm1", "vm2"):
        if not hosts.get(name, {}).get("ansible_host"):
            raise ValueError(f"runner=ssh requires ansible_host for {name}; otherwise use runner=ansible")
        if hosts[name].get("ansible_connection", "ssh") not in ("smart", "ssh"):
            raise ValueError(f"{name} uses a different connection plugin; use runner=ansible")
    server = ssh_command(hosts["vm1"])
    client = ssh_command(hosts["vm2"])
    ip = hosts["vm1"].get("rdma_ip", hosts["vm1"]["ansible_host"])
    address = f"[{ip}]:50051" if ":" in ip else f"{ip}:50051"
    script = Path(__file__).with_name("ssh_endpoint.py").read_text()

    def measure(point, directory):
        common = [*grid.endpoint_args(point), "--cert", "certs/cert.pem", "--key", "certs/key.pem"]
        limit = grid.client_timeout(point)
        minimum = str(point["min_available_mb"])
        serve = shlex.join(["python3", "-c", script, "server", str(limit + 60), minimum,
                            "--bind", address, *common])
        request = shlex.join(["python3", "-c", script, "client", str(limit), minimum,
                              "--connect", address, *common, *grid.client_args(point)])
        log = directory / "server.log"
        with log.open("w") as stderr, subprocess.Popen(
                [*server, serve], stdin=subprocess.PIPE, stdout=stderr, stderr=stderr) as proc:
            try:
                deadline = time.monotonic() + 20
                while f"server listening on {address} " not in log.read_text():
                    if proc.poll() is not None:
                        raise RuntimeError(f"server exited before listening ({proc.returncode})")
                    if time.monotonic() >= deadline:
                        raise RuntimeError("server startup timed out")
                    time.sleep(0.05)
                with (directory / "bench-client.json").open("w") as output, \
                        (directory / "client.log").open("w") as errors, \
                        subprocess.Popen([*client, request], stdin=subprocess.PIPE,
                                         stdout=output, stderr=errors) as client_run:
                    try:
                        # Keep stdin open until exit; EOF cancels the remote client.
                        client_run.wait(timeout=limit + 20)
                    finally:
                        if client_run.poll() is None:
                            client_run.stdin.close()
                            try:
                                client_run.wait(timeout=15)
                            except subprocess.TimeoutExpired:
                                client_run.kill()
                                client_run.wait()
            finally:
                try:
                    proc.communicate(input=b"stop\n", timeout=20)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise RuntimeError("SSH server shutdown timed out") from None
        if proc.returncode or client_run.returncode:
            raise RuntimeError(f"server exit {proc.returncode}, client exit {client_run.returncode}")
        if "shutdown signal received; draining connections" not in log.read_text():
            raise RuntimeError("missing graceful server shutdown")
        return 0

    return measure
