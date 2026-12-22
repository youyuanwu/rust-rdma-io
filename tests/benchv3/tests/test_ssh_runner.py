import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import collect
import ssh_runner


class SSHRunnerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "bin").mkdir()
        (self.root / "results").mkdir()
        home = patch.dict(os.environ, HOME=temp.name)
        home.start()
        self.addCleanup(home.stop)
        hosts = {"vm1": dict(ansible_host="server", rdma_ip="192.0.2.1"),
                 "vm2": dict(ansible_host="client")}
        inventory = json.dumps({"_meta": {"hostvars": hosts}})
        # Run the real endpoint supervisors locally, without Ansible, network or RDMA.
        with patch.object(ssh_runner, "ssh_command", return_value=["sh", "-c"]), \
                patch.object(subprocess, "run") as query:
            query.return_value.stdout = inventory
            self.measure = ssh_runner.launcher("inventory")
        self.cfg = collect.settings(dict(profile="smoke", scenarios="echo", transports="rsocket"))
        self.point = next(collect.plan(self.cfg, {"vm1": dict(vcpus=1)}))
        self.executable("server", """
            echo "$@" >server.args
            trap 'echo "shutdown signal received; draining connections"; exit "$server_rc"' TERM
            echo 'rsocket server listening on 192.0.2.1:50051 (stream-echo/rsocket, Blocking)'
            while true; do sleep 0.02; done
        """)
        self.executable("client", """
            echo "$@" >client.args
            echo '{"mode":"stream-echo","transport":"rsocket","completion_mode":"blocking",
                   "connections":1,"in_flight":1,"threads":1,"duration_secs":3,"payload_bytes":64,
                   "total_requests":30,"throughput_rps":10,"errors":0,"latency_us":{"p50":1,"p99":2}}'
            exit "$client_rc"
        """)

    def executable(self, role, script):
        binary = self.root / "bin" / f"rdma-bench-{role}"
        binary.write_text("#!/bin/sh\n" + script)
        binary.chmod(0o755)

    def run_point(self, server=0, client=0):
        with patch.dict(os.environ, server_rc=str(server), client_rc=str(client)):
            collect.run([self.point], self.cfg, self.root, self.measure, None)

    def test_matching_modes_and_private_address(self):
        self.run_point()
        for role, flag in (("server", "--bind"), ("client", "--connect")):
            args = (self.root / f"{role}.args").read_text()
            self.assertIn(f"{flag} 192.0.2.1:50051", args)
            self.assertIn("--completion-mode blocking", args)
            self.assertNotIn("--api-version", args)
        self.assertIn("--duration 3", args)
        self.assertIn("--warmup 1", args)
        self.assertTrue((self.root / "results/00000-1.json").exists())

    def test_valid_json_cannot_mask_either_endpoint_failing(self):
        for server, client in ((1, 0), (0, 2)):
            with self.assertRaisesRegex(RuntimeError, f"server exit {server}, client exit {client}"):
                self.run_point(server, client)
        self.assertFalse(list((self.root / "results").iterdir()))
        self.assertEqual(len(list(self.root.glob("failures/*/server.log"))), 2)

    def test_client_disconnect_terminates_and_reaps_child(self):
        self.executable("client", "echo $$; exec sleep 5")
        endpoint = Path(ssh_runner.__file__).with_name("ssh_endpoint.py")
        with subprocess.Popen([sys.executable, endpoint, "client", "10", "0"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as supervisor:
            pid = int(supervisor.stdout.readline())
            supervisor.stdin.close()
            self.assertNotEqual(supervisor.wait(timeout=2), 0)
            self.assertIn("client controller disconnected", supervisor.stderr.read())
            self.assertFalse(Path(f"/proc/{pid}").exists())

    def test_memory_guard_stops_before_starting_client(self):
        self.cfg["min_available_mb"] = 10**12
        with self.assertRaisesRegex(RuntimeError, "before listening"):
            self.run_point()
        self.assertFalse((self.root / "client.args").exists())
        self.assertIn("MiB available", next(self.root.glob("failures/*/server.log")).read_text())
