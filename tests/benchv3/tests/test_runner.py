"""Exercise the public CLI without contacting benchmark hosts."""

import csv
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import cli
import collect
import grid
from test_collect import HOSTS, measure


class RunnerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.common = ["--output", temp.name, "--commit", "test", "--inventory", "inventory"]
        discovery = patch.object(collect, "discover", return_value=HOSTS)
        discovery.start()
        self.addCleanup(discovery.stop)

    def directory(self):
        return next(self.root.glob("*/*/plan.json")).parent

    def test_debug_run_preserves_logs_and_plan(self):
        def playbook(command, *, env):
            self.assertIsNone(env)
            self.assertEqual(command[:3], ["ansible-playbook", "-i", "inventory"])
            self.assertEqual(command[3].name, "bench_run.yml")
            point = {k.removeprefix("bench_"): v for k, v in json.loads(command[-1]).items()}
            self.assertEqual(point["rust_log"], "rdma_io=debug,other=trace")
            self.assertTrue(point["save_logs"])
            self.assertEqual(point["completion_mode"], "blocking")
            self.assertNotIn("api_version", point)
            out = Path(point["out_dir"])
            (out / "server.log").write_text("drained")
            return subprocess.CompletedProcess(command, measure(point, out))

        with patch.object(subprocess, "run", side_effect=playbook):
            cli.main(["run", *self.common, "--mode", "stream-echo", "--transport", "rsocket",
                      "--rust-log", "rdma_io=debug,other=trace", "--save-logs"])
        root = self.directory()
        self.assertEqual((root / "logs/00000-1/server.log").read_text(), "drained")
        self.assertTrue((root / "results/00000-1.json").exists())
        self.assertIn("rsocket | blocking", (root / "report.md").read_text())

    def test_bundled_inventory_uses_its_ansible_config_unless_overridden(self):
        args = ["collect", *self.common, "--inventory", str(collect.LOCAL_INVENTORY),
                "--profile", "smoke", "--scenario", "grpc", "--transport", "tcp"]

        def playbook(command, *, env):
            self.assertEqual(env["ANSIBLE_CONFIG"], str(collect.E2E / "ansible.cfg"))
            point = {k.removeprefix("bench_"): v for k, v in json.loads(command[-1]).items()}
            return subprocess.CompletedProcess(command, measure(point, Path(point["out_dir"])))

        with patch.dict(os.environ), patch.object(subprocess, "run", side_effect=playbook) as ansible, \
                patch.object(collect.ssh_runner, "launcher", return_value=measure) as ssh:
            os.environ.pop("ANSIBLE_CONFIG", None)
            cli.main(args)
            ansible.assert_called_once()
            ssh.assert_not_called()
            cli.main([*args, "--runner", "ssh"])
            ssh.assert_called_once_with(str(collect.LOCAL_INVENTORY))

    def test_failed_ansible_exit_cannot_publish_json(self):
        def failed(point, directory):
            measure(point, directory)
            (directory / "server.log").write_text("failed")
            return 2

        with patch.object(collect, "ansible_measure", return_value=failed):
            with self.assertRaisesRegex(RuntimeError, "ansible exit 2"):
                cli.main(["run", *self.common, "--runner", "ansible"])
        root = self.directory()
        self.assertFalse(list((root / "results").iterdir()))
        self.assertTrue(list(root.glob("failures/*/server.log")))
        with self.assertRaisesRegex(ValueError, "incomplete collection"):
            cli.main(["report", str(root)])

    def test_fixed_grid_has_one_sample_per_cell_and_regenerates_both_tables(self):
        with patch.object(collect.ssh_runner, "launcher", return_value=measure):
            cli.main(["collect", *self.common, "--profile", "fixed"])
        root = self.directory()
        with (root / "summary.csv").open() as stream:
            rows = list(csv.DictReader(stream))
        self.assertEqual(len(rows), 168)
        self.assertEqual(len({r["sample"] for r in rows}), 168)
        self.assertEqual({r["threads"] for r in rows}, {"8"})
        self.assertEqual({r["connections"] for r in rows}, {"8", "16", "32"})
        self.assertEqual({r["completion_mode"] for r in rows}, {"shared-fd", "-"})
        report = root / "report.md"
        before = report.read_text()
        self.assertEqual(before.count("### Table A"), 6)
        self.assertEqual(before.count("### Table B"), 6)
        report.unlink()
        cli.main(["report", str(root)])
        self.assertEqual(report.read_text(), before)

    def test_fixed_offered_load_validates_rate_and_keeps_tiers_separate(self):
        for rates, label in [("100", "matched-throughput"), ("100,200", "loaded-latency")]:
            with self.subTest(rates=rates), patch.object(collect.ssh_runner, "launcher", return_value=measure):
                output = self.root / label
                cli.main(["collect", *self.common, "--output", str(output), "--profile", "fixed",
                          "--scenario", "echo", "--payload", "64", "--in-flight", "256", "--rate", rates])
                root = next(output.glob("*/*/plan.json")).parent
                text = (root / "report.md").read_text()
                self.assertIn(label, text)
                self.assertIn("target rps | achieved rps", text)
                self.assertIn("**in-flight (capacity):** 256", text)
                points = json.loads((root / "plan.json").read_text())["points"]
                self.assertEqual(len(points), 4 * len(rates.split(",")))
                self.assertIn("--target-rps", grid.client_args(points[0]))
                file = root / "results/00000-1.json"
                collect.save(file, dict(json.loads(file.read_text()), target_rps=999))
                with self.assertRaisesRegex(ValueError, "target_rps"):
                    cli.main(["report", str(root)])

    def test_fixed_rejects_incompatible_workloads(self):
        for options in (dict(rate=100, scenarios="grpc"), dict(rate=100, scenarios="echo", in_flight="1,4"),
                        dict(kind="fd-compare"), dict(transports="rsocket"), dict(connections=2),
                        dict(connections_mult=3), dict(repeats=2)):
            with self.subTest(options=options), self.assertRaises(ValueError):
                collect.settings(dict(profile="fixed", **options))

    def test_reboot_requires_cli_opt_in_even_on_resume(self):
        config = self.root / "sweep.yaml"
        config.write_text("profile: smoke\nscenarios: grpc\nreboot: each\n")
        args = ["collect", *self.common, "--config", str(config)]
        with patch.object(collect.ssh_runner, "launcher", return_value=measure), \
                patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as reboot:
            with self.assertRaisesRegex(ValueError, "--reboot"):
                cli.main(args)
            cli.main([*args, "--reboot", "never"])
            reboot.assert_not_called()
            cli.main([*args, "--reboot", "each"])
            reboot.assert_called_once()
            with self.assertRaisesRegex(ValueError, "repeat the reboot policy"):
                cli.main(["collect", *self.common, "--resume", "latest"])

    def test_fixed_sweep_reboots_only_when_entering_another_rdma_path(self):
        args = ["collect", *self.common, "--profile", "fixed", "--scenario", "echo",
                "--connections-mult", "1", "--in-flight", "1,64"]
        with patch.object(collect.ssh_runner, "launcher", return_value=measure), \
                patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as reboot:
            cli.main(args)
            reboot.assert_not_called()
            cli.main([*args, "--reboot", "sweep"])
            self.assertEqual(reboot.call_count, 2)

    def test_exhaustive_reboots_only_between_new_samples(self):
        cfg = collect.settings(dict(profile="smoke", scenarios="grpc", connections="1,2", reboot="each"))
        points = list(collect.plan(cfg, HOSTS))
        (self.root / "results").mkdir()
        reboot = Mock(return_value=0)
        collect.run(points, cfg, self.root, measure, reboot)
        self.assertEqual(reboot.call_count, 3)
        collect.run(points, cfg, self.root, measure, reboot)
        self.assertEqual(reboot.call_count, 3)
