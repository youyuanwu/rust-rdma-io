# Benchmark CLI

Use `just bench run`, `just bench collect` and `just bench report` from
the repository root, or `python3 tests/benchv3/cli.py` with the same
subcommands. Python 3.10+ and Ansible are required for remote execution.
Deploy the release binaries and certificates first; see the
[Azure guide](../e2e/azure/README.md) or [QEMU setup](../e2e/README.md).

## Single runs and Ansible debugging

```sh
just bench run --mode rh2 --transport read-ring --connections 4 --in-flight 8
just bench run --runner ansible --mode stream-echo --transport rsocket \
    --rust-log rdma_io=debug,rdma_io_bench=trace --save-logs
just bench run --runner ssh --mode tcp1
```

`run` defaults to **Ansible** with one thread, connection and outstanding
request, 64 B, 5 s warmup and 10 s measurement. It uses `rh2` and
`send-recv` unless specified. For interactive diagnostics use `--rust-log`
with Ansible and `--save-logs` to retain the endpoint logs. The
[playbook](../e2e/playbooks/bench_run.yml) can also be run directly with
`ansible-playbook -vvv` and `-e bench_...` variables.

| Workload | RDMA `--mode` | TCP `--mode` |
|---|---|---|
| Byte-stream echo | `stream-echo` | `echo` |
| gRPC/TLS | `rh2` | `tcp` |
| HTTP/1.1/TLS | `rh1` | `tcp1` |

TCP modes select `tcp` automatically. Native transports are `send-recv`,
`read-ring` and `credit-ring`. Use `--completion-mode fd` to override
their `shared-fd` benchmark default. Rsocket uses `blocking`. Both
rsocket and `busy-poll` are echo-only. `--target-rps` paces a single
echo or HTTP/1.1 run. HTTP/1.1 always has depth one.

## Collections

```sh
just bench collect --dry-run --vcpu 1 --profile full
just bench collect --profile smoke --runner ansible --save-logs
just bench collect --profile full
just bench collect --profile full --sampling exhaustive
just bench collect --comparison fd-compare --scenario grpc --connections 1,8
just bench collect --profile fixed --scenario echo --payload 64 --rate 10000,20000
```

`--dry-run --vcpu N` needs no inventory or VM access. Without `--vcpu`,
remote previews discover the actual hosts. Workers default to the smaller
logical CPU count. A preview does **not** check device limits.

| Profile | Default coverage |
|---|---|
| `smoke` | One 3 s measurement after 1 s warmup. 64 B, one connection at depth one; read-ring, echo rsocket and TCP. |
| `standard` | Default. 64 B and 8 KiB; up to 4× workers in connections (16× for HTTP/1.1). |
| `full` | Up to 8× workers (64× for HTTP/1.1), with deeper queues. |
| `fixed` | [Fixed cross-host grid](../../docs/benchv3/run-procedure.md), one sample per cell, no peak search. |

Regular `standard` and `full` sweeps use a 3 s warmup and a 10 s window.
They compare native SharedFd and TCP for all scenarios. Echo adds rsocket
blocking and busy-poll on all four RDMA paths. Select a single mode with
`--completion-mode`. TCP runs once per load per repeat, never per RDMA mode.
Use comma-separated `--scenario`, `--transport`, `--connections`, `--threads`,
`--in-flight` and `--payload` filters. `--config` reads a YAML settings
mapping (PyYAML; keys include `scenarios`, `transports`, `kind` and `in_flight`).
CLI flags override the file.

### Sampling

- **Two-stage** is the regular peak-search default. Measure each point
  once. Keep the two fastest loads per scenario, payload, transport and
  completion mode, breaking ties in plan order. Also confirm each selected
  RDMA load's TCP control, matching workers, connections and depth. Run
  the selected points twice more (`--repeats 3` includes discovery).
  The report ranks confirmed median throughput and uses independent
  per-metric medians at those loads. The fixed CPU board uses pass one.
  Discovery noise can miss peaks. For a single worker, the full profile
  has 560 discovery points and at most 808 measurements.
- **Exhaustive** repeats every point (1,680 full samples for one worker)
  and reports peak samples. Use `--per-load` for medians instead. Smoke,
  single-repeat, per-load and fixed runs default to exhaustive sampling.
- **`--comparison fd-compare`** is a separate exhaustive comparison.
  It pairs dedicated FD with SharedFd on each native load and reports
  median throughput and CPU/op changes relative to FD. No TCP, rsocket,
  busy-poll or explicit completion override. The one-worker full grid
  has 1,620 samples before device limits.

### Runners and recovery

Regular hardware collections default to **SSH**. FD comparisons and the
[bundled QEMU inventory](../e2e/inventory_local.py) default to **Ansible**.
Override either with `--runner`. The `just` recipe uses `build/inventory.json`;
the Python CLI defaults to the QEMU inventory. Set `ANSIBLE_INVENTORY` or
`--inventory` to override it. QEMU playbooks use the bundled
[Ansible configuration](../e2e/ansible.cfg) unless `ANSIBLE_CONFIG` is set.
Ansible discovers both hosts and handles requested reboots for either runner.

The SSH runner resolves `vm1` and `vm2` using `ansible-inventory` once,
then runs fresh processes with bounded SSH sessions. It needs `ansible_host`,
noninteractive OpenSSH, Python 3.10+, Linux 5.3+ with `pidfd_open`, `~/bin`
binaries and `~/certs` on both hosts. Each supervisor stops its child on
SSH control-pipe EOF. SSH honors `ansible_user`, `ansible_port`, `ansible_ssh_private_key_file`
and `ansible_ssh_common_args`. Use Ansible for connection plugins and
other inventory settings. Both runners use `vm1`'s private `rdma_ip` if set.

Each remote endpoint needs `--min-available-mb` (default 256) free before
launch. `--settle` pauses between measurements. Reboots default to `never`.
Only an explicit CLI flag can enable them, including on resume: `--reboot
sweep` at RDMA sweep boundaries or `--reboot each` between samples.
YAML alone cannot enable reboots. Use only on dedicated test hosts.

## Local RXE stream comparison

```sh
just bench run --local --device rxe0 --transport send-recv,rsocket \
    --completion-mode default,busy-poll --connections 1,4 --in-flight 1,4
just bench run --local --transport read-ring --baseline build/bench/local-rxe/PREVIOUS
```

Local runs build the release benchmark and pin the two endpoints to
different physical cores. They require an active RXE link with one global
IPv4 address, `rdma`, `ip` and `taskset`. No Ansible or certificates are
needed. Defaults: read-ring, one worker, one connection, depth four, 64 B,
3 repeats, 2 s warmup and 5 s measurement. `default` means `shared-fd`
for native streams and `blocking` for rsocket. `--dry-run` skips building
and probing. Baselines must have matching hardware and points. RXE counters
are link-wide; record private library overrides separately. Check the
[rsocket shutdown caveat](../../docs/design/rsocket/README.md#connection-scaling-and-blocking-overhead).

## Results

Every invocation stores a separate `build/bench/<environment>/<UTC timestamp>/`
archive (override the root with `--output`). `plan.json` records points,
settings, command and build revision (`--commit` for a different deployed
revision). `environment.json` records hardware. `results/00000-1.json`
means point zero, repeat one. A failed endpoint, invalid metadata, request
errors or an empty measurement stops the run. Failed attempts stay under
`failures/`, not in the tables. Optional logs are under `logs/<sample>/`.

```sh
just bench collect --resume latest
just bench report build/bench/ENVIRONMENT/TIMESTAMP
```

Use `--resume <directory>` for a specific remote collection. Repeat
non-default reboot and revision overrides. The plan, hardware and revision
must still match. Validated measurements are reused and the shortlist
is reconstructed from the first pass. `status.json` records the final
selection. `summary.csv` retains all samples, including discovery-only
rows. `report.md` contains the relevant comparison tables.

This replaces `run-bench`, `bench-local`, `bench-collect`, `bench-report`,
the matrix recipes and the old shell and fixed-grid launchers. The CLI
no longer produces flat filenames or HTML charts. Published historical
examples refer to the tools at their recorded revisions.

Run the offline tests with `python3 -m unittest discover -s tests/benchv3/tests`.
