# Echo scenario (`stream-echo` / `echo`)

Use `--mode stream-echo` with `send-recv`, `read-ring` or `credit-ring` for
[v3 RDMA streams](../../../tests/e2e/README.md#v3-stream-benchmarks).
The [historical two-host sweep](https://github.com/youyuanwu/rust-rdma-io/blob/a90e8dfdb736e3ffe2620202bc7a1f02f21c03bf/tests/benchv3/README.md#collections)
compared native shared FD and [rsocket](../../design/rsocket/README.md)
blocking against busy-poll on each transport. Use `--mode echo --transport tcp`
for the single kernel baseline. All paths echo bytes without TLS, gRPC or HTTP framing.

`--in-flight N` bounds outstanding fixed-size requests per connection.
A response counts only after reading the full payload. `--target-rps` sets
an optional total offered rate split evenly across connections. Latency then
starts at the scheduled issue time, not when the first write succeeds.

Historical RDMA `echo` measured individual v1 messages, not byte streams.
Do not combine those measurements with current results. `echo-busy` and
`echo-park` used the
[retired v1 pinned pools](../../archive/v1/design/rdma-read-ring-busy-poll.md).

## References

- **Strategy / methodology / metrics**: [../strategy.md](../strategy.md) ·
  [../methodology.md](../methodology.md) · [../metrics.md](../metrics.md)
- **Design:** [v3 streams](../../design/rdma-transport-comparison.md) and
  [historical v1 echo](../../archive/v1/design/EchoBenchmark.md).
- **How to run:** [net-bench](https://github.com/youyuanwu/net-bench) for local RXE or two hosts.
- **Measured results:** [local RXE](../local-rxe-streams.md) and
  [Azure MANA](../azure-mana-rocev2-small/README.md).
- **Other scenarios**: [gRPC](grpc.md) · [HTTP/1.1](h1.md)
