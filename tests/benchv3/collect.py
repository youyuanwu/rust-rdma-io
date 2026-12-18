"""Hardware-sized peak sweeps, separate from the fixed v3 grid."""

import argparse
import itertools
import json
import re
import shlex
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

import grid
import run_matrix
from collection_report import read_sample, report

ROOT = Path(__file__).resolve().parents[2]
PROFILES = {
    "smoke": dict(duration=3, warmup=1, repeats=1, payload=[64],
                  transports=["read-ring", "tcp"], completion=False),
    "standard": dict(duration=10, warmup=3, repeats=3, payload=list(grid.PAYLOADS),
                     transports=["send-recv", "read-ring", "credit-ring", "tcp"], completion=True),
}
PROFILES["full"] = PROFILES["standard"]


def positive(value, name, minimum=1):
    if not re.fullmatch(r"[0-9]+", str(value)) or int(value) < minimum:
        raise ValueError(f"{name} must be an integer >= {minimum}")
    return int(value)


def boolean(value, name):
    if str(value).lower() not in ("true", "false"):
        raise ValueError(f"{name} must be true or false")
    return str(value).lower() == "true"


def options(args):
    overrides = {}
    for arg in args:
        key, sep, value = arg.partition("=")
        if not sep or not value or key in overrides:
            raise ValueError(f"expected a unique key=value, got {arg!r}")
        overrides[key] = value
    if "config" in overrides:
        try:
            import yaml
        except ImportError as exc:
            raise ValueError("YAML configuration requires PyYAML (python3-yaml)") from exc
        try:
            config = yaml.safe_load(Path(overrides.pop("config")).read_text())
        except yaml.YAMLError as exc:
            raise ValueError(f"invalid YAML: {exc}") from exc
        if not isinstance(config, dict):
            raise ValueError("config must be a YAML mapping")
        overrides = {**config, **overrides}
    return overrides


def settings(overrides):
    profile = overrides.get("profile", "standard")
    if not isinstance(profile, str) or profile not in PROFILES:
        raise ValueError(f"unknown profile {profile!r}")
    defaults = dict(profile=profile, scenarios=list(grid.SCENARIOS), adaptive=True, patience=2, gain_pct=3,
                    reboot="never", settle=0, min_available_mb=256, ring_queue_depth=0,
                    **PROFILES[profile])
    axes = ("threads", "connections", "in_flight", "payload")
    unknown = overrides.keys() - defaults.keys() - set(axes) - {"ring_max_msg", "api_versions"}
    if unknown:
        raise ValueError(f"unknown options: {unknown}")
    cfg = {**defaults, **overrides}
    choices = {"scenarios": grid.SCENARIOS, "transports": PROFILES["standard"]["transports"],
               "api_versions": ("v1", "v3")}
    for key in (*choices, *axes):
        if key not in cfg:
            continue
        values = cfg[key] if isinstance(cfg[key], list) else str(cfg[key]).split(",")
        if key in axes:
            cfg[key] = sorted({positive(v, key) for v in values})
        else:
            if not all(v in choices[key] for v in values):
                raise ValueError(f"invalid {key}: {values}")
            cfg[key] = list(dict.fromkeys(values))
        if not cfg[key]:
            raise ValueError(f"empty {key}")
    for key in ("duration", "repeats", "ring_max_msg", "warmup", "settle", "patience", "gain_pct",
                "min_available_mb", "ring_queue_depth"):
        if key in cfg:
            minimum = 1 if key in ("duration", "repeats", "ring_max_msg", "patience") else 0
            cfg[key] = positive(cfg[key], key, minimum)
    for key in ("completion", "adaptive"):
        cfg[key] = boolean(cfg[key], key)
    if "api_versions" in cfg:
        if "completion" in overrides and cfg["completion"]:
            raise ValueError("API sweeps use FD-driven streams; set completion=false")
        cfg["completion"] = False
        if len(cfg["api_versions"]) > 1:
            if "adaptive" in overrides and cfg["adaptive"]:
                raise ValueError("paired API sweeps require adaptive=false for matched loads")
            cfg["adaptive"] = False
        if "v3" in cfg["api_versions"] and "credit-ring" in cfg["transports"] and cfg["ring_queue_depth"] > 7:
            raise ValueError("v3 credit-ring supports ring_queue_depth <= 7")
    if cfg["reboot"] not in ("never", "sweep", "each"):
        raise ValueError("reboot must be never, sweep or each")
    return cfg


def discover(inventory):
    with tempfile.TemporaryDirectory() as tmp:
        play = ROOT / "tests/e2e/playbooks/bench_facts.yml"
        subprocess.run(["ansible-playbook", "-i", inventory, str(play),
                        "-e", json.dumps({"bench_facts_dir": tmp})], check=True)
        return {host: json.loads((Path(tmp) / f"{host}.json").read_text())
                for host in ("vm1", "vm2")}


def depths(cfg, scenario, payload):
    if scenario == "http1":
        return [1]
    if "in_flight" in cfg:
        return cfg["in_flight"]
    if cfg["profile"] == "smoke":
        return [1]
    large = payload >= grid.LARGE_PAYLOAD
    if cfg["profile"] == "full":
        if scenario == "echo":
            return [1, 4, 8, 16] if large else [1, 4, 16, 64, 256, 512]
        return [1, 2, 4] if large else [1, 4, 8, 16, 32, 64]
    return [1, 4] if large else [1, 4, 16, 64]


def connections(cfg, scenario, threads):
    if "connections" in cfg:
        return cfg["connections"]
    if cfg["profile"] == "smoke":
        return [1]
    multiples = [1, 2, 4]
    if cfg["profile"] == "full":
        multiples.append(8)
    if scenario == "http1":
        multiples.extend([8, 16] if cfg["profile"] == "standard" else [16, 32, 64])
    return sorted({1, max(1, threads // 2), *(threads * m for m in multiples)})


def plan(cfg, hosts):
    logical = min(h["vcpus"] for h in hosts.values())
    physical = min(h["cores"] for h in hosts.values())
    for scenario in cfg["scenarios"]:
        for payload in cfg["payload"]:
            for path in grid.paths_for(scenario):
                if path.transport not in cfg["transports"]:
                    continue
                pinned = path.mode.endswith(("-busy", "-park"))
                study = cfg["completion"] and scenario != "grpc" and payload == 64
                if pinned and not study:
                    continue
                workers = [physical if pinned else logical]
                if study and "read-ring" in cfg["transports"] and path.transport == "tcp" and physical != logical:
                    workers.append(physical)
                for threads in cfg.get("threads", workers):
                    if pinned and threads > logical:
                        raise ValueError(f"{path.mode}: cannot pin {threads} threads to {logical} CPUs")
                    for depth in depths(cfg, scenario, payload):
                        for count in connections(cfg, scenario, threads):
                            point = dict(mode=path.mode, transport=path.transport, payload=payload,
                                         threads=threads, connections=count, in_flight=depth,
                                         duration=cfg["duration"], warmup=cfg["warmup"])
                            if path.transport in grid.RING_TRANSPORTS:
                                size = payload + (1024 if scenario in grid.FRAMED_SCENARIOS else 0)
                                size = cfg.get("ring_max_msg", max(1500, size))
                                if size > 16384 or (scenario == "echo" and size < payload):
                                    raise ValueError(f"unsafe ring size {size} for {scenario} payload {payload}")
                                point.update(ring_max_msg=size, ring_queue_depth=cfg["ring_queue_depth"])
                            if "api_versions" not in cfg or path.transport == "tcp":
                                yield point
                                continue
                            if scenario == "echo":
                                point["mode"] = "stream-echo"
                            if path.transport == "credit-ring" and "v3" in cfg["api_versions"]:
                                point["ring_queue_depth"] = cfg["ring_queue_depth"] or 7
                            for version in cfg["api_versions"]:
                                yield dict(point, api_version=version)


def launch(launcher, point, directory):
    variables = {f"bench_{k}": v for k, v in point.items()}
    if directory is not None:
        variables["bench_out_dir"] = str(directory)
    return launcher([json.dumps(variables)])


def legacy_points(kind, args):
    """Keep positional recipes and the shell matrix independent of host sizing."""
    if kind == "shell":
        modes, transports, counts, workers, duration, payload = args
        for mode, transport, count, threads in itertools.product(
                modes.split(), transports.split(), counts.split(), workers.split()):
            yield dict(mode=mode, transport=transport, connections=count, threads=threads,
                       duration=duration, payload=payload)
        return
    first, second, cpus, duration, payload, mw, _, _, depth = args
    shared = dict(connections=cpus, threads=cpus, duration=duration, payload=payload)
    if kind == "echo":
        for transport, value in itertools.product(first.split(), second.split()):
            yield dict(shared, mode="echo", transport=transport, in_flight=value,
                       mw_fallback=mw, ring_queue_depth=depth)
    else:
        for mode in first.split():
            for transport in (["tcp"] if mode == "tcp" else second.split()):
                yield dict(shared, mode=mode, transport=transport, in_flight=depth, require_mw=mw)


def legacy(args):
    shell = args.legacy == "shell"
    output = None if shell else Path(args.output).resolve()
    points = list(legacy_points(args.legacy, args.options))
    if not points:
        raise ValueError("empty matrix")
    if output:
        output.mkdir(parents=True, exist_ok=True)
    settle = 0 if shell else positive(args.options[6], "settle", 0)
    reboot = not shell and args.options[7] == "true"
    launcher = run_matrix.ansible_launcher(args.inventory, run_matrix.DEFAULT_PLAYBOOK)
    failures = []
    for i, point in enumerate(points):
        if i and reboot:
            subprocess.run(["ansible", "vms", "-i", args.inventory, "-b", "-m", "reboot"], check=True)
            time.sleep(5)
        elif i and settle:
            time.sleep(settle)
        print("=== " + " ".join(f"{k}={v}" for k, v in point.items()), flush=True)
        if launch(launcher, point, output):
            failures.append(point)
            if shell:
                break
    if failures:
        raise RuntimeError(f"{len(failures)} failed matrix cases: {failures}")
    print(f"Matrix complete: {len(points)} configurations; results in {output or '/tmp'}/bench-*.json")


def run(points, cfg, directory, launcher, reboot):
    previous = None
    series = None
    skipped = []
    for index, point in enumerate(points):
        group = (point["mode"], point["transport"], point["payload"])
        if series != (group, point["threads"], point["in_flight"]):
            series = (group, point["threads"], point["in_flight"])
            best, stale = 0, 0
        if cfg["adaptive"] and stale >= cfg["patience"]:
            skipped.append(index)
            continue
        rates = []
        for repeat in range(cfg["repeats"]):
            name = f"{index:05d}-{repeat + 1}"
            dest = directory / "results" / f"{name}.json"
            if not dest.exists():
                print(f"{name} / {len(points)} points: {point}", flush=True)
                if previous is not None:
                    boundary = previous != group and point["transport"] != "tcp"
                    if cfg["reboot"] == "each" or (cfg["reboot"] == "sweep" and boundary):
                        if reboot():
                            raise RuntimeError(f"reboot failed before {name}")
                    elif cfg["settle"]:
                        time.sleep(cfg["settle"])
                previous = group
                with tempfile.TemporaryDirectory(dir=directory) as tmp:
                    params = dict(point, min_available_mb=cfg["min_available_mb"])
                    rc = launch(launcher, params, tmp)
                    files = list(Path(tmp).glob("bench-*.json"))
                    if rc or len(files) != 1:
                        raise RuntimeError(f"{name}: Ansible exit {rc}, got {len(files)} result files")
                    try:
                        sample = read_sample(files[0], point)
                    except ValueError as exc:
                        failed = directory / "failures"
                        failed.mkdir(exist_ok=True)
                        files[0].replace(failed / f"{name}-{time.time_ns()}.json")
                        raise ValueError(f"{name}: {exc}") from exc
                    files[0].replace(dest)
            else:
                sample = read_sample(dest, point)
            rates.append(sample["throughput_rps"])
        rate = statistics.median(rates)
        stale = stale + 1 if rate <= best * (1 + cfg["gain_pct"] / 100) else 0
        best = max(rate, best)
    return skipped


def save(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def collect(args):
    overrides = options(args.options)
    dry = boolean(overrides.pop("dry_run", False), "dry_run")
    preview = overrides.pop("vcpus", None)
    resume = overrides.pop("resume", False)
    resuming = str(resume).lower() != "false"
    commit = overrides.pop("commit", None) or subprocess.check_output(
        ["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip()
    if not resuming:
        cfg = settings(overrides)
    output = Path(args.output).resolve()
    if preview is not None:
        if not dry:
            raise ValueError("vcpus is only for offline dry runs")
        n = positive(preview, "vcpus")
        hosts = {name: dict(vcpus=n, cores=n, sku="preview") for name in ("vm1", "vm2")}
    else:
        hosts = discover(args.inventory)
    slug = "-".join(dict.fromkeys(f"{h['sku']}-{h['vcpus']}cpu" for h in hosts.values()))
    base = output / re.sub(r"[^a-zA-Z0-9_-]", "-", slug)
    now = datetime.now(timezone.utc)
    directory = base / now.strftime("%Y%m%dT%H%M%S.%fZ")
    if resuming:
        if str(resume).lower() == "true":
            candidates = sorted(base.glob("*/config.json"))
            if not candidates:
                raise ValueError(f"no collection to resume under {base}")
            directory = candidates[-1].parent
        else:
            directory = Path(resume).resolve()
        old = json.loads((directory / "config.json").read_text())
        original = json.loads((directory / "environment.json").read_text())
        for name, host in hosts.items():
            if any(host.get(k) != v for k, v in original[name].items() if k != "available_mb"):
                raise ValueError(f"{name} hardware changed; start a new collection")
        if old["settings"]["reboot"] != "never" and "reboot" not in overrides:
            raise ValueError("explicitly repeat the reboot policy to resume")
        cfg = settings({**old["settings"], **overrides})
    points = list(plan(cfg, hosts))
    if not points:
        raise ValueError("no matching workloads")
    if resuming and (old["commit"] != commit or settings(old["settings"]) != cfg or old["points"] != points):
        raise ValueError("commit or plan changed; start a new collection")
    if dry:
        for point in points:
            print(" ".join(f"{k}={v}" for k, v in point.items()))
        print(f"{slug}: up to {len(points) * cfg['repeats']} samples")
        return
    if not resuming:
        (directory / "results").mkdir(parents=True)
        save(directory / "environment.json", hosts)
        save(directory / "config.json", dict(settings=cfg, points=points, commit=commit,
             date=now.date().isoformat(), command=shlex.join(["just", "bench-collect", *args.options])))
    print(f"Collection: {directory}", flush=True)
    launcher = run_matrix.ansible_launcher(args.inventory, run_matrix.DEFAULT_PLAYBOOK)

    def reboot():
        return subprocess.run(["ansible-playbook", "-i", args.inventory,
                               run_matrix.DEFAULT_REBOOT_PLAYBOOK, "--limit", "vm1:vm2"]).returncode

    try:
        skipped = run(points, cfg, directory, launcher, reboot)
    except (RuntimeError, ValueError, OSError, KeyboardInterrupt) as exc:
        failure = {"date": datetime.now(timezone.utc).isoformat(), "error": str(exc) or "interrupted"}
        save(directory / "status.json", failure)
        with (directory / "failures.jsonl").open("a") as stream:
            stream.write(json.dumps(failure) + "\n")
        raise
    save(directory / "status.json", {"skipped": skipped})
    report(directory)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inventory", default=run_matrix.DEFAULT_INVENTORY)
    parser.add_argument("--output", default="build/bench")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--legacy", choices=("bench", "echo", "shell"), help=argparse.SUPPRESS)
    parser.add_argument("options", nargs="*", metavar="key=value")
    args = parser.parse_args()
    try:
        if args.report:
            report(args.report)
        elif args.legacy:
            legacy(args)
        else:
            collect(args)
    except (ValueError, RuntimeError, OSError, subprocess.CalledProcessError) as exc:
        sys.exit(f"error: {exc}")


if __name__ == "__main__":
    main()
