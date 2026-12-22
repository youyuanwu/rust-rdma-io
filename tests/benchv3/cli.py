"""One CLI for individual benchmarks, sweeps and archived reports."""

import argparse
import os
from pathlib import Path
import shlex
import subprocess
import sys

import collect
import grid
import local
from report import report


def parser():
    root = argparse.ArgumentParser(prog="just bench", description=__doc__)
    commands = root.add_subparsers(dest="action", required=True)
    run = commands.add_parser("run", help="Debug one load with Ansible, SSH or local RXE")
    sweep = commands.add_parser("collect", help="Run a hardware-sized or fixed sweep")
    render = commands.add_parser("report", help="Rebuild CSV and Markdown from an archive")
    render.add_argument("directory", type=Path)
    for p in (run, sweep):
        p.add_argument("--inventory", default=os.getenv("ANSIBLE_INVENTORY", str(collect.LOCAL_INVENTORY)))
        p.add_argument("--output", default=os.getenv("BENCH_OUT", "build/bench"), type=Path)
        p.add_argument("--commit", help="Revision of the deployed binaries")
        p.add_argument("--dry-run", action="store_true", help="Plan only; use --vcpu to skip host discovery")
        p.add_argument("--vcpu", type=int, help="Offline preview CPU count")
        p.add_argument("--runner", choices=("ansible", "ssh"), default=argparse.SUPPRESS)
        p.add_argument("--save-logs", action="store_true", default=argparse.SUPPRESS)
        p.add_argument("--repeats", type=int, default=argparse.SUPPRESS)
        p.add_argument("--rust-log", default=argparse.SUPPRESS, help="Ansible RUST_LOG filter")
        p.add_argument("--transport", dest="transports", default=argparse.SUPPRESS,
                       help="send-recv, read-ring, credit-ring, rsocket or tcp")
        p.add_argument("--completion-mode", default=argparse.SUPPRESS,
                       help="shared-fd, fd, busy-poll or blocking")
        for flag in ("threads", "connections", "in-flight", "payload", "duration", "warmup",
                     "ring-max-msg", "ring-queue-depth", "min-available-mb"):
            p.add_argument("--" + flag, default=argparse.SUPPRESS)
    run.add_argument("--mode", choices=(*grid.STREAM_MODES, "echo", "tcp", "tcp1"))
    run.add_argument("--target-rps", type=int, default=argparse.SUPPRESS)
    run.add_argument("--local", action="store_true", help="Run pinned stream echo on local RXE")
    run.add_argument("--device", help="Local RXE device")
    run.add_argument("--baseline", type=Path, help="Previous local RXE collection")
    sweep.add_argument("--profile", choices=collect.PROFILES, default=argparse.SUPPRESS)
    sweep.add_argument("--scenario", dest="scenarios", default=argparse.SUPPRESS,
                       help="Comma-separated: echo,grpc,http1")
    sweep.add_argument("--comparison", dest="kind", choices=("regular", "fd-compare"), default=argparse.SUPPRESS)
    sweep.add_argument("--sampling", choices=("two-stage", "exhaustive"), default=argparse.SUPPRESS)
    sweep.add_argument("--per-load", action="store_true", default=argparse.SUPPRESS)
    sweep.add_argument("--settle", type=int, default=argparse.SUPPRESS)
    sweep.add_argument("--reboot", choices=("never", "sweep", "each"), default=argparse.SUPPRESS,
                       help="Reboot both hosts between sweeps or samples (default: never; CLI opt-in only)")
    sweep.add_argument("--connections-mult", default=argparse.SUPPRESS, help="Fixed grid: 1,2,4")
    sweep.add_argument("--rate", default=argparse.SUPPRESS, help="Fixed echo/http1: one or more comma-separated target rates")
    sweep.add_argument("--resume", metavar="DIR|latest")
    sweep.add_argument("--config", type=Path, help="YAML sweep settings; flags take precedence")
    return root


def single(mode, options):
    mode = mode or "rh2"
    transport = options.get("transports", "tcp" if mode in ("echo", "tcp", "tcp1") else "send-recv")
    path = grid.lookup_path(mode, transport)
    if not path or (mode == "echo" and transport != "tcp"):
        raise ValueError(f"invalid mode/transport: {mode}/{transport}")
    if transport == "tcp" and "completion_mode" in options:
        raise ValueError("TCP has no RDMA completion mode")
    if path.scenario == "http1" and int(options.get("in_flight", 1)) != 1:
        raise ValueError("HTTP/1.1 requires --in-flight 1")
    for key in ("threads", "connections", "in_flight", "payload"):
        if key in options:
            collect.positive(options[key], key)
    cfg = dict(profile="smoke", runner="ansible", scenarios=path.scenario, transports=transport,
               duration=10, warmup=5, threads=1, per_load=True)
    if transport != "tcp":
        cfg["completion_mode"] = grid.completion_modes(transport, ["default"])[0]
    return {**cfg, **options}


def read_config(path):
    try:
        import yaml
    except ImportError as exc:
        raise ValueError("YAML configuration requires PyYAML") from exc
    try:
        cfg = yaml.safe_load(path.read_text())
    except yaml.YAMLError as exc:
        raise ValueError(f"invalid YAML: {exc}") from exc
    if not isinstance(cfg, dict):
        raise ValueError("config must be a YAML mapping")
    return cfg


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    args = parser().parse_args(argv)
    if args.action == "report":
        return report(args.directory)
    control = {"action", "inventory", "output", "dry_run", "vcpu", "commit", "resume", "config",
               "local", "mode", "device", "baseline"}
    options = {k: v for k, v in vars(args).items() if k not in control}
    args.command = shlex.join(["just", "bench", *argv])
    if args.action == "run":
        if args.local:
            if args.mode not in (None, "stream-echo") or args.vcpu is not None or args.commit:
                raise ValueError("--local runs stream-echo on the current build")
            options.pop("save_logs", None)  # Local runs always retain endpoint logs.
            options["transport"] = options.pop("transports", "read-ring")
            return local.run(args, options)
        if args.device or args.baseline:
            raise ValueError("--device and --baseline require --local")
        args.resume = None
        args.options = single(args.mode, options)
    else:
        args.options = {**(read_config(args.config) if args.config else {}), **options}
        if "reboot" not in options and args.options.get("reboot", "never") != "never":
            raise ValueError("YAML cannot enable reboots; pass --reboot sweep or --reboot each explicitly")
    return collect.collect(args)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(f"error: {exc}")
