"""Plan and execute benchmark samples in a single resumable collection."""

import itertools
import json
import os
import re
import subprocess
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

import grid
import ssh_runner
from report import read_sample, report

ROOT = Path(__file__).resolve().parents[2]
E2E = ROOT / "tests/e2e"
LOCAL_INVENTORY = E2E / "inventory_local.py"
PLAYBOOKS = E2E / "playbooks"
PROFILES = {
    "smoke": dict(duration=3, warmup=1, repeats=1, payload=[64],
                  transports=["read-ring", "tcp"]),
    "standard": dict(duration=10, warmup=3, repeats=3, payload=list(grid.PAYLOADS),
                     transports=["send-recv", "read-ring", "credit-ring", "tcp"]),
}
PROFILES["full"] = PROFILES["standard"]
PROFILES["fixed"] = dict(PROFILES["standard"], repeats=1)


def positive(value, name, minimum=1):
    if not re.fullmatch(r"[0-9]+", str(value)) or int(value) < minimum:
        raise ValueError(f"{name} must be an integer >= {minimum}")
    return int(value)


def boolean(value, name):
    if str(value).lower() not in ("true", "false"):
        raise ValueError(f"{name} must be true or false")
    return str(value).lower() == "true"


def settings(overrides):
    profile = overrides.get("profile", "standard")
    if not isinstance(profile, str) or profile not in PROFILES:
        raise ValueError(f"unknown profile {profile!r}")
    kind = overrides.get("kind", "regular")
    if kind not in ("regular", "fd-compare"):
        raise ValueError("kind must be regular or fd-compare")
    paired = kind == "fd-compare"
    fixed = profile == "fixed"
    defaults = dict(profile=profile, kind=kind, scenarios=list(grid.SCENARIOS),
                    runner="ansible" if paired else "ssh",
                    per_load=paired, save_logs=False,
                    reboot="never", settle=0, min_available_mb=256, ring_queue_depth=0,
                    **PROFILES[profile])
    axes = ("threads", "connections", "in_flight", "payload", "rate", "connections_mult")
    unknown = overrides.keys() - defaults.keys() - set(axes) - {
        "ring_max_msg", "completion_mode", "sampling", "rust_log", "target_rps"}
    if unknown:
        raise ValueError(f"unknown options: {unknown}")
    cfg = {**defaults, **overrides}
    choices = {"scenarios": grid.SCENARIOS,
               "transports": [*PROFILES["standard"]["transports"], grid.RSOCKET.transport]}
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
    for key in ("duration", "repeats", "ring_max_msg", "warmup", "settle",
                "min_available_mb", "ring_queue_depth", "target_rps"):
        if key in cfg:
            minimum = 1 if key in ("duration", "repeats", "ring_max_msg", "target_rps") else 0
            cfg[key] = positive(cfg[key], key, minimum)
    cfg["save_logs"] = boolean(cfg["save_logs"], "save_logs")
    cfg["per_load"] = boolean(cfg["per_load"], "per_load")
    if cfg["runner"] not in ("ssh", "ansible"):
        raise ValueError("runner must be ssh or ansible")
    if "rust_log" in cfg and cfg["runner"] != "ansible":
        raise ValueError("rust_log requires the Ansible runner")
    staged = not fixed and not paired and cfg["repeats"] > 1 and not cfg["per_load"]
    cfg.setdefault("sampling", "two-stage" if staged and profile != "smoke" else "exhaustive")
    if cfg["sampling"] not in ("two-stage", "exhaustive"):
        raise ValueError("sampling must be two-stage or exhaustive")
    if cfg["sampling"] == "two-stage" and not staged:
        raise ValueError("two-stage requires regular peak collection and repeats >= 2")
    if "credit-ring" in cfg["transports"] and cfg["ring_queue_depth"] > 7:
        raise ValueError("v3 credit-ring supports ring_queue_depth <= 7")
    mode = cfg.get("completion_mode")
    if "completion_mode" in cfg and mode not in ("shared-fd", "fd", "blocking", "busy-poll"):
        raise ValueError("completion_mode must be shared-fd, fd, blocking or busy-poll")
    if mode in ("busy-poll", "blocking") and cfg["scenarios"] != ["echo"]:
        raise ValueError(f"{mode} requires scenarios=echo")
    if fixed:
        if paired or cfg["per_load"] or cfg["repeats"] != 1 or mode or "rsocket" in cfg["transports"]:
            raise ValueError("fixed uses one shared-fd or TCP sample per coordinate")
        if {"threads", "connections", "ring_max_msg", "target_rps"} & cfg.keys() or cfg["ring_queue_depth"]:
            raise ValueError("fixed determines threads and ring settings; use connections_mult and rate")
        if not set(cfg["payload"]) <= set(grid.PAYLOADS):
            raise ValueError("fixed payloads must be 64 or 8192")
        if not set(cfg.get("connections_mult", [])) <= set(grid.CONNECTION_MULTIPLES):
            raise ValueError("fixed connections_mult must be 1, 2 or 4")
        if "rate" in cfg:
            if len(cfg["scenarios"]) != 1 or cfg["scenarios"][0] not in grid.LOADED_LATENCY_SCENARIOS:
                raise ValueError("offered load requires exactly one scenario: echo or http1")
            if len(cfg.get("in_flight", [])) > 1 or len(cfg.get("connections_mult", [])) > 1:
                raise ValueError("offered load requires a single connection multiple and depth")
        elif not set(cfg.get("in_flight", [])) <= set(grid.IN_FLIGHTS_ECHO_GRPC):
            raise ValueError("fixed depths must be 1, 64 or 512")
    elif "rate" in cfg or "connections_mult" in cfg:
        raise ValueError("rate and connections_mult require the fixed profile")
    elif "transports" not in overrides:
        if paired:
            cfg["transports"].remove("tcp")
        elif mode == "blocking":
            cfg["transports"] = ["rsocket", "tcp"]
        elif "echo" in cfg["scenarios"] and mode not in ("fd", "shared-fd"):
            cfg["transports"].append("rsocket")
    if paired:
        if mode or {"tcp", "rsocket"}.intersection(cfg["transports"]):
            raise ValueError("fd-compare requires native transports and selects both FD modes")
        if not cfg["per_load"]:
            raise ValueError("fd-compare requires per_load=true for matched loads")
    if "rsocket" in cfg["transports"] and ("echo" not in cfg["scenarios"] or mode in ("fd", "shared-fd")):
        raise ValueError("rsocket requires echo and supports only blocking and busy-poll")
    if mode == "blocking" and set(cfg["transports"]) - {"rsocket", "tcp"}:
        raise ValueError("blocking requires rsocket")
    if cfg["reboot"] not in ("never", "sweep", "each"):
        raise ValueError("reboot must be never, sweep or each")
    return cfg


def playbook(inventory, name, *args):
    env = None
    if Path(inventory).resolve() == LOCAL_INVENTORY and "ANSIBLE_CONFIG" not in os.environ:
        env = dict(os.environ, ANSIBLE_CONFIG=str(E2E / "ansible.cfg"))
    return subprocess.run(["ansible-playbook", "-i", inventory, PLAYBOOKS / name, *args], env=env)


def discover(inventory):
    with tempfile.TemporaryDirectory() as tmp:
        playbook(inventory, "bench_facts.yml", "-e",
                 json.dumps({"bench_facts_dir": tmp})).check_returncode()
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


def workloads(cfg, hosts):
    logical = min(h["vcpus"] for h in hosts.values())
    for scenario, payload in itertools.product(cfg["scenarios"], cfg["payload"]):
        paths = grid.paths_for(scenario)
        if scenario == "echo" and "rsocket" in cfg["transports"]:
            paths.insert(-1, grid.RSOCKET)
        for path in paths:
            if path.transport not in cfg["transports"]:
                continue
            common = dict(mode=path.mode, transport=path.transport, payload=payload,
                          duration=cfg["duration"], warmup=cfg["warmup"])
            if "target_rps" in cfg:
                if scenario not in grid.LOADED_LATENCY_SCENARIOS:
                    raise ValueError("target_rps requires echo or HTTP/1.1")
                common["target_rps"] = cfg["target_rps"]
            if path.mode in grid.STREAM_MODES and path != grid.RSOCKET:
                common["api_version"] = "v3"
            if path.transport in grid.RING_TRANSPORTS:
                size = payload + (1024 if scenario in grid.FRAMED_SCENARIOS else 0)
                size = cfg.get("ring_max_msg", max(4096, size))
                if size > 16384:
                    raise ValueError(f"unsafe ring size {size} for {scenario} payload {payload}")
                depth = cfg["ring_queue_depth"] or (7 if path.transport == "credit-ring" else 0)
                common.update(ring_max_msg=size, ring_queue_depth=depth)
            for threads in cfg.get("threads", [logical]):
                for depth, count in itertools.product(depths(cfg, scenario, payload),
                                                      connections(cfg, scenario, threads)):
                    yield dict(common, threads=threads, connections=count, in_flight=depth)


def plan(cfg, hosts):
    if cfg["profile"] == "fixed":
        yield from grid.fixed_points(cfg, min(h["vcpus"] for h in hosts.values()))
        return
    requested = cfg.get("completion_mode")
    if cfg["kind"] == "fd-compare":
        requested = ("fd", "shared-fd")
    elif isinstance(requested, str):
        requested = (requested,)
    for point in workloads(cfg, hosts):
        transport = point["transport"]
        if transport == "tcp":
            yield point
            continue
        modes = requested or (("default", "busy-poll") if point["mode"] == "stream-echo" else ("default",))
        for mode in grid.completion_modes(transport, modes):
            yield dict(point, completion_mode=mode)


def ansible_measure(inventory):
    def measure(point, directory):
        variables = {f"bench_{k}": v for k, v in point.items() if k != "api_version"}
        variables["bench_out_dir"] = str(directory)
        return playbook(inventory, "bench_run.yml", "-e", json.dumps(variables)).returncode

    return measure


def candidate_groups(points):
    groups = {}
    for index, point in enumerate(points):
        key = (point["mode"], point["transport"], point.get("completion_mode"), point["payload"])
        groups.setdefault(key, []).append(index)
    return groups.values()


def load(point):
    return (grid.scenario_of(point["mode"], point["transport"]), point["payload"],
            point["threads"], point["connections"], point["in_flight"])


def shortlist(points, rates):
    selected = set()
    for indices in candidate_groups(points):
        selected.update(sorted(indices, key=rates.__getitem__, reverse=True)[:2])
    loads = {load(points[i]) for i in selected}
    selected.update(i for i, p in enumerate(points) if p["transport"] == "tcp" and load(p) in loads)
    return sorted(selected)


def run(points, cfg, directory, measure, reboot):
    previous = None

    def sample(index, repeat):
        nonlocal previous
        point = points[index]
        name = f"{index:05d}-{repeat}"
        dest = directory / "results" / f"{name}.json"
        if dest.exists():
            return read_sample(dest, point)
        print(f"{name} / {len(points)} points: {point}", flush=True)
        group = (point["mode"], point["transport"])
        # The fixed grid alternates payloads within each transport sweep.
        if cfg["profile"] != "fixed":
            group += (point["payload"],)
        if previous is not None:
            boundary = previous != group and point["transport"] != "tcp"
            if cfg["reboot"] == "each" or (cfg["reboot"] == "sweep" and boundary):
                if reboot():
                    raise RuntimeError(f"reboot failed before {name}")
            elif cfg["settle"]:
                time.sleep(cfg["settle"])
        previous = group
        with tempfile.TemporaryDirectory(dir=directory) as tmp:
            try:
                controls = {k: cfg[k] for k in ("min_available_mb", "save_logs", "rust_log") if k in cfg}
                rc = measure({**point, **controls}, Path(tmp))
                files = list(Path(tmp).glob("bench-*.json"))
                if rc or len(files) != 1:
                    raise RuntimeError(f"{cfg['runner']} exit {rc}, got {len(files)} result files")
                result = read_sample(files[0], point)
            except (RuntimeError, ValueError, OSError, subprocess.SubprocessError) as exc:
                failed = directory / "failures" / f"{name}-{time.time_ns()}"
                failed.mkdir(parents=True)
                for artifact in Path(tmp).iterdir():
                    artifact.replace(failed / artifact.name)
                error = ValueError if isinstance(exc, ValueError) else RuntimeError
                raise error(f"{name}: {exc}; see {failed}") from exc
            files[0].replace(dest)
            if cfg["save_logs"]:
                logs = directory / "logs" / name
                logs.mkdir(parents=True, exist_ok=True)
                for log in Path(tmp).glob("*.log"):
                    log.replace(logs / log.name)
            return result

    if cfg["sampling"] == "two-stage":
        rates = [sample(i, 1)["throughput_rps"] for i in range(len(points))]
        confirmed = shortlist(points, rates)
        print(f"Confirming {len(confirmed)} points, including matched TCP controls", flush=True)
        for repeat in range(2, cfg["repeats"] + 1):
            for index in confirmed:
                sample(index, repeat)
        return {"skipped": [], "confirmed": confirmed}

    for index in range(len(points)):
        for repeat in range(1, cfg["repeats"] + 1):
            sample(index, repeat)
    return {"skipped": []}


def save(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def preview(cfg, points):
    for point in points:
        print(" ".join(f"{k}={v}" for k, v in point.items()))
    limit = len(points) * cfg["repeats"]
    if cfg["sampling"] == "two-stage":
        groups = candidate_groups(points)
        top = sum(min(2, len(indices)) for indices in groups)
        tcp = sum(p["transport"] == "tcp" for p in points)
        controls = min(tcp, sum(min(2, len(g)) for g in groups if points[g[0]]["transport"] != "tcp"))
        limit = len(points) + min(len(points), top + controls) * (cfg["repeats"] - 1)
        print(f"Discovery: {len(points)}; confirm top two per path plus matching TCP controls")
    print(f"{cfg['runner']}: up to {limit} samples")


def execute(directory, config, hosts, start_runner, reboot=None, *, resume=False):
    if not resume:
        (directory / "results").mkdir(parents=True)
        save(directory / "environment.json", hosts)
        save(directory / "plan.json", config)
    print(f"Collection: {directory}", flush=True)
    try:
        status = run(config["points"], config["settings"], directory, start_runner(), reboot)
    except (RuntimeError, ValueError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as exc:
        failure = {"date": datetime.now(timezone.utc).isoformat(), "error": str(exc) or "interrupted"}
        save(directory / "status.json", failure)
        with (directory / "failures.jsonl").open("a") as stream:
            stream.write(json.dumps(failure) + "\n")
        raise
    save(directory / "status.json", status)
    report(directory)


def collect(args):
    overrides = args.options
    if not args.resume:
        if Path(args.inventory).resolve() == LOCAL_INVENTORY:
            overrides.setdefault("runner", "ansible")
        cfg = settings(overrides)
    if args.vcpu is not None:
        if not args.dry_run:
            raise ValueError("--vcpu is only for offline dry runs")
        n = positive(args.vcpu, "vcpu")
        hosts = {name: dict(vcpus=n, cores=n, sku="preview") for name in ("vm1", "vm2")}
    else:
        hosts = discover(args.inventory)
    slug = "-".join(dict.fromkeys(f"{h['sku']}-{h['vcpus']}cpu" for h in hosts.values()))
    base = args.output.resolve() / re.sub(r"[^a-zA-Z0-9_-]", "-", slug)
    now = datetime.now(timezone.utc)
    directory = base / now.strftime("%Y%m%dT%H%M%S.%fZ")
    if args.resume:
        if args.resume == "latest":
            candidates = sorted(base.glob("*/plan.json"))
            if not candidates:
                raise ValueError(f"no collection to resume under {base}")
            directory = candidates[-1].parent
        else:
            directory = Path(args.resume).resolve()
        old = json.loads((directory / "plan.json").read_text())
        original = json.loads((directory / "environment.json").read_text())
        for name, host in hosts.items():
            if name not in original or any(host.get(k) != v for k, v in original[name].items()
                                           if k != "available_mb"):
                raise ValueError(f"{name} hardware changed; start a new collection")
        if old["settings"]["reboot"] != "never" and "reboot" not in overrides:
            raise ValueError("explicitly repeat the reboot policy to resume")
        cfg = settings({**old["settings"], **overrides})
    points = list(plan(cfg, hosts))
    if not points:
        raise ValueError("no matching workloads")
    commit = args.commit or subprocess.check_output(
        ["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip()
    if args.resume and (old["commit"] != commit or old["settings"] != cfg or old["points"] != points):
        raise ValueError("commit or plan changed; start a new collection")
    if args.dry_run:
        return preview(cfg, points)

    def reboot():
        return playbook(args.inventory, "reboot_vms.yml", "--limit", "vm1:vm2").returncode

    config = dict(settings=cfg, points=points, commit=commit, date=now.date().isoformat(),
                  command=args.command)
    runner = ssh_runner.launcher if cfg["runner"] == "ssh" else ansible_measure
    execute(directory, config, hosts, lambda: runner(args.inventory), reboot, resume=bool(args.resume))
