#!/usr/bin/env python3
"""Summarize rdma-io-bench result JSON files into a Markdown report.

Reads all ``bench-*.json`` files produced by the run-bench / bench-matrix
playbooks and writes a Markdown summary comparing each mode x transport
combination:

  - Throughput by mode x transport (bar).
  - p99 latency by mode x transport (bar).
  - Latency percentile breakdown (grouped bar) per combination.
  - Full results table.

Example:
    python3 tests/e2e/summarize-bench.py
    python3 tests/e2e/summarize-bench.py -i build -o build/bench-report.md
"""

import argparse
import glob
import json
import os
import sys
from datetime import datetime, timezone


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "-i",
        "--input-dir",
        default="build/bench",
        help="Directory containing bench-*.json files (default: build/bench)",
    )
    parser.add_argument(
        "-o",
        "--output",
        default="build/bench/bench-report.md",
        help="Output Markdown file (default: build/bench/bench-report.md)",
    )
    return parser.parse_args()


def load_results(input_dir: str) -> list:
    files = sorted(glob.glob(os.path.join(input_dir, "bench-*.json")))
    results = []
    for path in files:
        try:
            with open(path) as f:
                data = json.load(f)
            data["_file"] = os.path.basename(path)
            results.append(data)
        except (json.JSONDecodeError, OSError) as exc:
            print(f"warning: skipping {path}: {exc}", file=sys.stderr)
    # Stable, human-friendly ordering: mode, then transport, then in-flight.
    results.sort(
        key=lambda r: (r.get("mode", ""), r.get("transport", ""), r.get("in_flight", 1))
    )
    return results


def combo_label(r: dict) -> str:
    """Mode x transport identifier, e.g. 'tls/read-ring'.

    For pipelined runs (`--mode echo` with in-flight > 1) the outstanding-request
    depth is appended, e.g. 'echo/send-recv@if16', so a sweep stays distinct.
    """
    in_flight = r.get("in_flight", 1)
    suffix = f"@if{in_flight}" if in_flight and in_flight > 1 else ""
    return f"{group_label(r)}{suffix}"


def group_label(r: dict) -> str:
    """Mode x transport identifier WITHOUT the in-flight suffix.

    Used as the series name when a chart's x-axis is the in-flight depth, so all
    points for one transport share a line, e.g. 'echo/send-recv'.
    """
    version = f"/{r['api_version']}" if "api_version" in r else ""
    completion = f"/{r['completion_mode']}" if "completion_mode" in r else ""
    return f"{r['mode']}/{r.get('transport', '-')}{version}{completion}"


# High-contrast palette + matching emoji for the text legend. Index i in a
# chart's plot order (line/bar) maps to PALETTE[i] / LEGEND_EMOJI[i].
PALETTE = ["#1f77b4", "#ff7f0e", "#2ca02c", "#d62728", "#9467bd"]
LEGEND_EMOJI = ["\U0001F535", "\U0001F7E0", "\U0001F7E2", "\U0001F534", "\U0001F7E3"]


def init_directive(n: int) -> list:
    """Return Mermaid YAML frontmatter that sets the xychart color palette."""
    colors = ", ".join(PALETTE[i % len(PALETTE)] for i in range(n))
    return [
        "---",
        "config:",
        "    theme: base",
        "    themeVariables:",
        "        xyChart:",
        f'            plotColorPalette: "{colors}"',
        "---",
    ]


def legend(names) -> str:
    """Color legend mapping palette order to series names."""
    return "  ".join(
        f"{LEGEND_EMOJI[i % len(LEGEND_EMOJI)]} **{name}**"
        for i, name in enumerate(names)
    )


def results_table(results: list) -> list:
    lines = [
        "| Mode | Transport | Completion | Conns | Threads | In-flight | Payload | Requests | Throughput (req/s) | avg µs | p50 | p95 | p99 | p999 | max | Errors | CPU/op µs | Peak RSS MB |",
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|",
    ]
    for r in results:
        lat = r["latency_us"]
        cpu_op = r.get("cpu_us_per_op")
        cpu_op_str = f"{cpu_op:.3f}" if cpu_op is not None else "-"
        rss_kb = r.get("peak_rss_kb")
        rss_str = f"{rss_kb / 1024:.1f}" if rss_kb is not None else "-"
        lines.append(
            f"| {r['mode']} | {r.get('transport', '-')} {r.get('api_version', '')} | "
            f"{r.get('completion_mode', '-')} | {r['connections']} | "
            f"{r['threads']} | {r.get('in_flight', 1)} | {r['payload_bytes']} | {r['total_requests']} | "
            f"{r['throughput_rps']:.1f} | {lat['avg']:.1f} | {lat['p50']:.0f} | "
            f"{lat['p95']:.0f} | {lat['p99']:.0f} | {lat['p999']:.0f} | {lat['max']:.0f} | {r['errors']} | "
            f"{cpu_op_str} | {rss_str} |"
        )
    return lines


def sorted_unique(values) -> list:
    return sorted(set(values))


def combo_bar_chart(title, y_axis, results, value_fn) -> list:
    """Single bar series comparing one metric across mode x transport combos.

    The x-axis is each `mode/transport` combination; one bar per combo.
    """
    x_labels = ", ".join(f'"{combo_label(r)}"' for r in results)
    all_vals = [value_fn(r) for r in results]
    y_max = int(max(all_vals, default=0) * 1.1) + 1

    lines = ["```mermaid"]
    lines += init_directive(1)
    lines += [
        "xychart-beta",
        f'    title "{title}"',
        f"    x-axis [{x_labels}]",
        f'    y-axis "{y_axis}" 0 --> {y_max}',
    ]
    series = ", ".join(f"{value_fn(r):.1f}" for r in results)
    lines.append(f"    bar [{series}]")
    lines.append("```")
    return lines


def percentile_bar_chart(results: list):
    """Grouped percentile (p50/p95/p99/p999) lines across every mode x transport combo."""
    percentiles = ["p50", "p95", "p99", "p999"]
    x_labels = ", ".join(f'"{combo_label(r)}"' for r in results)
    y_max = int(max(r["latency_us"]["p999"] for r in results) * 1.1) + 1

    lines = ["```mermaid"]
    lines += init_directive(len(percentiles))
    lines += [
        "xychart-beta",
        '    title "Latency percentiles by mode x transport"',
        f"    x-axis [{x_labels}]",
        f'    y-axis "microseconds" 0 --> {y_max}',
    ]
    # Use named line series (not bar) so the percentiles get distinct colors.
    # xychart-beta overlays multiple bar series at the same x-position, which
    # makes them hide each other and all render in one color; lines do not.
    for pct in percentiles:
        series = ", ".join(f"{r['latency_us'][pct]:.0f}" for r in results)
        lines.append(f'    line "{pct}" [{series}]')
    lines.append("```")
    return lines, percentiles


def sweep_line_chart(title, y_axis, results, value_fn, x_title):
    """Line chart with the in-flight depth on the x-axis, one line per transport.

    When results sweep multiple in-flight depths, a single bar chart over every
    `mode/transport@ifN` combo squashes the x-axis. Pivoting so x = in-flight
    (a handful of values) and each `mode/transport` is its own line keeps the
    labels readable and shows the scaling curve directly.

    Missing/failed points (e.g. a ring transport that errors past its
    outstanding-message ceiling) are plotted at 0.
    """
    in_flights = sorted_unique(r.get("in_flight", 1) for r in results)
    groups = sorted_unique(group_label(r) for r in results)
    idx = {(group_label(r), r.get("in_flight", 1)): value_fn(r) for r in results}

    y_max = int(max(idx.values(), default=0) * 1.1) + 1
    x_labels = ", ".join(f'"{nf}"' for nf in in_flights)

    lines = ["```mermaid"]
    lines += init_directive(len(groups))
    lines += [
        "xychart-beta",
        f'    title "{title}"',
        f'    x-axis "{x_title}" [{x_labels}]',
        f'    y-axis "{y_axis}" 0 --> {y_max}',
    ]
    for g in groups:
        series = ", ".join(f"{idx.get((g, nf), 0):.1f}" for nf in in_flights)
        lines.append(f'    line "{g}" [{series}]')
    lines.append("```")
    return lines, groups


def build_report(results: list) -> str:
    lines = ["# RDMA Benchmark Report", ""]

    if not results:
        lines.append("_No `bench-*.json` files found._")
        return "\n".join(lines) + "\n"

    modes = sorted_unique(r["mode"] for r in results)
    transports = sorted_unique(r.get("transport", "-") for r in results)
    conns = sorted_unique(r["connections"] for r in results)
    threads = sorted_unique(r["threads"] for r in results)
    payloads = sorted_unique(r.get("payload_bytes", 0) for r in results)
    durations = sorted_unique(r.get("duration_secs", 0) for r in results)

    def fmt_set(values, suffix=""):
        return ", ".join(f"{v}{suffix}" for v in values)

    # --- Overview / general info ---
    generated = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M UTC")
    lines.append(
        "This report benchmarks **gRPC-over-RDMA** transports and compares them "
        "against a non-RDMA TCP baseline. Each run drives a unary gRPC "
        "`SayHello` request as fast as possible and records throughput and "
        "tail-latency percentiles."
    )
    lines.append("")
    lines.append(f"- **Generated:** {generated}")
    lines.append(f"- **Runs aggregated:** {len(results)}")
    lines.append(f"- **Modes:** {fmt_set(modes)}")
    lines.append(f"- **Transports:** {fmt_set(transports)}")
    lines.append(f"- **Connections:** {fmt_set(conns)}")
    lines.append(f"- **Worker threads:** {fmt_set(threads)}")
    lines.append(f"- **Payload:** {fmt_set(payloads, ' B')}")
    lines.append(f"- **Duration per run:** {fmt_set(durations, ' s')}")
    lines.append("")
    lines.append(
        "VM placement can affect latency and is not recorded in these results."
    )
    lines.append("")
    lines.append("**Modes**")
    lines.append("")
    lines.append("- `rh2` — gRPC over HTTP/2 + TLS, carried over RDMA")
    lines.append("- `stream-echo` — fixed-size requests over v3 RDMA byte streams")
    lines.append("- `tcp` — same TLS/gRPC stack over kernel TCP (non-RDMA baseline)")
    lines.append("")
    lines.append("**Transports** (RDMA data path)")
    lines.append("")
    lines.append("- `send-recv` — two-sided RDMA Send/Recv")
    lines.append("- `read-ring` — one-sided RDMA Write + RDMA Read flow control")
    lines.append("- `credit-ring` — one-sided RDMA Write + credit flow control")
    lines.append("")
    # Throughput is higher-is-better; latency percentiles are lower-is-better.
    lines.append(
        "Throughput is **higher-is-better**; latency percentiles are "
        "**lower-is-better**."
    )
    lines.append("")
    lines.append("---")
    lines.append("")

    sweep = len(sorted_unique(r.get("in_flight", 1) for r in results)) > 1

    if sweep:
        # Sweep over in-flight depth: pivot so x = in-flight (a few values) and
        # each mode/transport is its own line. A single bar chart over every
        # `mode/transport@ifN` combo would squash the x-axis.
        x_title = "in-flight (outstanding requests per connection)"
        lines.append(
            "_Charts plot each metric against **in-flight depth**; one line per "
            "`mode/transport`. Points at 0 are failed runs — see the results "
            "table._"
        )
        lines.append("")

        chart_specs = [
            ("Throughput vs in-flight", "req/s", lambda r: r["throughput_rps"]),
            ("p95 latency vs in-flight", "microseconds", lambda r: r["latency_us"]["p95"]),
            ("p99 latency vs in-flight", "microseconds", lambda r: r["latency_us"]["p99"]),
        ]
        for heading, y_axis, value_fn in chart_specs:
            lines.append(f"## {heading}")
            lines.append("")
            chart, groups = sweep_line_chart(heading, y_axis, results, value_fn, x_title)
            lines.append(f"_Legend: {legend(groups)}_")
            lines.append("")
            lines.extend(chart)
            lines.append("")
    else:
        # Throughput by mode x transport.
        lines.append("## Throughput by mode x transport")
        lines.append("")
        lines.extend(
            combo_bar_chart(
                "Throughput by mode x transport",
                "req/s",
                results,
                lambda r: r["throughput_rps"],
            )
        )
        lines.append("")

        # p95 latency by mode x transport.
        lines.append("## p95 latency by mode x transport")
        lines.append("")
        lines.extend(
            combo_bar_chart(
                "p95 latency by mode x transport",
                "microseconds",
                results,
                lambda r: r["latency_us"]["p95"],
            )
        )
        lines.append("")

        # p99 latency by mode x transport.
        lines.append("## p99 latency by mode x transport")
        lines.append("")
        lines.extend(
            combo_bar_chart(
                "p99 latency by mode x transport",
                "microseconds",
                results,
                lambda r: r["latency_us"]["p99"],
            )
        )
        lines.append("")

        # Latency percentile breakdown across every combo.
        lines.append("## Latency percentile breakdown")
        lines.append("")
        pct_chart, percentiles = percentile_bar_chart(results)
        lines.append(f"_Legend: {legend(percentiles)}_")
        lines.append("")
        lines.extend(pct_chart)
        lines.append("")

    # Full table.
    lines.append("## Full results")
    lines.append("")
    lines.extend(results_table(results))
    lines.append("")

    # Highlights.
    best_tput = max(results, key=lambda r: r["throughput_rps"])
    best_lat = min(results, key=lambda r: r["latency_us"]["p99"])
    lines.append("## Highlights")
    lines.append("")
    lines.append(
        f"- **Highest throughput:** {combo_label(best_tput)} "
        f"at {best_tput['throughput_rps']:.1f} req/s"
    )
    lines.append(
        f"- **Lowest p99 latency:** {combo_label(best_lat)} "
        f"at {best_lat['latency_us']['p99']:.0f} µs"
    )
    lines.append("")
    return "\n".join(lines) + "\n"


# Self-contained HTML shell. The markdown is embedded verbatim and rendered in
# the browser by marked.js; Mermaid code fences are rendered by mermaid.js.
# Open the file in any browser, then File > Print > Save as PDF.
HTML_TEMPLATE = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>RDMA Benchmark Report</title>
<script src="https://cdn.jsdelivr.net/npm/marked/marked.min.js"></script>
<script type="module">
  import mermaid from 'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs';
  const esc = s => s.replace(/[&<>]/g, c => ({{'&':'&amp;','<':'&lt;','>':'&gt;'}}[c]));
  try {{
    const raw = document.getElementById('md').textContent.trim();
    // Hand mermaid code fences to mermaid.js as <pre class="mermaid">.
    // marked v5+ passes the renderer a single token object {{text, lang}};
    // older versions pass (code, infostring). Handle both.
    marked.use({{ renderer: {{
      code(tokenOrCode, infostring) {{
        let text, lang;
        if (tokenOrCode && typeof tokenOrCode === 'object') {{
          text = tokenOrCode.text; lang = tokenOrCode.lang || '';
        }} else {{
          text = tokenOrCode; lang = infostring || '';
        }}
        lang = String(lang).trim().split(/\\s+/)[0];
        if (lang === 'mermaid') return '<pre class="mermaid">' + esc(text) + '</pre>';
        return '<pre><code>' + esc(text) + '</code></pre>';
      }}
    }} }});
    document.getElementById('out').innerHTML = marked.parse(raw);
    mermaid.initialize({{ startOnLoad: false, theme: 'base' }});
    await mermaid.run({{ querySelector: '.mermaid' }});
  }} catch (e) {{
    document.getElementById('out').innerHTML =
      '<p style="color:#b00">Failed to render report: ' + esc(String(e)) +
      '<br>(charts need an internet connection to load marked.js / mermaid.js)</p>';
    console.error(e);
  }}
</script>
<style>
  body {{ font-family: -apple-system, Segoe UI, Roboto, Helvetica, Arial, sans-serif;
         max-width: 900px; margin: 2rem auto; padding: 0 1rem; color: #1f2328; }}
  h1, h2, h3 {{ border-bottom: 1px solid #d0d7de; padding-bottom: .3em; }}
  table {{ border-collapse: collapse; width: 100%; margin: 1em 0; }}
  th, td {{ border: 1px solid #d0d7de; padding: 6px 10px; text-align: right; }}
  th:first-child, td:first-child {{ text-align: left; }}
  th {{ background: #f6f8fa; }}
  code {{ background: #f6f8fa; padding: .1em .3em; border-radius: 4px; }}
  pre.mermaid {{ background: none; text-align: center; }}
  @media print {{ body {{ margin: 0; max-width: none; }} }}
</style>
</head>
<body>
<div id="out"></div>
<script type="text/markdown" id="md">
{markdown}
</script>
</body>
</html>
"""


def write_html(markdown: str, md_path: str) -> str:
    """Write a self-contained HTML next to the markdown and return its path."""
    html_path = os.path.splitext(md_path)[0] + ".html"
    html = HTML_TEMPLATE.format(markdown=markdown)
    with open(html_path, "w") as f:
        f.write(html)
    return html_path


def main() -> None:
    args = parse_args()
    results = load_results(args.input_dir)
    report = build_report(results)

    output_dir = os.path.dirname(args.output)
    if output_dir:
        os.makedirs(output_dir, exist_ok=True)
    with open(args.output, "w") as f:
        f.write(report)

    html_path = write_html(report, args.output)

    print(
        f"Wrote report for {len(results)} run(s) to '{args.output}'\n"
        f"  HTML (open in a browser, then Print > Save as PDF): '{html_path}'",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
