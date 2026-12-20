# Echo scenario (`stream-echo` / `echo`)

Use `--mode stream-echo` with `send-recv`, `read-ring` or `credit-ring` for
[v3 RDMA streams](../../../tests/e2e/README.md#v3-stream-benchmarks).
Use `--mode echo --transport tcp` for the kernel baseline. Both echo bytes
without TLS, gRPC or HTTP framing.

`--in-flight N` bounds outstanding fixed-size requests per connection.
A response counts only after reading the full payload. `--target-rps` sets
an optional total offered rate split evenly across connections. Latency then
starts at the scheduled issue time, not when the first write succeeds.

Historical RDMA `echo` measured individual v1 messages, not byte streams.
Do not combine those measurements with current results. `echo-busy` and
`echo-park` used the
[retired v1 pinned pools](../../design/rdma-read-ring-busy-poll.md).

## References

- **Strategy / methodology / metrics**: [../strategy.md](../strategy.md) ·
  [../methodology.md](../methodology.md) · [../metrics.md](../metrics.md)
- **Design** (stack, request/response pipeline, poll loops, metrics, diagrams):
  [../../design/EchoBenchmark.md](../../design/EchoBenchmark.md)
- **How to run**: the `rdma-io-benchmarking` skill and `docs/Benchmark.md` in the
  `rdma-io-bench` repo.
- **Measured results**: see each environment's index, e.g.
  [azure-mana-rocev2](../azure-mana-rocev2/README.md).
- **Other scenarios**: [gRPC](grpc.md) · [HTTP/1.1](h1.md)
