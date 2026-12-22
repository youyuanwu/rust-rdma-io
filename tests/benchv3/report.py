"""Validate samples and generate one CSV and Markdown report per collection."""

import csv
import json
import math
import statistics
from collections import defaultdict
from pathlib import Path

import grid
import fixed_tables as tables


def read_plan(directory):
    path = directory / "plan.json"
    if not path.exists():  # Earlier hardware-sized collections.
        path = directory / "config.json"
    return json.loads(path.read_text())


def read_sample(path, point):
    data = json.loads(path.read_text())
    expected = {k: point[k] for k in ("mode", "transport", "connections", "threads", "in_flight")}
    expected.update(payload_bytes=point["payload"], duration_secs=point["duration"], errors=0)
    if "completion_mode" in point:
        expected["completion_mode"] = point["completion_mode"]
    if "api_version" in point:
        expected["api_version"] = point["api_version"]
    elif isinstance(data, dict) and data.get("api_version") == "v3":
        raise ValueError(f"{path}: unexpected v3 result in a legacy sweep")
    if not isinstance(data, dict):
        raise ValueError(f"{path}: expected a benchmark result")
    if data.get("target_rps") != point.get("target_rps"):
        raise ValueError(f"{path}: target_rps does not match the plan")
    if point["transport"] == "rsocket" and "api_version" in data:
        raise ValueError(f"{path}: rsocket is not a versioned native API")
    if point["transport"] == "tcp" and "completion_mode" in data:
        raise ValueError(f"{path}: TCP has no RDMA completion mode")
    for key, value in expected.items():
        if data.get(key) != value:
            raise ValueError(f"{path}: expected {key}={value}, got {data.get(key)}")
    latency = data.get("latency_us")
    if not isinstance(latency, dict):
        raise ValueError(f"{path}: missing latency_us")
    for key in ("throughput_rps", "total_requests", "p50", "p99",
                "cpu_seconds", "cpu_us_per_op", "peak_rss_kb"):
        if key in ("cpu_seconds", "cpu_us_per_op", "peak_rss_kb") and key not in data:
            continue
        value = latency.get(key) if key in ("p50", "p99") else data.get(key)
        if (not isinstance(value, (float, int)) or not math.isfinite(value) or value < 0
                or (key in ("throughput_rps", "total_requests") and value == 0)):
            raise ValueError(f"{path}: invalid {key}={value}")
    return data


def metric(value, decimals=1):
    return "n/r" if value is None else f"{value:.{decimals}f}"


def ratios(row, baseline, peak):
    def ratio(a, b, percent=False):
        if a is None or not b:
            return "n/r"
        r = a / b
        if percent:
            return metric(r * 100, 1 if r < 0.1 else 0) + "%"
        return metric(r, 2 if r < 0.1 else 1) + "x"

    if row["transport"] == "tcp":
        return ["-", "-", "baseline"]
    return [ratio(baseline.get("cpu_us_per_op"), row["cpu_us_per_op"]),
            ratio(row["p99_us"], baseline.get("p99_us")),
            ratio(row["throughput_rps"], peak.get("throughput_rps"), True)]


def median_row(samples):
    row = samples[0].copy()
    row["sample"] = f"{row['sample']}..{len(samples)}"
    for key in ("throughput_rps", "cpu_us_per_op", "cores", "p50_us", "p99_us", "peak_rss_kb", "gbps"):
        values = [s[key] for s in samples]
        row[key] = statistics.median(values) if None not in values else None
    return row


def board(title, rows, characterization=False):
    def config(r):
        return (r["threads"], r["connections"], r["in_flight"])

    def path(r):
        return (r["transport"], r["completion_mode"])

    if characterization:
        fixed = min(map(config, rows))
        rows = [r for r in rows if config(r) == fixed]
    baseline = {}
    peaks = {}
    for row in sorted(rows, key=lambda r: r["throughput_rps"]):
        peaks[path(row)] = row
        if row["transport"] == "tcp":
            baseline[config(row)] = row
    lines = [f"## {title}", "",
             "| transport | completion | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    configs = []
    for transport, mode in dict.fromkeys(map(path, rows)):
        r = peaks[transport, mode]
        comparison = ratios(r, baseline.get(config(r), {}), peaks.get(("tcp", "-"), {}))
        lines.append(f"| {transport} | {mode} | {r['throughput_rps']:.1f} | {metric(r['cpu_us_per_op'], 3)} "
                     f"| {metric(r['cores'], 3)} | {r['p99_us']} | {' | '.join(comparison)} |")
        configs.append(f"{transport} {mode}: {r['mode']} {config(r)} [{r['sample']}]")
    lines += ["", "Configs (threads, connections, in-flight): " + "; ".join(configs), "",
              "| transport | mode | completion | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |",
              "|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|"]
    for r in rows:
        matched = baseline.get(config(r), {})
        comparison = " / ".join(ratios(r, matched, matched))
        rss = r["peak_rss_kb"]
        rate = f"{r['throughput_rps']:.1f}"
        if r is peaks[path(r)]:
            rate = f"**{rate}**"
        lines.append(f"| {r['transport']} | {r['mode']} | {r['completion_mode']} | {config(r)} | {rate} "
                     f"| {metric(r['cpu_us_per_op'], 3)} | {metric(r['cores'], 3)} "
                     f"| {r['p50_us']} | {r['p99_us']} | {metric(rss / 1024 if rss is not None else None)} "
                     f"| {r['gbps']:.3f} | {comparison} | {r['sample']} |")
    return lines + [""]


def api_comparison(rows, *, fd_compare=False):
    """Only compare repeats at the same workload and queue settings."""
    matched = defaultdict(lambda: defaultdict(list))
    completion = any(r["completion_mode"] != "-" for r in rows)
    for r in rows:
        key = (r["scenario"], r["payload_bytes"], r["threads"], r["connections"],
               r["in_flight"], r["transport"])
        if completion:
            key += (r["completion_mode"],)
        matched[key][r["api_version"]].append(r)
    paired = any("v1" in versions and "v3" in versions for versions in matched.values())
    comparison = "Change = v3 vs v1 throughput at the same load. " if paired else ""
    reference = "TCP is a single unversioned reference. " if any(r["transport"] == "tcp" for r in rows) else ""
    lines = ["## Matched stream results", "",
             f"Median of each metric across clean repeats. {comparison}"
             f"{reference}CPU and RSS are client-side.", "",
             "| scenario | bytes | threads | conns | depth | transport |"
             + (" completion |" if completion else "") + " API | runs | req/s |"
             + (" change |" if paired else "") + " CPU/op us | p50 us | p99 us | RSS MiB |",
             "|---|---:|---:|---:|---:|---|---|" + ("---|" if completion else "")
             + "---:|" * (7 if paired else 6)]
    local = "rcvd_rnr_err" in rows[0]
    if local:
        lines[-2] += " worst us | RNR | retries | out of seq |"
        lines[-1] += "---:|---:|---:|---:|"
    compare = "previous_throughput_rps" in rows[0]
    if compare or fd_compare:
        label = "fd" if fd_compare else "previous"
        lines[-2] += f" req/s vs {label} | CPU/op vs {label} |"
        lines[-1] += "---:|---:|"
    for key, versions in matched.items():
        baseline = None
        for version in ("v1", "v3", "-"):
            if version not in versions:
                continue
            samples = versions[version]

            row = median_row(samples)
            rate = row["throughput_rps"]
            if version == "v1":
                baseline = rate
            change = f"{rate / baseline - 1:+.1%}" if version == "v3" and baseline else "-"
            rss = row["peak_rss_kb"]
            delta = f" {change} |" if paired else ""
            lines.append(f"| {' | '.join(map(str, key))} | {version} | {len(samples)} | {rate:,.1f} |{delta} "
                         f"{metric(row['cpu_us_per_op'], 3)} | {metric(row['p50_us'])} "
                         f"| {metric(row['p99_us'])} | {metric(rss / 1024 if rss is not None else None)} |")
            if local:
                lines[-1] += f" {max(r['max_us'] for r in samples)} |"
                for field in ("rcvd_rnr_err", "completer_retry_err", "out_of_seq_request"):
                    lines[-1] += f" {sum(r[field] for r in samples)} |"
            if fd_compare and key[-1] == "fd":
                lines[-1] += " - | - |"
            elif compare or fd_compare:
                if fd_compare:
                    dedicated = matched.get((*key[:-1], "fd"), {}).get(version)
                    if not dedicated or len(dedicated) != len(samples):
                        raise ValueError(f"missing matching fd samples for {key}")
                    fd_row = median_row(dedicated)
                for field in ("throughput_rps", "cpu_us_per_op"):
                    previous = fd_row[field] if fd_compare else row["previous_" + field]
                    current = row[field]
                    lines[-1] += f" {current / previous - 1:+.1%} |" if previous and current else " n/r |"
    if local:
        lines += ["", "Worst latency is the maximum across runs. RXE counters are link-wide totals "
                  "across attempts, including setup, warmup and shutdown."]
    return lines


def report(directory: Path):
    config = read_plan(directory)
    status = json.loads((directory / "status.json").read_text())
    if "error" in status:
        raise ValueError(f"incomplete collection: {status['error']}")
    skipped = set(status["skipped"])
    versioned = any("api_version" in p for p in config["points"])
    archived_versions = config["settings"].get("api_versions", [])
    fd_compare = config["settings"].get("kind") == "fd-compare"
    per_load = config["settings"].get("per_load", False) or bool(archived_versions)
    fixed = config["settings"].get("profile") == "fixed"
    staged = config["settings"].get("sampling") == "two-stage" or config["settings"].get("two_stage", False)
    confirmed = set(status.get("confirmed", []))
    if staged and (not confirmed or skipped or not confirmed.issubset(range(len(config["points"])))):
        raise ValueError("incomplete two-stage selection")
    groups = defaultdict(list)
    records = defaultdict(list)
    rows = []
    first_grpc = []
    for index, point in enumerate(config["points"]):
        if index in skipped:
            continue
        count = config["settings"]["repeats"] if not staged or index in confirmed else 1
        samples = []
        for repeat in range(1, count + 1):
            sample = f"{index:05d}-{repeat}"
            r = read_sample(directory / "results" / f"{sample}.json", point)
            scenario = grid.scenario_of(r["mode"], r["transport"])
            if fixed:
                meta = dict(vcpu=r["threads"], warmup=point["warmup"], commit=config["commit"], utc=config["date"])
                records[scenario, r["payload_bytes"]].append(tables.Record(r, meta))
            cpu = r.get("cpu_seconds")
            row = dict(sample=sample, scenario=scenario, mode=r["mode"], transport=r["transport"],
                       connections=r["connections"], threads=r["threads"], in_flight=r["in_flight"],
                       payload_bytes=r["payload_bytes"], total_requests=r["total_requests"], errors=r["errors"],
                       throughput_rps=r["throughput_rps"], cpu_us_per_op=r.get("cpu_us_per_op"),
                       cores=cpu / r["duration_secs"] if cpu is not None else None,
                       p50_us=r["latency_us"]["p50"], p99_us=r["latency_us"]["p99"],
                       peak_rss_kb=r.get("peak_rss_kb"), gbps=r["throughput_rps"] * r["payload_bytes"] * 8e-9)
            if versioned or per_load:
                row["api_version"] = r.get("api_version", "-")
            row["completion_mode"] = r.get("completion_mode", "-")
            if fixed or "target_rps" in point:
                row.update(target_rps=r.get("target_rps"), p95_us=r["latency_us"].get("p95"),
                           p999_us=r["latency_us"].get("p999"))
            if staged:
                row["stage"] = "discovery" if repeat == 1 else "confirmation"
                row["shortlisted"] = index in confirmed
                if repeat == 1 and scenario == "grpc" and r["payload_bytes"] == 64:
                    first_grpc.append(row)
            if "rxe" in r:
                row.update(max_us=r["latency_us"]["max"], **r["rxe"])
                if not cpu:
                    row["cpu_us_per_op"] = None
                if "baseline" in config:
                    for field, value in config["baseline"][index].items():
                        row["previous_" + field] = value
            samples.append(row)
            rows.append(row)
        if not staged:
            groups[scenario, r["payload_bytes"]].extend(samples)
        elif index in confirmed:
            groups[scenario, r["payload_bytes"]].append(median_row(samples))
    if not rows:
        raise ValueError("no completed samples")
    modes = {r["completion_mode"] for r in rows if r["transport"] != "tcp"}
    with (directory / "summary.csv").open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    title = "Fixed workloads" if fixed else "RDMA vs TCP"
    if per_load:
        title = "RDMA stream API comparison" if "v1" in archived_versions else "Stream measurements"
        if fd_compare:
            title = "Dedicated FD vs SharedFd"
        elif any(r["transport"] == "rsocket" for r in rows):
            title = "RDMA stream comparison"
    filename = "plan.json" if (directory / "plan.json").exists() else "config.json"
    lines = [f"# {title}", "", f"- **Date:** {config['date']}",
             f"- **Environment:** [{directory.parent.name}](environment.json)",
             f"- **Commit:** `{config['commit']}`", f"- **Command:** `{config['command']}`",
             f"- Samples: {len(rows)}; skipped points: {len(skipped)}. [Plan]({filename})", ""]
    if "target_rps" in config["settings"]:
        lines += [f"Offered load: {config['settings']['target_rps']:,} req/s. Rates below are achieved.", ""]
    if fixed:
        rates = config["settings"].get("rate", [])
        for (scenario, payload), results in records.items():
            if rates:
                mult = results[0].connection_mult
                lines += [f"## {scenario} {payload} B", ""]
                if len(rates) == 1:
                    lines.append(tables.render_matched_throughput(results, scenario, payload, mult, rates[0]))
                else:
                    lines.append(tables.render_loaded_latency(results, scenario, payload, mult, rates))
            else:
                lines.append(tables.render_all(results, scenario, payload))
            lines.append("")
        (directory / "report.md").write_text("\n".join(lines))
        print(f"Report: {directory / 'report.md'}")
        return
    if per_load:
        (directory / "report.md").write_text("\n".join(lines + api_comparison(rows, fd_compare=fd_compare)) + "\n")
        print(f"Report: {directory / 'report.md'}")
        return
    if len(modes) == 1 and modes != {"-"}:
        lines += [f"RDMA completion mode: `{next(iter(modes))}`", ""]
    if staged:
        lines += [f"Two-stage: {len(config['points'])} discovery points; {len(confirmed)} confirmed "
                  f"with {config['settings']['repeats']} samples each including discovery. "
                  "Tables use per-metric medians for the top two loads per path plus matched TCP controls. "
                  "The fixed CPU board uses the first pass only. "
                  "[All samples by stage](summary.csv).", ""]
    peak = "fastest confirmed median" if staged else "fastest recorded sample"
    transports = ["send-recv", "read-ring", "credit-ring"]
    if any(r["transport"] == "rsocket" for r in rows):
        transports.append("rsocket")
    transports.append("tcp")
    lines += [
             f"Peak = {peak} per transport and completion mode; CPU/op and latency in us, rates in req/s. "
             "CPU and p99 ratios use the same threads, connections and depth. "
             "Summary tput% compares peaks; detail compares matched rates. "
             "Missing matches are n/r. Pending = not collected.", "",
             "## Coverage", "", "| workload | " + " | ".join(transports) + " |",
             "|---|" + "---|" * len(transports)]
    boards = []
    for scenario in grid.SCENARIOS:
        payloads = sorted(set(grid.PAYLOADS) | {p for s, p in groups if s == scenario})
        for payload in payloads:
            group = groups[scenario, payload]
            title = f"{scenario} {payload} B"
            paths = {r["transport"] for r in group}
            cells = ["N/A" if t == "rsocket" and scenario != "echo" else
                     "collected" if t in paths else "pending" for t in transports]
            lines.append(f"| {title} | {' | '.join(cells)} |")
            if group:
                boards.extend(board(title, group))
            if scenario == "grpc" and payload == 64:
                lines.append(f"| grpc CPU and memory | {' | '.join(cells)} |")
                if group:
                    boards.extend(board("grpc CPU and memory (fixed configuration)", first_grpc or group, True))
            elif payload == 64:
                for path in grid.report_paths(scenario, (r["mode"] for r in group)):
                    if path not in grid.PATHS:
                        lines.append(f"| {path.mode} | N/A | collected | N/A | {cells[-1]} |")
    (directory / "report.md").write_text("\n".join(lines + [""] + boards))
    print(f"Report: {directory / 'report.md'}")
