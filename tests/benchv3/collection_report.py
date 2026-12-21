"""Report archived peak sweeps without mixing configurations or repetitions."""

import csv
import json
import math
import statistics
from collections import defaultdict
from pathlib import Path

import grid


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
    if point["transport"] == "rsocket" and "api_version" in data:
        raise ValueError(f"{path}: rsocket is not a versioned native API")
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


def board(title, rows, characterization=False):
    def config(r):
        return (r["threads"], r["connections"], r["in_flight"])

    if characterization:
        fixed = min(map(config, rows))
        rows = [r for r in rows if config(r) == fixed]
    baseline = {}
    peaks = {}
    for row in sorted(rows, key=lambda r: r["throughput_rps"]):
        peaks[row["transport"]] = row
        if row["transport"] == "tcp":
            baseline[config(row)] = row
    lines = [f"## {title}", "",
             "| transport | peak throughput | CPU/op | cores@peak | p99 | CPU-effx | p99x | tput% |",
             "|---|---:|---:|---:|---:|---:|---:|---:|"]
    configs = []
    for transport in ("send-recv", "read-ring", "credit-ring", "tcp"):
        if transport not in peaks:
            lines.append(f"| {transport} | pending | - | - | - | - | - | - |")
            continue
        r = peaks[transport]
        comparison = ratios(r, baseline.get(config(r), {}), peaks.get("tcp", {}))
        lines.append(f"| {transport} | {r['throughput_rps']:.1f} | {metric(r['cpu_us_per_op'], 3)} "
                     f"| {metric(r['cores'], 3)} | {r['p99_us']} | {' | '.join(comparison)} |")
        configs.append(f"{transport}: {r['mode']} {config(r)} [{r['sample']}]")
    lines += ["", "Configs (threads, connections, in-flight): " + "; ".join(configs), "",
              "| transport | mode | config | throughput | CPU/op | cores | p50 | p99 | peak RSS MiB | Gbps | vs matched TCP | sample |",
              "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|"]
    for r in rows:
        matched = baseline.get(config(r), {})
        comparison = " / ".join(ratios(r, matched, matched))
        rss = r["peak_rss_kb"]
        rate = f"{r['throughput_rps']:.1f}"
        if r is peaks[r["transport"]]:
            rate = f"**{rate}**"
        lines.append(f"| {r['transport']} | {r['mode']} | {config(r)} | {rate} "
                     f"| {metric(r['cpu_us_per_op'], 3)} | {metric(r['cores'], 3)} "
                     f"| {r['p50_us']} | {r['p99_us']} | {metric(rss / 1024 if rss is not None else None)} "
                     f"| {r['gbps']:.3f} | {comparison} | {r['sample']} |")
    return lines + [""]


def api_comparison(rows):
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
    if compare:
        lines[-2] += " req/s vs previous | CPU/op vs previous |"
        lines[-1] += "---:|---:|"
    for key, versions in matched.items():
        baseline = None
        for version in ("v1", "v3", "-"):
            if version not in versions:
                continue
            samples = versions[version]

            def median(field):
                values = [r[field] for r in samples]
                return statistics.median(values) if None not in values else None

            rate = median("throughput_rps")
            if version == "v1":
                baseline = rate
            change = f"{rate / baseline - 1:+.1%}" if version == "v3" and baseline else "-"
            rss = median("peak_rss_kb")
            delta = f" {change} |" if paired else ""
            lines.append(f"| {' | '.join(map(str, key))} | {version} | {len(samples)} | {rate:,.1f} |{delta} "
                         f"{metric(median('cpu_us_per_op'), 3)} | {metric(median('p50_us'))} "
                         f"| {metric(median('p99_us'))} | {metric(rss / 1024 if rss is not None else None)} |")
            if local:
                lines[-1] += f" {max(r['max_us'] for r in samples)} |"
                for field in ("rcvd_rnr_err", "completer_retry_err", "out_of_seq_request"):
                    lines[-1] += f" {sum(r[field] for r in samples)} |"
            if compare:
                for field in ("throughput_rps", "cpu_us_per_op"):
                    previous = samples[0]["previous_" + field]
                    current = median(field)
                    lines[-1] += f" {current / previous - 1:+.1%} |" if previous and current else " n/r |"
    if local:
        lines += ["", "Worst latency is the maximum across runs. RXE counters are link-wide totals "
                  "across attempts, including setup, warmup and shutdown."]
    return lines


def report(directory: Path):
    config = json.loads((directory / "config.json").read_text())
    status = json.loads((directory / "status.json").read_text())
    if "error" in status:
        raise ValueError(f"incomplete collection: {status['error']}")
    skipped = set(status["skipped"])
    versioned = any("api_version" in p for p in config["points"])
    archived_versions = config["settings"].get("api_versions", [])
    per_load = config["settings"].get("per_load", False) or bool(archived_versions)
    groups = defaultdict(list)
    rows = []
    for index, point in enumerate(config["points"]):
        if index in skipped:
            continue
        for repeat in range(1, config["settings"]["repeats"] + 1):
            sample = f"{index:05d}-{repeat}"
            r = read_sample(directory / "results" / f"{sample}.json", point)
            scenario = grid.scenario_of(r["mode"], r["transport"])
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
            if "rxe" in r:
                row.update(max_us=r["latency_us"]["max"], **r["rxe"])
                if not cpu:
                    row["cpu_us_per_op"] = None
                if "baseline" in config:
                    for field, value in config["baseline"][index].items():
                        row["previous_" + field] = value
            groups[scenario, r["payload_bytes"]].append(row)
            rows.append(row)
    if not rows:
        raise ValueError("no completed samples")
    modes = {r["completion_mode"] for r in rows if r["transport"] != "tcp"}
    if not per_load and len(modes) > 1:
        raise ValueError("cannot mix completion modes in a peak report; use separate collections")
    with (directory / "summary.csv").open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    title = "RDMA vs TCP"
    if per_load:
        title = "RDMA stream API comparison" if "v1" in archived_versions else "RDMA v3 streams"
        if any(r["transport"] == "rsocket" for r in rows):
            title = "RDMA stream echo comparison"
    lines = [f"# {title}", "", f"- **Date:** {config['date']}",
             f"- **Environment:** [{directory.parent.name}](environment.json)",
             f"- **Commit:** `{config['commit']}`", f"- **Command:** `{config['command']}`",
             f"- {len(rows)} samples; {len(skipped)} points skipped after saturation. [Plan](config.json)", ""]
    if per_load:
        (directory / "report.md").write_text("\n".join(lines + api_comparison(rows)) + "\n")
        print(f"Report: {directory / 'report.md'}")
        return
    if modes and modes != {"-"}:
        lines += [f"RDMA completion mode: `{next(iter(modes))}`", ""]
    lines += [
             "Peak = fastest recorded sample; CPU/op and latency in us, rates in req/s. "
             "CPU and p99 ratios use the same threads, connections and depth. "
             "Summary tput% compares peaks; detail compares matched rates. "
             "Missing matches are n/r. Pending = not collected.", "",
             "## Coverage", "", "| workload | send-recv | read-ring | credit-ring | TCP |",
             "|---|---|---|---|---|"]
    boards = []
    for scenario in grid.SCENARIOS:
        payloads = sorted(set(grid.PAYLOADS) | {p for s, p in groups if s == scenario})
        for payload in payloads:
            group = groups[scenario, payload]
            title = f"{scenario} {payload} B"
            paths = {r["transport"] for r in group}
            cells = ["collected" if t in paths else "pending"
                     for t in ("send-recv", "read-ring", "credit-ring", "tcp")]
            lines.append(f"| {title} | {' | '.join(cells)} |")
            if group:
                boards.extend(board(title, group))
            if scenario == "grpc" and payload == 64:
                lines.append(f"| grpc CPU and memory | {' | '.join(cells)} |")
                if group:
                    boards.extend(board("grpc CPU and memory (fixed configuration)", group, True))
            elif payload == 64:
                for path in grid.report_paths(scenario, (r["mode"] for r in group)):
                    if path not in grid.PATHS:
                        lines.append(f"| {path.mode} | N/A | collected | N/A | {cells[-1]} |")
    (directory / "report.md").write_text("\n".join(lines + [""] + boards))
    print(f"Report: {directory / 'report.md'}")
