import csv
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import collect
import local


HOSTS = {"vm1": dict(vcpus=16, cores=8, sku="server"),
         "vm2": dict(vcpus=8, cores=4, sku="client")}


def emit(args, rate=100, errors=0, version="v3"):
    vars = json.loads(args[0])
    result = {k: vars["bench_" + k] for k in ("threads", "connections", "mode", "transport", "in_flight")}
    result.update(payload_bytes=vars["bench_payload"], duration_secs=vars["bench_duration"],
                  throughput_rps=rate, total_requests=rate * vars["bench_duration"], errors=errors,
                  latency_us={"p50": 10, "p99": 20}, cpu_seconds=1, cpu_us_per_op=2, peak_rss_kb=4096)
    if result["transport"] != "tcp":
        result["api_version"] = version
    if "bench_completion_mode" in vars:
        result["completion_mode"] = vars["bench_completion_mode"]
    (Path(vars["bench_out_dir"]) / "bench-test.json").write_text(json.dumps(result))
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
        with self.assertRaisesRegex(ValueError, "transports"):
            collect.settings(dict(transports="rsocket"))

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

        def attempt(binaries, host, point, directory, name):
            order.append(point["api_version"])
            emit([json.dumps({"bench_out_dir": str(directory),
                              **{"bench_" + k: v for k, v in point.items()}})],
                 rate=100 if len(order) <= 2 else 120)
            sample = json.loads((directory / "bench-test.json").read_text())
            sample["latency_us"]["max"] = 700000
            sample["rxe"] = dict(rcvd_rnr_err=2, completer_retry_err=2, out_of_seq_request=1)
            collect.save(directory / "results" / f"{name}.json", sample)

        args = Mock(output=self.root, options=["transport=credit-ring", "repeats=2"])
        with patch.object(local, "environment", return_value=env), \
                patch.object(local, "attempt", side_effect=attempt), \
                patch.object(local, "query", return_value={"target_directory": self.root}), \
                patch.object(subprocess, "check_output", return_value="test"):
            local.run(args)
            self.assertEqual(order, ["v3", "v3"])
            first = next((self.root / "local-rxe").iterdir())
            args.options.append(f"baseline={first}")
            local.run(args)
            second = next(p for p in first.parent.iterdir() if p != first)
            text = (second / "report.md").read_text()
            self.assertNotIn("v1", text)
            self.assertIn("| credit-ring | shared-fd | v3 |", text)
            self.assertIn("700000 | 4 | 4 | 2 | +20.0% | +0.0%", text)
            for change in ("in_flight=8", "completion_mode=fd"):
                with self.assertRaisesRegex(ValueError, "same environment and points"):
                    local.run(Mock(output=self.root, options=[*args.options, change]))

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
                local.attempt(self.root, env, points[0], self.root, "00000-1")
        self.assertIn("192.0.2.1:45678", client.call_args.args[0])
        command = client.call_args.args[0]
        self.assertNotIn("--api-version", command)
        self.assertEqual(command[command.index("--completion-mode") + 1], "shared-fd")
        self.assertEqual(command[command.index("--payload") + 1], "8192")
        server.terminate.assert_called_once()
        self.assertTrue((self.root / "logs/00000-1-server.log").exists())
        self.assertFalse(list((self.root / "results").iterdir()))

    def test_asymmetric_smt_pair_and_framing(self):
        points = list(collect.plan(collect.settings({"connections": "2,16"}), HOSTS))
        for p in points:
            if p["transport"] != "tcp":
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

    def test_only_v3_streams_and_single_tcp_reference(self):
        cfg = collect.settings(dict(per_load=True, connections=2, in_flight=4,
                                    payload=64, transports="credit-ring,tcp"))
        points = list(collect.plan(cfg, HOSTS))
        self.assertEqual(len(points), 6)
        for i, mode in enumerate(("stream-echo", "rh2", "rh1")):
            v3, tcp = points[i*2:i*2+2]
            self.assertEqual((v3["mode"], v3["api_version"], v3["ring_queue_depth"]), (mode, "v3", 7))
            launcher = Mock()
            collect.launch(launcher, v3, self.root)
            params = json.loads(launcher.call_args.args[0][0])
            self.assertNotIn("bench_api_version", params)
            self.assertEqual(params["bench_completion_mode"], "shared-fd")
            self.assertNotIn("api_version", tcp)
            self.assertNotIn("completion_mode", tcp)
            self.assertEqual(tcp["transport"], "tcp")
        for invalid in ({"api_versions": "v3"}, {"api_versions": "v1,v3"}, {"completion": True},
                        {"ring_queue_depth": 8}, {"completion_mode": "fd,shared-fd"},
                        {"completion_mode": "busy-poll"}):
            with self.assertRaises(ValueError):
                collect.settings(invalid)

    def test_explicit_collection_mode_is_checked_and_tcp_is_unversioned(self):
        for mode in ("fd", "busy-poll"):
            cfg = collect.settings(dict(profile="smoke", scenarios="echo", completion_mode=mode))
            native, tcp = collect.plan(cfg, HOSTS)
            self.assertEqual(native["completion_mode"], mode)
            self.assertNotIn("completion_mode", tcp)
            collect.launch(emit, dict(native, completion_mode="shared-fd"), self.root)
            with self.assertRaisesRegex(ValueError, f"expected completion_mode={mode}"):
                collect.read_sample(self.root / "bench-test.json", native)

    def test_mixed_completion_modes_only_compare_in_separate_per_load_rows(self):
        cfg = collect.settings(dict(profile="smoke", scenarios="echo"))
        native, tcp = collect.plan(cfg, HOSTS)
        points = [tcp, native, dict(native, completion_mode="fd")]
        config = dict(settings=cfg, points=points, commit="test", command="test", date="2026-12-21")
        collect.run(points, cfg, self.root, emit, Mock())
        collect.save(self.root / "status.json", {"skipped": []})
        collect.save(self.root / "config.json", config)
        with self.assertRaisesRegex(ValueError, "cannot mix completion modes"):
            collect.report(self.root)
        cfg["per_load"] = True
        collect.save(self.root / "config.json", config)
        collect.report(self.root)
        text = (self.root / "report.md").read_text()
        self.assertIn("| tcp | - | - | 1 |", text)
        self.assertIn("| read-ring | shared-fd | v3 | 1 |", text)
        self.assertIn("| read-ring | fd | v3 | 1 |", text)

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
                collect.launch(lambda args: emit(args, rate=next(rates), version=point["api_version"]),
                               point, directory)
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
        config.write_text("profile: smoke\nthreads: 2\nconnections: [1, 4]\nadaptive: false\n")
        cfg = collect.settings(collect.options([f"config={config}", "threads=1,3"]))
        points = list(collect.plan(cfg, HOSTS))
        self.assertEqual({(p["threads"], p["connections"]) for p in points},
                         {(1, 1), (1, 4), (3, 1), (3, 4)})
        self.assertFalse(cfg["adaptive"])
        for bad in ({"repeats": 0}, {"typo": "x"}, {"transports": "invalid"},
                    {"reboot": "yes"}, {"payload": 8192, "ring_max_msg": 16385}):
            with self.assertRaises(ValueError):
                list(collect.plan(collect.settings(bad), HOSTS))

    def test_saturation_is_per_series_and_fixed_grid_never_prunes(self):
        cfg = collect.settings(dict(profile="smoke", scenarios="grpc", connections="1,2,4,8",
                                    reboot="each"))
        points = list(collect.plan(cfg, HOSTS))
        reboot = Mock(return_value=0)
        skipped = collect.run(points, cfg, self.root, emit, reboot)
        self.assertEqual(skipped, [3, 7])
        self.assertEqual(reboot.call_count, 5)
        launch = Mock(side_effect=emit)
        self.assertEqual(collect.run(points, dict(cfg, adaptive=False), self.root, launch, reboot), [])
        self.assertEqual(launch.call_count, 2)

    def test_legacy_matrices_preserve_order_controls_and_failure_status(self):
        args = Mock(legacy="bench", inventory="hosts", output=self.root,
                    options=["rh2 stream-echo tcp", "read-ring send-recv", "2", "3", "64",
                             "15", "false", "4"])
        launcher = Mock(side_effect=[1, 0, 0, 0, 0])
        with patch.object(collect.run_matrix, "ansible_launcher", return_value=launcher), \
                patch.object(collect.time, "sleep") as sleep:
            with self.assertRaisesRegex(RuntimeError, "1 failed"):
                collect.legacy(args)
            self.assertEqual(sleep.call_count, 4)
        cases = [json.loads(call.args[0][0]) for call in launcher.call_args_list]
        self.assertEqual([(p["bench_mode"], p["bench_transport"]) for p in cases],
                         [("rh2", "read-ring"), ("rh2", "send-recv"), ("stream-echo", "read-ring"),
                          ("stream-echo", "send-recv"), ("tcp", "tcp")])
        self.assertEqual(cases[-1], dict(bench_out_dir=str(self.root), bench_mode="tcp",
                         bench_transport="tcp", bench_threads="2", bench_connections="2",
                         bench_duration="3", bench_payload="64",
                         bench_in_flight="4"))
        echo = list(collect.legacy_points("echo", ["tcp read-ring", "1 4", "1", "3",
                                                   "64", "0", "false", "128"]))
        self.assertEqual(len(echo), 4)
        self.assertEqual(echo[0]["mode"], "echo")
        self.assertEqual(echo[-1], dict(mode="stream-echo", transport="read-ring", in_flight="4",
                         connections="1", threads="1", duration="3", payload="64",
                         ring_queue_depth="128"))
        shell = list(collect.legacy_points("shell", ["rh2", "read-ring", "1 4", "1 2", "5", "64"]))
        self.assertEqual([(p["connections"], p["threads"]) for p in shell],
                         [("1", "1"), ("1", "2"), ("4", "1"), ("4", "2")])

    def test_resume_only_successful_samples_and_regenerate_report(self):
        args = Mock(output=self.root, inventory="test", options=[
            "profile=smoke", "scenarios=grpc", "payload=64,8192", "repeats=2", "commit=test"])
        launcher = Mock(side_effect=[0])
        with patch.object(collect, "discover", return_value=HOSTS), \
                patch.object(collect.run_matrix, "ansible_launcher", return_value=launcher):
            with self.assertRaisesRegex(RuntimeError, "0 result files"):
                collect.collect(args)
            args.options = ["resume=true", "commit=test"]
            launcher.side_effect = lambda a: emit(a, errors=int(launcher.call_count == 3))
            with self.assertRaisesRegex(ValueError, "errors=0"):
                collect.collect(args)
            launcher.side_effect = emit
            collect.collect(args)
            self.assertEqual(launcher.call_count, 10)
            collect.collect(args)
            self.assertEqual(launcher.call_count, 10)
            args.options.append("duration=12")
            with self.assertRaisesRegex(ValueError, "plan changed"):
                collect.collect(args)
        directory = next(self.root.glob("*/*/config.json")).parent
        with (directory / "summary.csv").open() as stream:
            rows = list(csv.DictReader(stream))
        self.assertEqual(len({r["sample"] for r in rows}), 8)
        self.assertEqual({r["payload_bytes"] for r in rows}, {"64", "8192"})
        self.assertEqual({r["completion_mode"] for r in rows}, {"shared-fd", "-"})
        self.assertIn("RDMA completion mode: `shared-fd`", (directory / "report.md").read_text())
        self.assertIn("1.0x | 1.0x | 100%", (directory / "report.md").read_text())
