# Fixed-workload benchmark procedure

> Historical commands for the original runner, not the current checkout.
> Use [net-bench](https://github.com/youyuanwu/net-bench) for new measurements.

Use the [benchmark CLI](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md) with `--profile fixed`
to collect the [cross-host grid](scenario-matrix.md) and produce
[Table A and Table B](results-template.md). This is not a peak search.

## Prerequisites

Prepare two Linux RDMA hosts (`vm1` server, `vm2` client) and the
[Ansible inventory](../../tests/e2e/README.md#remote--hardware-hosts).
See the [Azure guide](../../tests/e2e/azure/README.md) for hardware hosts.
Use the same release binaries, certificates and runtime settings on both.

```sh
just deploy-bench
just bench collect --profile fixed --dry-run --vcpu 8
just bench collect --profile fixed
```

`--vcpu` is for offline previews. The live grid uses the smaller host CPU
count for threads and connection multiples. Use comparable hosts and keep
duration and warmup constant (defaults 10 s and 3 s).

## Run a subset

```sh
just bench collect --profile fixed --scenario grpc --payload 8192 \
    --connections-mult 1,2 --in-flight 1,64 --transport read-ring,tcp
```

The full grid uses 1×, 2× and 4× vCPU connections, depths 1, 64 and 512
for echo and gRPC, depth one for HTTP/1.1, and 64 B and 8 KiB payloads.
Each cell uses one native SharedFd or TCP measurement. Missing cells are
`n/a`, not zero. The fixed profile does not add rsocket or busy-poll.

The runner supplies both peers with the same transport and queue settings.
At 8 KiB the ring message limit is 8,192 B for echo and 9,216 B for
framed gRPC/HTTP. The normal ring default is 4,096 B. Do not blindly
increase the limit: 9,216 B already leaves just seven slots in 64 KiB.
Read-ring's automatic pipeline is `max(16, 2 * in_flight)`. With 32
connections at depth 512, a shared receive CQ needs 32,832 entries.
Check `max_cqe` first and record unsupported points rather than silently
switching modes. Credit-ring uses a maximum window of seven.

## Launchers (pluggable)

Fixed collection defaults to SSH on hardware and Ansible with the bundled
QEMU inventory. For Ansible diagnostics pass
`--runner ansible --save-logs --rust-log rdma_io=debug`. To isolate one
failed coordinate, use `just bench run` with its exact `--mode`,
`--transport`, `--threads`, `--connections`, `--in-flight`, `--payload`,
`--duration` and `--warmup`. Ansible also remains available directly via
the [benchmark playbook](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/e2e/playbooks/bench_run.yml).

## Reboot cadence

Reboots require explicit CLI opt-in on each invocation. On dedicated test
hosts, `--reboot sweep` reboots the pair when entering a different RDMA
scenario or transport after the first sample, not when alternating payloads.
A timeout after repeated connection churn
is not proof of a transport regression. Inspect the logs and reproduce
the point on a fresh NIC before drawing conclusions. See the
[methodology](../bench/methodology.md).

## Offered-load runs (open-loop)

```sh
just bench collect --profile fixed --scenario echo --payload 64 \
    --connections-mult 1 --in-flight 64 --rate 50000,100000,200000
just bench collect --profile fixed --scenario http1 --payload 8192 --rate 10000
```

One target rate produces a matched-throughput comparison. Multiple rates
produce a loaded-latency sweep. Rates are totals per client, split across
connections. Select exactly one scenario (echo or HTTP/1.1), a single
connection tier and a single queue depth. Echo defaults to a capacity of
64; provision at least per-connection rate × expected latency in seconds.
HTTP/1.1 always uses one outstanding request. Reports flag achieved rates
more than 5% below target as **unsustained** and more than 5% above as
**above target**. Matched-throughput tables show `n/a` for CPU/op and
cores on those rows. JSON and CSV retain the original measurements.

## Where results land

The command prints a unique collection directory containing the plan,
environment, validated samples, CSV and Markdown. A failed sample stops
the collection. Fix the problem and `just bench collect --resume <directory>`
to continue, or select a supported subset in a new run. `just bench report
<directory>` regenerates the tables without contacting the hosts. Keep
the JSON local and publish curated results with hardware and build provenance.
