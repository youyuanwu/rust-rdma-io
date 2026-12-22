import csv
import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import cli
import collect
import local


HOSTS = {"vm1": dict(vcpus=16, cores=8, sku="server"),
         "vm2": dict(vcpus=8, cores=4, sku="client")}


def measure(point, directory, rate=100, errors=0, version="v3", cpu=2):
    result = {k: point[k] for k in ("threads", "connections", "mode", "transport", "in_flight")}
    result.update(payload_bytes=point["payload"], duration_secs=point["duration"],
                  throughput_rps=rate, total_requests=rate * point["duration"], errors=errors,
                  latency_us={"p50": 10, "p99": 20}, cpu_seconds=1, cpu_us_per_op=cpu, peak_rss_kb=4096)
    if result["transport"] not in ("tcp", "rsocket"):
        result["api_version"] = version
    for key in ("completion_mode", "target_rps"):
        if key in point:
            result[key] = point[key]
    (directory / "bench-test.json").write_text(json.dumps(result))
    return 0


class CollectionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "results").mkdir()

    def test_local_echo_separates_rsocket_and_native_poll_modes(self):
        cfg, points = local.plan(dict(transport="send-recv,rsocket", repeats=1,
                                     completion_mode="default,busy-poll"))
        self.assertEqual([(p["transport"], p["completion_mode"], p.get("api_version"))
                          for p in points],
                         [("send-recv", "shared-fd", "v3"), ("send-recv", "busy-poll", "v3"),
                          ("rsocket", "blocking", None), ("rsocket", "busy-poll", None)])
        for options in (dict(transport="rsocket", completion_mode="fd"),
                        dict(transport="send-recv", completion_mode="blocking")):
            with self.assertRaisesRegex(ValueError, "completion_mode"):
                local.plan(options)

        collect.save(self.root / "config.json", dict(settings=cfg, points=points,
                     commit="test", command="local", date="2026-12-21"))
        collect.save(self.root / "status.json", {"skipped": []})
        for i, point in enumerate(points):
            sample = dict(point, payload_bytes=point["payload"], duration_secs=point["duration"],
                          errors=0, total_requests=10, throughput_rps=10, latency_us=dict(p50=1, p99=2))
            path = self.root / "results" / f"{i:05d}-1.json"
            collect.save(path, sample)
        collect.report(self.root)
        text = (self.root / "report.md").read_text()
        self.assertIn("| rsocket | blocking | - | 1 |", text)
        self.assertIn("| rsocket | busy-poll | - | 1 |", text)
        self.assertIn("| send-recv | busy-poll | v3 | 1 |", text)
        collect.save(path, dict(sample, completion_mode="blocking"))
        with self.assertRaisesRegex(ValueError, "completion_mode=busy-poll"):
            collect.report(self.root)

    def test_local_v3_repeats_and_previous_run_comparison(self):
        env = dict(link="rxe0/1", ip="192.0.2.1", server_cpu=2, client_cpu=4)
        order = []

        def attempt(binaries, host, point, directory):
            order.append(point["api_version"])
            measure(point, directory, rate=100 if len(order) <= 2 else 120)
            sample = json.loads((directory / "bench-test.json").read_text())
            sample["latency_us"]["max"] = 700000
            sample["rxe"] = dict(rcvd_rnr_err=2, completer_retry_err=2, out_of_seq_request=1)
            collect.save(directory / "bench-test.json", sample)
            return 0

        args = ["run", "--local", "--output", str(self.root), "--transport", "credit-ring", "--repeats", "2"]
        with patch.object(local, "environment", return_value=env), \
                patch.object(local, "attempt", side_effect=attempt), \
                patch.object(local, "query", return_value={"target_directory": self.root}), \
                patch.object(subprocess, "run"), \
                patch.object(subprocess, "check_output", return_value="test"):
            cli.main(args)
            self.assertEqual(order, ["v3", "v3"])
            first = next((self.root / "local-rxe").iterdir())
            args.extend(["--baseline", str(first)])
            cli.main(args)
            second = next(p for p in first.parent.iterdir() if p != first)
            text = (second / "report.md").read_text()
            self.assertNotIn("v1", text)
            self.assertIn("| credit-ring | shared-fd | v3 |", text)
            self.assertIn("700000 | 4 | 4 | 2 | +20.0% | +0.0%", text)
            for change in (["--in-flight", "8"], ["--completion-mode", "fd"]):
                with self.assertRaisesRegex(ValueError, "same environment and points"):
                    cli.main([*args, *change])

    def test_local_failed_shutdown_preserves_logs_not_results(self):
        (self.root / "logs").mkdir()
        env = dict(link="rxe0/1", ip="192.0.2.1", server_cpu=2, client_cpu=4)
        _, points = local.plan(dict(transport="send-recv", payload=8192))
        server = Mock(returncode=1)
        server.poll.return_value = None

        def start(command, **kwargs):
            self.assertNotIn("--api-version", command)
            self.assertEqual(command[command.index("--completion-mode") + 1], "shared-fd")
            self.assertEqual(command[command.index("--payload") + 1], "8192")
            kwargs["stderr"].write("v3 server listening on 192.0.2.1:45678 (stream-echo/send-recv, SharedFd)\n")
            kwargs["stderr"].flush()
            return server

        with patch.object(local, "counters", return_value={}), \
                patch.object(subprocess, "Popen", side_effect=start), \
                patch.object(subprocess, "run") as client:
            with self.assertRaisesRegex(RuntimeError, "server exited 1"):
                local.attempt(self.root, env, points[0], self.root)
        self.assertIn("192.0.2.1:45678", client.call_args.args[0])
        command = client.call_args.args[0]
        self.assertNotIn("--api-version", command)
        self.assertEqual(command[command.index("--completion-mode") + 1], "shared-fd")
        self.assertEqual(command[command.index("--payload") + 1], "8192")
        server.terminate.assert_called_once()
        self.assertTrue((self.root / "server.log").exists())
        self.assertFalse(list((self.root / "results").iterdir()))

    def test_asymmetric_smt_pair_and_framing(self):
        points = list(collect.plan(collect.settings({"connections": "2,16"}), HOSTS))
        for p in points:
            if p["transport"] not in ("tcp", "rsocket"):
                self.assertEqual(p["api_version"], "v3")
            else:
                self.assertNotIn("api_version", p)
            self.assertIn(p["connections"], (2, 16))
            self.assertEqual(p["threads"], 8)
            if p["mode"].startswith(("rh1", "tcp1")):
                self.assertEqual(p["in_flight"], 1)
            if p["payload"] == 8192 and "ring" in p["transport"]:
                self.assertEqual(p["ring_max_msg"], 8192 if p["mode"] == "stream-echo" else 9216)
        self.assertEqual({p["mode"] for p in points if p["transport"] == "read-ring"},
                         {"stream-echo", "rh2", "rh1"})

    def test_ring_write_limits_allow_smaller_explicit_overrides(self):
        opts = dict(transport="read-ring,credit-ring", payload=1024)
        _, points = local.plan(opts.copy())
        self.assertEqual({p["transport"]: p["ring_max_msg"] for p in points},
                         {"read-ring": 4096, "credit-ring": 4096})
        _, points = local.plan(dict(opts, ring_max_msg=1024))
        self.assertEqual([p["ring_max_msg"] for p in points], [1024, 1024])

    def test_regular_adds_busy_poll_only_to_echo_and_keeps_single_tcp_reference(self):
        cfg = collect.settings(dict(per_load=True, connections=2, in_flight=4,
                                    payload=64, transports="credit-ring,rsocket,tcp"))
        points = list(collect.plan(cfg, HOSTS))
        self.assertEqual([(p["mode"], p["transport"], p.get("completion_mode")) for p in points], [
            ("stream-echo", "credit-ring", "shared-fd"), ("stream-echo", "credit-ring", "busy-poll"),
            ("stream-echo", "rsocket", "blocking"), ("stream-echo", "rsocket", "busy-poll"),
            ("echo", "tcp", None), ("rh2", "credit-ring", "shared-fd"), ("tcp", "tcp", None),
            ("rh1", "credit-ring", "shared-fd"), ("tcp1", "tcp", None)])
        for p in points:
            with patch.object(subprocess, "run") as launcher:
                collect.ansible_measure("hosts")(p, self.root)
            params = json.loads(launcher.call_args.args[0][-1])
            self.assertNotIn("bench_api_version", params)
            if p["transport"] == "tcp":
                self.assertNotIn("bench_completion_mode", params)
            else:
                self.assertEqual(params["bench_completion_mode"], p["completion_mode"])
            if p["transport"] == "credit-ring":
                self.assertEqual((p["api_version"], p["ring_queue_depth"]), ("v3", 7))
            else:
                self.assertNotIn("api_version", p)
                self.assertNotIn("ring_queue_depth", p)
        for invalid in ({"api_versions": "v3"}, {"api_versions": "v1,v3"}, {"completion": True},
                        {"ring_queue_depth": 8}, {"completion_mode": "fd,shared-fd"},
                        {"completion_mode": "busy-poll"}, {"kind": "unknown"},
                        {"transports": "rsocket", "scenarios": "grpc"},
                        {"transports": "rsocket", "completion_mode": "fd"},
                        {"transports": "read-ring", "scenarios": "echo", "completion_mode": "blocking"}):
            with self.assertRaises(ValueError):
                collect.settings(invalid)

    def test_explicit_collection_mode_is_checked_and_tcp_is_unversioned(self):
        for mode in ("fd", "busy-poll"):
            cfg = collect.settings(dict(profile="smoke", scenarios="echo", transports="read-ring,tcp",
                                        completion_mode=mode))
            native, tcp = collect.plan(cfg, HOSTS)
            self.assertEqual(native["completion_mode"], mode)
            self.assertNotIn("completion_mode", tcp)
            measure(dict(native, completion_mode="shared-fd"), self.root)
            with self.assertRaisesRegex(ValueError, f"expected completion_mode={mode}"):
                collect.read_sample(self.root / "bench-test.json", native)

    def test_regular_peaks_and_medians_keep_completion_modes_separate(self):
        cfg = collect.settings(dict(profile="smoke", scenarios="echo"))
        points = list(collect.plan(cfg, HOSTS))
        config = dict(settings=cfg, points=points, commit="test", command="test", date="2026-12-21")
        rates = iter([100, 200, 300, 400, 50])
        collect.run(points, cfg, self.root, lambda p, d: measure(p, d, rate=next(rates)), Mock())
        collect.save(self.root / "status.json", {"skipped": []})
        collect.save(self.root / "config.json", config)
        collect.report(self.root)
        text = (self.root / "report.md").read_text()
        for row in ["read-ring | shared-fd | 100.0", "read-ring | busy-poll | 200.0",
                    "rsocket | blocking | 300.0", "rsocket | busy-poll | 400.0"]:
            self.assertIn(f"| {row} |", text)
        self.assertIn("800%", text)
        cfg["per_load"] = True
        collect.save(self.root / "config.json", config)
        collect.report(self.root)
        text = (self.root / "report.md").read_text()
        self.assertIn("| tcp | - | - | 1 |", text)
        self.assertIn("| read-ring | shared-fd | v3 | 1 |", text)
        self.assertIn("| rsocket | blocking | - | 1 |", text)

    def test_fd_comparison_pairs_every_native_load_without_pruning(self):
        cfg = collect.settings(dict(kind="fd-compare", connections="1,2", payload=64,
                                    in_flight=4, repeats=1))
        points = list(collect.plan(cfg, HOSTS))
        self.assertEqual(len(points), 36)
        self.assertEqual({p["transport"] for p in points}, {"send-recv", "read-ring", "credit-ring"})
        for fd, shared in zip(points[::2], points[1::2]):
            self.assertEqual(fd["completion_mode"], "fd")
            self.assertEqual(dict(fd, completion_mode="shared-fd"), shared)
        collect.save(self.root / "config.json", dict(settings=cfg, points=points,
                     commit="test", command="test", date="2026-12-22"))

        def launch(point, directory):
            if point["completion_mode"] == "shared-fd":
                return measure(point, directory, rate=150, cpu=1.5)
            return measure(point, directory)

        status = collect.run(points, cfg, self.root, launch, Mock())
        collect.save(self.root / "status.json", status)
        collect.report(self.root)
        text = (self.root / "report.md").read_text()
        self.assertIn("| send-recv | fd | v3 | 1 |", text)
        self.assertIn("| send-recv | shared-fd | v3 | 1 |", text)
        self.assertEqual(text.count("| +50.0% | -25.0% |"), 18)
        for invalid in (dict(transports="rsocket"), dict(transports="tcp"),
                        dict(completion_mode="fd"), dict(per_load=False)):
            with self.assertRaisesRegex(ValueError, "fd-compare"):
                collect.settings(dict(kind="fd-compare", **invalid))

    def test_discovery_confirms_top_two_and_matching_tcp_then_resumes(self):
        args = ["collect", "--output", str(self.root), "--commit", "test", "--inventory", "inventory"]
        calls = []
        rates = iter([10, 20, 900, 80, 60, 50, 30, 5, 25, 0, 85, 60, 50, 30, 5, 30, 87, 60, 50, 30, 5])

        def launch(point, directory):
            calls.append((point["transport"], point["connections"]))
            rate = next(rates)
            return measure(point, directory, rate=rate, errors=int(rate == 0))

        with patch.object(collect, "discover", return_value=HOSTS), \
                patch.object(collect.ssh_runner, "launcher", return_value=launch):
            with self.assertRaisesRegex(ValueError, "00003-2: .*errors=0"):
                cli.main([*args, "--profile", "full", "--scenario", "grpc", "--transport", "read-ring,tcp",
                          "--payload", "64", "--connections", "1,2,4,8", "--in-flight", "1"])
            self.assertEqual(calls[:8], [(t, n) for t in ("read-ring", "tcp") for n in (1, 2, 4, 8)])
            args.extend(["--resume", "latest"])
            cli.main(args)
            self.assertEqual(calls[10], ("read-ring", 8))
            cli.main(args)
            self.assertEqual(len(calls), 21)
        directory = next(self.root.glob("*/*/plan.json")).parent
        status = json.loads((directory / "status.json").read_text())
        self.assertEqual(status["confirmed"], [2, 3, 4, 5, 6, 7])
        with (directory / "summary.csv").open() as stream:
            rows = list(csv.DictReader(stream))
        self.assertEqual(len(rows), 20)
        self.assertEqual(sum(r["stage"] == "discovery" for r in rows), 8)
        text = (directory / "report.md").read_text()
        self.assertIn("| read-ring | shared-fd | 85.0 |", text)
        self.assertNotIn("900.0", text)
        self.assertIn("00003-1..3", text)

    def test_two_stage_preview_and_exhaustive_override(self):
        args = ["collect", "--dry-run", "--vcpu", "1", "--profile", "full", "--commit", "test"]
        with redirect_stdout(io.StringIO()) as out:
            cli.main(args)
        self.assertIn("Discovery: 560", out.getvalue())
        self.assertIn("up to 808 samples", out.getvalue())
        args.extend(["--sampling", "exhaustive"])
        with redirect_stdout(io.StringIO()) as out:
            cli.main(args)
        self.assertIn("up to 1680 samples", out.getvalue())
        for conflict in (dict(profile="fixed"), dict(repeats=1), dict(kind="fd-compare")):
            with self.assertRaisesRegex(ValueError, "two-stage"):
                collect.settings(dict(sampling="two-stage", **conflict))

    def test_archived_versioned_results_are_checked_and_compared_per_load(self):
        directory = self.root
        _, current = local.plan(dict(transport="send-recv", connections="1,2"))
        for point in current:
            del point["completion_mode"]  # Before completion modes were recorded.
        points = [dict(p, api_version=v) for p in current for v in ("v1", "v3")]
        settings = dict(api_versions=["v1", "v3"], repeats=3)
        collect.save(directory / "config.json", dict(settings=settings, points=points,
                     commit="test", command="archived", date="2026-12-19"))
        collect.save(directory / "status.json", {"skipped": []})
        rates = iter([100, 2000, 100, 120, 120, 120, 200, 200, 200, 100, 100, 100])
        for index, point in enumerate(points):
            for repeat in range(1, 4):
                measure(point, directory, rate=next(rates), version=point["api_version"])
                (directory / "bench-test.json").replace(directory / "results" / f"{index:05d}-{repeat}.json")
        collect.report(directory)
        report = (directory / "report.md").read_text()
        self.assertIn("+20.0%", report)
        self.assertIn("-50.0%", report)
        with (directory / "summary.csv").open() as stream:
            self.assertEqual({r["api_version"] for r in csv.DictReader(stream)}, {"v1", "v3"})
        result = directory / "results" / "00001-1.json"
        result.write_text((directory / "results" / "00000-1.json").read_text())
        with self.assertRaisesRegex(ValueError, "api_version=v3"):
            collect.report(directory)

    def test_yaml_and_cli_precedence(self):
        config = self.root / "test.yaml"
        config.write_text("profile: smoke\nthreads: 2\nconnections: [1, 4]\nsampling: exhaustive\n")
        with patch.object(collect, "collect") as run:
            cli.main(["collect", "--config", str(config), "--threads", "1,3"])
        cfg = collect.settings(run.call_args.args[0].options)
        points = list(collect.plan(cfg, HOSTS))
        self.assertEqual({(p["threads"], p["connections"]) for p in points},
                         {(1, 1), (1, 4), (3, 1), (3, 4)})
        self.assertEqual(cfg["sampling"], "exhaustive")
        for bad in ({"repeats": 0}, {"typo": "x"}, {"transports": "invalid"},
                    {"reboot": "yes"}, {"payload": 8192, "ring_max_msg": 16385}):
            with self.assertRaises(ValueError):
                list(collect.plan(collect.settings(bad), HOSTS))

    def test_resume_only_successful_samples_and_regenerate_report(self):
        args = ["collect", "--output", str(self.root), "--commit", "test"]
        launcher = Mock(side_effect=[0])
        with patch.object(collect, "discover", return_value=HOSTS), \
                patch.object(collect, "ansible_measure", return_value=launcher):
            with self.assertRaisesRegex(RuntimeError, "0 result files"):
                cli.main([*args, "--profile", "smoke", "--runner", "ansible", "--scenario", "grpc",
                          "--payload", "64,8192", "--repeats", "2"])
            args.extend(["--resume", "latest"])
            launcher.side_effect = lambda p, d: measure(p, d, errors=int(launcher.call_count == 3))
            with self.assertRaisesRegex(ValueError, "errors=0"):
                cli.main(args)
            launcher.side_effect = measure
            cli.main(args)
            self.assertEqual(launcher.call_count, 10)
            cli.main(args)
            self.assertEqual(launcher.call_count, 10)
            args.extend(["--duration", "12"])
            with self.assertRaisesRegex(ValueError, "plan changed"):
                cli.main(args)
        directory = next(self.root.glob("*/*/plan.json")).parent
        with (directory / "summary.csv").open() as stream:
            rows = list(csv.DictReader(stream))
        self.assertEqual(len({r["sample"] for r in rows}), 8)
        self.assertEqual({r["payload_bytes"] for r in rows}, {"64", "8192"})
        self.assertEqual({r["completion_mode"] for r in rows}, {"shared-fd", "-"})
        self.assertIn("RDMA completion mode: `shared-fd`", (directory / "report.md").read_text())
        self.assertIn("1.0x | 1.0x | 100%", (directory / "report.md").read_text())
