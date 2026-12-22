"""Bench v3 fixed-workload grid model and coordinate expansion.

This module is the single in-code source of truth for the bench v3 grid contract
documented in ``docs/benchv3/scenario-matrix.md``. It is pure, dependency-free
Python (stdlib only) so it can be imported by both the runner (``collect.py``)
and the report generator (``report.py``) and unit-tested without any VMs.

The grid is a *fixed* workload: threads always equal the target vCPU count,
connections are fixed multiples of vCPU, in-flight is a fixed set, and payloads
are a fixed pair. Nothing is tuned per run — see ``docs/benchv3/scenario-matrix.md``.
"""

from __future__ import annotations

from dataclasses import dataclass, replace
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

# --- Fixed grid axes (docs/benchv3/scenario-matrix.md) ----------------------

#: Connection counts are these multiples of the target VM vCPU count.
CONNECTION_MULTIPLES: Tuple[int, ...] = (1, 2, 4)

#: In-flight depths for echo and gRPC. HTTP/1.1 is pinned to 1 (see PATHS).
IN_FLIGHTS_ECHO_GRPC: Tuple[int, ...] = (1, 64, 512)
IN_FLIGHTS_HTTP1: Tuple[int, ...] = (1,)

#: Payload sizes in bytes.
PAYLOADS: Tuple[int, ...] = (64, 8192)

#: Payload that triggers the ring message-size bump on ring transports.
LARGE_PAYLOAD: int = 8192
#: Size the unframed echo path to avoid fragmenting a large request.
RING_MAX_MSG_LARGE: int = 8192
#: Ring message size for a large *framed* payload (gRPC / HTTP-1.1): the on-wire
#: message is ``payload + framing`` — gRPC adds protobuf + gRPC-prefix + HTTP/2
#: DATA header (~payload+23), and HTTP/1.1 adds request/status line + headers +
#: TLS record — so the ring message must hold more than the payload. 9216 clears
#: the ~8215 B framed 8 KiB message while still leaving 7 ring slots
#: (65536 / 9216). Matches the benchv1 sizing.
RING_MAX_MSG_LARGE_FRAMED: int = 9216
#: Scenarios whose on-wire ring message carries protocol framing on top of the
#: payload (so they need the framed ring size); ``echo`` is raw and does not.
FRAMED_SCENARIOS: Tuple[str, ...] = ("grpc", "http1")
#: Transports whose ring buffers must be sized up for the large payload.
RING_TRANSPORTS: Tuple[str, ...] = ("read-ring", "credit-ring")

SCENARIOS: Tuple[str, ...] = ("echo", "grpc", "http1")
STREAM_MODES = ("rh1", "rh2", "stream-echo")
DEFAULT_COMPLETION_MODE = "shared-fd"


def completion_modes(transport: str, modes: Iterable[str]) -> List[str]:
    default = "blocking" if transport == "rsocket" else DEFAULT_COMPLETION_MODE
    supported = ("blocking", "busy-poll") if transport == "rsocket" else ("fd", "shared-fd", "busy-poll")
    selected = list(dict.fromkeys(default if m == "default" else m for m in modes))
    if not selected or any(m not in supported for m in selected):
        raise ValueError(f"invalid completion_mode for {transport}: {selected}")
    return selected


def endpoint_args(point) -> List[str]:
    """Matching workload arguments for both benchmark binaries."""
    args = []
    for key in ("mode", "transport", "completion_mode", "threads", "connections",
                "in_flight", "payload", "ring_max_msg", "ring_queue_depth"):
        if key in point:
            args.extend(["--" + key.replace("_", "-"), str(point[key])])
    return args


def client_args(point) -> List[str]:
    args = ["--report", "json", "--warmup", str(point["warmup"]), "--duration", str(point["duration"])]
    if "target_rps" in point:
        args.extend(["--target-rps", str(point["target_rps"])])
    return args


def client_timeout(point) -> int:
    return point["warmup"] + point["duration"] + 30 + point["connections"]


@dataclass(frozen=True)
class Path:
    """A measured transport path within a scenario.

    ``mode``/``transport`` are the exact ``--mode``/``--transport`` values (and
    the matching ``bench_mode``/``bench_transport`` playbook vars) that select
    this path in the benchmark tool.
    """

    scenario: str
    label: str
    mode: str
    transport: str


# Keep historical modes in their original row order for archived reports only.
_ALL_PATHS: Tuple[Path, ...] = (
    # echo
    Path("echo", "send-recv", "stream-echo", "send-recv"),
    Path("echo", "read-ring (arm-park)", "stream-echo", "read-ring"),
    Path("echo", "read-ring (busy-poll)", "echo-busy", "read-ring"),
    Path("echo", "read-ring (thread-per-core park)", "echo-park", "read-ring"),
    Path("echo", "credit-ring", "stream-echo", "credit-ring"),
    Path("echo", "kernel baseline", "echo", "tcp"),
    # gRPC (rh2)
    Path("grpc", "send-recv", "rh2", "send-recv"),
    Path("grpc", "read-ring (arm-park)", "rh2", "read-ring"),
    Path("grpc", "credit-ring", "rh2", "credit-ring"),
    Path("grpc", "kernel baseline", "tcp", "tcp"),
    # HTTP/1.1 (rh1)
    Path("http1", "send-recv", "rh1", "send-recv"),
    Path("http1", "read-ring (arm-park)", "rh1", "read-ring"),
    Path("http1", "read-ring (busy-poll)", "rh1-busy", "read-ring"),
    Path("http1", "read-ring (thread-per-core park)", "rh1-park", "read-ring"),
    Path("http1", "credit-ring", "rh1", "credit-ring"),
    Path("http1", "kernel baseline", "tcp1", "tcp"),
)

PATHS = tuple(p for p in _ALL_PATHS if not p.mode.endswith(("-busy", "-park")))

# (mode, transport) -> Path, the inverse mapping shared with report.py so a
# result's mode/transport reconstructs exactly the same path label. This must be
# unambiguous: arm/busy/park all report transport=read-ring but differ by mode;
# baselines differ by mode (echo+tcp / tcp / tcp1).
_PATH_BY_MODE_TRANSPORT: Dict[Tuple[str, str], Path] = {
    (p.mode, p.transport): p for p in _ALL_PATHS
}
assert len(_PATH_BY_MODE_TRANSPORT) == len(_ALL_PATHS), "ambiguous (mode,transport) mapping"
# Local and hardware-sized echo sweeps only; keep the fixed two-host grid unchanged.
RSOCKET = Path("echo", "rsocket", "stream-echo", "rsocket")
_PATH_BY_MODE_TRANSPORT[RSOCKET.mode, RSOCKET.transport] = RSOCKET
# Archived v1 RDMA echo used the same labels but different message semantics.
for path in PATHS:
    if path.mode == "stream-echo":
        _PATH_BY_MODE_TRANSPORT["echo", path.transport] = replace(path, mode="echo")


def paths_for(scenario: str) -> List[Path]:
    """Return the transport paths for a scenario, in template row order."""
    if scenario not in SCENARIOS:
        raise ValueError(f"unknown scenario {scenario!r}; expected one of {SCENARIOS}")
    return [p for p in PATHS if p.scenario == scenario]


def report_paths(scenario: str, recorded_modes: Iterable[str]) -> List[Path]:
    """Include retired pinned pools only when their results are present."""
    modes = set(recorded_modes)
    return [p for p in _ALL_PATHS if p.scenario == scenario and (p in PATHS or p.mode in modes)]


def lookup_path(mode: str, transport: str) -> Optional[Path]:
    """Reconstruct the Path from a result's (mode, transport). None if unknown."""
    return _PATH_BY_MODE_TRANSPORT.get((mode, transport))


def path_label(mode: str, transport: str) -> Optional[str]:
    """Reconstruct the transport-path label from a result's (mode, transport)."""
    p = lookup_path(mode, transport)
    return p.label if p else None


def scenario_of(mode: str, transport: str) -> Optional[str]:
    """Reconstruct the scenario from a result's (mode, transport)."""
    p = lookup_path(mode, transport)
    return p.scenario if p else None


def in_flights_for(scenario: str) -> Tuple[int, ...]:
    """In-flight depths a scenario runs (HTTP/1.1 is pinned to 1)."""
    return IN_FLIGHTS_HTTP1 if scenario == "http1" else IN_FLIGHTS_ECHO_GRPC


@dataclass(frozen=True)
class Coordinate:
    """One fully-specified benchmark run in the v3 grid."""

    scenario: str
    path_label: str
    mode: str
    transport: str
    connection_mult: int
    connections: int
    threads: int
    in_flight: int
    payload: int
    ring_max_msg: Optional[int] = None
    #: Open-loop target request rate (req/s) for the loaded-latency and
    #: matched-throughput scenarios; ``None`` = the default closed-loop
    #: saturation run. Split across ``connections`` by the client.
    target_rps: Optional[int] = None

    def point(self, duration: int, warmup: int) -> Dict[str, object]:
        v = dict(mode=self.mode, transport=self.transport, connections=self.connections,
                 threads=self.threads, in_flight=self.in_flight, payload=self.payload,
                 duration=duration, warmup=warmup)
        if self.mode in STREAM_MODES:
            v.update(api_version="v3", completion_mode=DEFAULT_COMPLETION_MODE)
        if self.ring_max_msg is not None:
            v["ring_max_msg"] = self.ring_max_msg
        if self.target_rps is not None:
            v["target_rps"] = self.target_rps
        return v


def _ring_max_msg_for(scenario: str, transport: str, payload: int) -> Optional[int]:
    """8 KiB payloads on ring transports need the ring message size bumped.

    Echo carries the raw payload (message == payload), so it uses the payload
    size directly. gRPC and HTTP/1.1 wrap the payload in protocol framing +
    (for HTTP/1.1) TLS, so the on-wire ring message exceeds the payload and needs
    the larger framed size to avoid fragmenting the message.
    """
    if payload == LARGE_PAYLOAD and transport in RING_TRANSPORTS:
        if scenario in FRAMED_SCENARIOS:
            return RING_MAX_MSG_LARGE_FRAMED
        return RING_MAX_MSG_LARGE
    return None


def expand(
    vcpu: int,
    scenarios: Sequence[str] = SCENARIOS,
    conn_mults: Sequence[int] = CONNECTION_MULTIPLES,
    in_flights: Optional[Sequence[int]] = None,
    payloads: Sequence[int] = PAYLOADS,
    path_labels: Optional[Iterable[str]] = None,
) -> List[Coordinate]:
    """Expand the (optionally subset-filtered) grid into individual runs.

    ``vcpu`` sets threads (= vcpu) and connections (= mult * vcpu). ``in_flights``
    overrides the default per-scenario set (still intersected with what the
    scenario supports, so HTTP/1.1 stays at in-flight 1). ``path_labels`` filters
    to specific transport-path labels.
    """
    if vcpu <= 0:
        raise ValueError("vcpu must be a positive integer")

    label_filter = set(path_labels) if path_labels is not None else None
    coords: List[Coordinate] = []
    for scenario in scenarios:
        supported_if = in_flights_for(scenario)
        # If the caller narrowed in-flights, keep only the supported ones.
        chosen_if = (
            supported_if
            if in_flights is None
            else tuple(f for f in in_flights if f in supported_if)
        )
        for path in paths_for(scenario):
            if label_filter is not None and path.label not in label_filter:
                continue
            for mult in conn_mults:
                for in_flight in chosen_if:
                    for payload in payloads:
                        coords.append(
                            Coordinate(
                                scenario=scenario,
                                path_label=path.label,
                                mode=path.mode,
                                transport=path.transport,
                                connection_mult=mult,
                                connections=mult * vcpu,
                                threads=vcpu,
                                in_flight=in_flight,
                                payload=payload,
                                ring_max_msg=_ring_max_msg_for(
                                    scenario, path.transport, payload
                                ),
                            )
                        )
    return coords


def fixed_points(cfg, vcpu):
    """Use one result per fixed table cell, including each requested offered rate."""
    if "rate" in cfg:
        scenario, = cfg["scenarios"]
        mult, = cfg.get("connections_mult", [1])
        depth, = cfg.get("in_flight", [DEFAULT_OPEN_LOOP_IN_FLIGHT])
        for payload in cfg["payload"]:
            for coord in expand_loaded_latency(vcpu, scenario, cfg["rate"], mult, payload,
                                               depth, cfg["transports"]):
                yield coord.point(cfg["duration"], cfg["warmup"])
    else:
        labels = {p.label for p in PATHS if p.transport in cfg["transports"]}
        for coord in expand(vcpu, cfg["scenarios"], cfg.get("connections_mult", CONNECTION_MULTIPLES),
                            cfg.get("in_flight"), cfg["payload"], labels):
            yield coord.point(cfg["duration"], cfg["warmup"])


#: Scenarios that support the open-loop offered-load scenarios (gRPC is excluded
#: because its tonic/HTTP-2 client paces itself internally).
LOADED_LATENCY_SCENARIOS: Tuple[str, ...] = ("echo", "http1")

#: Default per-connection queue capacity (``--in-flight``) to provision for the
#: open-loop echo scenarios, so the transport queue is not the limiter below
#: saturation (HTTP/1.1 is always pinned to 1). Size by Little's law:
#: ``in_flight >= target_rps * expected_latency`` per connection.
DEFAULT_OPEN_LOOP_IN_FLIGHT: int = 64


def _open_loop_coords(
    vcpu: int,
    scenario: str,
    rates: Sequence[int],
    connection_mult: int,
    payload: int,
    in_flight: int,
    transports: Optional[Iterable[str]],
) -> List[Coordinate]:
    """Shared expansion for the two offered-load scenarios: one coordinate per
    (transport path x rate) at a fixed connection tier, carrying ``target_rps``.

    ``transports`` filters by transport-path *label* or *transport* name; ``None``
    keeps every path for the scenario. HTTP/1.1 pins ``in_flight`` to 1.
    """
    if vcpu <= 0:
        raise ValueError("vcpu must be a positive integer")
    if scenario not in LOADED_LATENCY_SCENARIOS:
        raise ValueError(
            f"scenario {scenario!r} does not support offered-load runs; "
            f"expected one of {LOADED_LATENCY_SCENARIOS}"
        )
    if any(r <= 0 for r in rates):
        raise ValueError("target rates must be positive integers")

    cap = 1 if scenario == "http1" else in_flight
    keep = set(transports) if transports is not None else None
    coords: List[Coordinate] = []
    for path in paths_for(scenario):
        if keep is not None and path.label not in keep and path.transport not in keep:
            continue
        for rate in rates:
            coords.append(
                Coordinate(
                    scenario=scenario,
                    path_label=path.label,
                    mode=path.mode,
                    transport=path.transport,
                    connection_mult=connection_mult,
                    connections=connection_mult * vcpu,
                    threads=vcpu,
                    in_flight=cap,
                    payload=payload,
                    ring_max_msg=_ring_max_msg_for(scenario, path.transport, payload),
                    target_rps=rate,
                )
            )
    return coords


def expand_loaded_latency(
    vcpu: int,
    scenario: str,
    rates: Sequence[int],
    connection_mult: int = 1,
    payload: int = 64,
    in_flight: int = DEFAULT_OPEN_LOOP_IN_FLIGHT,
    transports: Optional[Iterable[str]] = None,
) -> List[Coordinate]:
    """Loaded tail-latency sweep: each transport path run across several
    sub-saturation ``rates`` at a fixed connection tier, for ``echo``/``http1``.
    """
    return _open_loop_coords(
        vcpu, scenario, rates, connection_mult, payload, in_flight, transports
    )


def expand_matched_throughput(
    vcpu: int,
    scenario: str,
    rate: int,
    connection_mult: int = 1,
    payload: int = 64,
    in_flight: int = DEFAULT_OPEN_LOOP_IN_FLIGHT,
    transports: Optional[Iterable[str]] = None,
) -> List[Coordinate]:
    """Matched-throughput comparison: every transport path run at one shared
    ``rate`` so CPU cost is compared at identical delivered load.
    """
    return _open_loop_coords(
        vcpu, scenario, [rate], connection_mult, payload, in_flight, transports
    )


def dedupe(coords: Sequence["Coordinate"]) -> List["Coordinate"]:
    """Drop duplicate coordinates (e.g. from repeated CLI filters), keep order."""
    seen = set()
    out: List[Coordinate] = []
    for c in coords:
        if c in seen:
            continue
        seen.add(c)
        out.append(c)
    return out
