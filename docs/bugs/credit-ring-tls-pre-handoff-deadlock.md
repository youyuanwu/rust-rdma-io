# Credit-ring: HTTP/2 and TLS can deadlock before stream handoff

**Historical. Reproduced on RXE with the retired credit ring.** Both endpoints can block
writing final HTTP/2 or TLS bytes while neither reads. Neither reaches
RDMA write shutdown or releases its adapter to the caller's supervisor
(the *handoff*). The QPs and protocol progress tasks are still running.

This is separate from [#99](https://github.com/youyuanwu/rust-rdma-io/issues/99),
where disconnect can interrupt outstanding peer operations. The proposed
[stream shutdown protocol](../design/rdma-io-v3/stream-shutdown.md) cannot
resolve a stall that happens before either side sends FIN. A deadline can
abort the connection, but that is not a graceful close.

## Reproduction

A temporary probe on `950e143` used independent RXE drivers, the
[Tokio stream adapter](../../rdma-io-tonic/src/stream.rs), `h2` 0.4.21,
`tokio-openssl` 0.6.5 and OpenSSL 3.0.13. It tracked writes, reads,
underlying shutdown calls and adapter drops. It allowed draining after
handoff instead of immediately disconnecting the QP. The stalls below
occurred **before** that behavior could take effect.

1. Connect both endpoints with a 65,536-byte credit ring, 1,500-byte
   maximum message and matching send/receive windows. Drive both ring
   progress futures and both RDMA drivers throughout.
2. Complete TLS setup and one HTTP/2 request and response. Vary the request
   body to place the client's encrypted shutdown traffic at the ring end.
   Drop the last client request handle while the server is idle. Keep
   polling both HTTP/2 connections.
3. Record the client's ring position before close. In this probe the
   encrypted GOAWAY used 39 bytes and `close_notify` used 24. Target
   **63, 62 and 55 bytes remaining**. Use the observed wire lengths, not
   fixed body sizes, when reproducing with a different TLS or HTTP stack.

| Request body (bytes) | Bytes to ring end | 1 credit | 2 credits | 7 credits |
|---:|---:|---|---|---|
| 64,580 | 63 | Passed | Passed | Passed |
| 64,581 | 62 | Stalled | Passed | Passed |
| 64,588 | 55 | Stalled | Passed | Passed |

Each cell had the same outcome in dedicated FD, shared FD and busy-poll
modes. All 27 runs completed setup without read-ahead. The six stalls
were observed before diagnostic intervention. A separate one-credit,
16-byte-message probe also stalled during setup; it needed assisted setup
to isolate shutdown and is not included in the table.

## Why one byte matters

With 62 bytes remaining, the server reads the client's 39-byte GOAWAY and
returns its credit. The [credit window](https://github.com/youyuanwu/rust-rdma-io/blob/6473a706b26bea9cc42048d6a9bc7fbc9b10f920/rdma-io/src/v3/stream/ring/credit.rs)
can now fit only 23 bytes of the client's 24-byte TLS alert before wrap.
The server spends its own credit on its 39-byte GOAWAY.

| Endpoint | Unread by peer | Blocked write |
|---|---|---|
| Client | First 23 bytes of `close_notify` | Last byte of `close_notify` |
| Server | GOAWAY | All 24 bytes of `close_notify` |

Both HTTP/2 connections are driving writes rather than reads. Reposting a
doorbell does not release a [receive record](../../rdma-io/src/v3/stream/ring/receive.rs);
the reader must consume it before [credit return](https://github.com/youyuanwu/rust-rdma-io/blob/6473a706b26bea9cc42048d6a9bc7fbc9b10f920/rdma-io/src/v3/stream/credit/driver.rs).
Free ring bytes alone are insufficient. Five forced wakeups did not move
either endpoint. Bounded, lossless read-ahead during blocked writes
(128 bytes per endpoint in the probe) allowed both sides to finish.

## Scope and follow-up

- **Credit-ring:** two credits avoided these particular stalls. Neither
  two credits nor a 128-byte buffer is a proven general bound.
- **Read-ring:** this trace has not been reproduced. The sender now
  [bounds outstanding notifications](../design/rdma-io-v3/ring-streams.md#read-ring-fast-path)
  independently of unread bytes. Reposting returns notifications, but byte
  pressure still requires consumption. This is not the [historical doorbell stall](../archive/v1/bugs/read-ring-concurrent-stream-deadlock.md).
- **SEND/RECV:** this trace has not been reproduced. Exhausting posted
  receives can cause RNR retries on RXE or a connection error on SIW.

Test the other transports under equivalent pressure before choosing a
mitigation. Compare supported window limits with bounded adapter read-ahead.
Any read-ahead must preserve byte order and unread bytes for the current
owner. No change to buffering, default windows or the shutdown wire protocol
is selected here.
