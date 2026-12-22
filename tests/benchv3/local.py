"""Run v3 and rsocket stream echo on one Linux host using RXE."""

import json
import math
import os
import re
import statistics
import subprocess
import time
from datetime import datetime, timezone
from pathlib import Path

import collect
import grid
from report import read_plan, read_sample


def query(*args):
    return json.loads(subprocess.check_output(args, text=True))


def environment(device):
    links = [link for link in query("rdma", "-j", "link", "show")
             if link["ifname"].startswith("rxe") and link.get("state") == "ACTIVE"
             and (device is None or link["ifname"] == device)]
    if len(links) != 1:
        raise ValueError("expected one active RXE link; select one with --device rxe0")
    link = links[0]
    netdev = link["netdev"]
    addresses = query("ip", "-j", "-4", "addr", "show", "dev", netdev, "scope", "global")
    ips = [addr["local"] for interface in addresses for addr in interface["addr_info"]]
    if len(ips) != 1:
        raise ValueError(f"expected one global IPv4 address on {netdev}, got {ips}")

    cores = {}
    for cpu in sorted(os.sched_getaffinity(0)):
        siblings = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list")
        cores.setdefault(siblings.read_text().strip(), cpu)
    if len(cores) < 2:
        raise ValueError("local RXE needs two physical cores in the allowed CPU set")
    server, client = list(cores.values())[-2:]
    return dict(link=f"{link['ifname']}/{link['port']}", netdev=netdev, ip=ips[0],
                server_cpu=server, client_cpu=client)


def counters(link):
    stats, = query("rdma", "-j", "statistic", "show", "link", link)
    keys = ("rcvd_rnr_err", "completer_retry_err", "out_of_seq_request")
    if not all(isinstance(stats.get(key), int) for key in keys):
        raise ValueError(f"{link} does not report the required RXE counters: {keys}")
    return {key: stats[key] for key in keys}


def plan(options):
    transport = options.pop("transport", "read-ring")
    modes = options.pop("completion_mode", "default")
    unknown = options.keys() - {"duration", "warmup", "payload", "repeats", "connections",
                                "in_flight", "ring_max_msg", "ring_queue_depth"}
    if unknown:
        raise ValueError(f"unknown local options: {unknown}")
    defaults = dict(profile="smoke", scenarios="echo", transports=transport, per_load=True,
                    threads=1, connections=1, in_flight=4, repeats=3, duration=5, warmup=2)
    cfg = collect.settings({**defaults, **options})
    if "tcp" in cfg["transports"]:
        raise ValueError("local RXE requires an RDMA transport")
    if not isinstance(modes, list):
        modes = str(modes).split(",")
    if not modes:
        raise ValueError("empty completion_mode")
    cfg["completion_mode"] = modes
    return cfg, list(collect.plan(cfg, {"local": dict(vcpus=1, cores=1)}))


def listening(server, log, ip):
    # Let RDMA CM allocate the port.
    deadline = time.monotonic() + 10
    while server.poll() is None:
        match = re.search(r"(?:v3|rsocket) server listening on (" + re.escape(ip) + r":\d+) ",
                          log.read_text())
        if match:
            return match[1]
        if time.monotonic() >= deadline:
            raise RuntimeError(f"server startup timed out: {log}")
        time.sleep(0.02)
    raise RuntimeError(f"server exited {server.returncode} during startup: {log}")


def attempt(binaries, env, point, directory):
    common = grid.endpoint_args(point)
    log = directory / "server.log"
    client_log = directory / "client.log"
    raw = directory / "bench-local.json"
    before = counters(env["link"])
    with log.open("w") as stderr:
        server = subprocess.Popen(["taskset", "-c", str(env["server_cpu"]),
                                   binaries / "rdma-bench-server", "--bind", env["ip"] + ":0",
                                   *common], stdout=stderr, stderr=stderr)
        try:
            addr = listening(server, log, env["ip"])
            with raw.open("w") as output, client_log.open("w") as errors:
                subprocess.run(["taskset", "-c", str(env["client_cpu"]),
                                binaries / "rdma-bench-client", "--connect", addr, *common,
                                *grid.client_args(point)],
                               stdout=output, stderr=errors, check=True,
                               timeout=grid.client_timeout(point))
            if server.poll() is not None:
                raise RuntimeError(f"server exited early ({server.returncode}): {log}")
        finally:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
                raise RuntimeError(f"server shutdown timed out: {log}") from None
    if server.returncode:
        raise RuntimeError(f"server exited {server.returncode}: {log}")
    data = read_sample(raw, point)
    maximum = data["latency_us"].get("max")
    if not isinstance(maximum, (int, float)) or not math.isfinite(maximum) or maximum < 0:
        raise ValueError(f"{raw}: invalid maximum latency")
    after = counters(env["link"])
    delta = {key: after[key] - before[key] for key in before}
    if min(delta.values()) < 0:
        raise RuntimeError(f"{env['link']} counters reset during measurement")
    data["rxe"] = delta
    collect.save(raw, data)
    print(f"  {data['throughput_rps']:,.1f} req/s, max {data['latency_us']['max']} us, {delta}")
    return 0


def baseline_metrics(directory, env, points):
    config = read_plan(directory)
    status = json.loads((directory / "status.json").read_text())
    if (status.get("skipped") != [] or config["points"] != points or
            json.loads((directory / "environment.json").read_text()) != env):
        raise ValueError("baseline requires a completed local run with the same environment and points")
    metrics = []
    for i, point in enumerate(points):
        samples = [read_sample(directory / "results" / f"{i:05d}-{n}.json", point)
                   for n in range(1, config["settings"]["repeats"] + 1)]
        cpu = [s.get("cpu_us_per_op") for s in samples]
        metrics.append(dict(throughput_rps=statistics.median(s["throughput_rps"] for s in samples),
                            cpu_us_per_op=statistics.median(cpu) if all(cpu) else None))
    return metrics


def run(args, options):
    cfg, points = plan(options)
    cfg.update(runner="local", save_logs=True)
    if args.dry_run:
        return collect.preview(cfg, points)
    env = environment(args.device)
    subprocess.run(["cargo", "build", "--release", "-p", "rdma-io-bench"], cwd=collect.ROOT, check=True)
    metadata = query("cargo", "metadata", "--manifest-path", collect.ROOT / "Cargo.toml",
                     "--no-deps", "--format-version", "1")
    binaries = Path(metadata["target_directory"]) / "release"
    commit = subprocess.check_output(["git", "-C", collect.ROOT, "rev-parse", "HEAD"], text=True).strip()
    if subprocess.check_output(["git", "-C", collect.ROOT, "status", "--porcelain"]):
        commit += "-dirty"
    now = datetime.now(timezone.utc)
    directory = args.output.resolve() / "local-rxe" / now.strftime("%Y%m%dT%H%M%S.%fZ")
    config = dict(settings=cfg, points=points, commit=commit, date=now.date().isoformat(), command=args.command)
    if args.baseline:
        config["baseline"] = baseline_metrics(args.baseline, env, points)

    def measure(point, tmp):
        return attempt(binaries, env, point, tmp)

    collect.execute(directory, config, env, lambda: measure)
    print((directory / "report.md").read_text())
