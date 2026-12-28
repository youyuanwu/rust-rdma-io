# Native credit ring (tag 5)

[Protocol index and token layout](README.md#shared-ring-encoding) |
[Stream](../../rdma-io/src/v3/stream/credit.rs) |
[Driver](../../rdma-io/src/v3/stream/credit/driver.rs) |
[Sender](../../rdma-io/src/v3/stream/ring/credit.rs) |
[Peer tests](../../rdma-io-tests/tests/safe_api_tests/rings.rs)

Each direction has a byte ring and a record window. **One credit means
one record, not one byte or one local work request completion.** The
receiver returns capacity by message. Normal data transfer uses no READs.

## Setup and resources

Agree on windows out of band: A's `send_window` must equal B's
`recv_window`, and conversely. Each window must be positive and no larger
than its target ring capacity (1 byte to 1 MiB). Capacities may differ.
The token does not detect mismatched window settings.

Each peer registers a payload ring, a separate eight-byte control region,
a send pool with `send_window` slots, the setup token receive and a pool
of one-byte notification receives. `max_message_size` is 1 to 65,535
bytes. Default payload and send storage are each 128 KiB (32 send slots
of 4 KiB). The connector needs an outbound READ for shutdown.

| Per-QP reservation | Formula | Default |
|---|---|---:|
| Send entries | `max(16, send_window + 1)` | 33 |
| Receive entries | `1 + recv_window + send_window + 2` | 67 |

The extra send is for a credit return. Receives cover one token, incoming
records, credits for the opposite direction, FIN and DRAINED. Prepost
the token and notification receives before establishment. Exchange and
validate the 32-byte plain SEND tokens afterward.

The header is `05 00 00 00`; all three reserved bytes must be zero.
Reject other tags, including older credit formats. Example token for
131,072 bytes, payload key `0xddccbbaa`, control key `0x44332211`:

```text
05 00 00 00  01 02 03 04 05 06 07 08  00 00 02 00  aa bb cc dd
10 12 13 14 15 16 17 18  11 22 33 44
```

## Data and credit exchange

| Operation | Immediate value | Payload |
|---|---|---|
| WRITE_WITH_IMM | Byte offset | Data, or zero bytes for wrap padding |
| SEND_WITH_IMM | Cumulative released records modulo `2^32` | Zero bytes |
| Plain SEND | None | `01` FIN or `02` DRAINED |

**Sender:** start with zero used bytes and all credits available. Keep
an ordered ledger of posted spans. Require a free local send slot, a
credit and enough remote bytes. The full ring is usable because the
ledger distinguishes empty from full. If the chosen prefix crosses the
end, post padding and then data only if both spans fit and two credits
remain. Otherwise send a prefix ending at the boundary. Charge each
accepted WRITE separately. If only padding posts, retain its charge and
retry data at offset zero.

**Receiver:** repost ordinary receives before applying their events.
Validate offsets and lengths in order. Release only a contiguous prefix
of fully consumed or discarded records whose receives were replaced.
Padding has no application bytes but waits behind earlier data. A partial
read returns no credit. While the peer can still write, send the latest
cumulative count when it changes; at most one credit SEND is outstanding.

**Applying credits:** repost the credit receive before spending the
advance. Compute `delta = (count - last_count) mod 2^32`. Reject a delta
larger than the outstanding record count. Retire exactly that many oldest
spans, returning both their bytes and credits. A repeated count releases
nothing; senders should not emit empty advances.

For example, take an empty 16-byte ring with head and tail at 12, two
available credits and a previous cumulative count of two:

```text
A                                            B
WRITE offset=12 len=0 ---------------------> skip 4 bytes; repost
WRITE offset=0  len=6 ---------------------> queue 6 bytes; repost
                                             consume the 6 bytes
release 2 spans       <--------------------- SEND_WITH_IMM count=4
```

The advance is `4 - 2 = 2` records. They free ten bytes, not six.

## Shutdown and errors

Seal writes, collect accepted WRITEs and send FIN without waiting for
all credits back. Continue returning credits for incoming data until
peer FIN. A credit can legally follow its sender's FIN; a WRITE cannot.

```text
Connector                                    Acceptor
FIN 01             ------------------------> stop issuing new credits
stop new credits   <------------------------ FIN 01
               both finish outstanding credit SENDs
DRAINED 02         ------------------------> collect peer DRAINED
collect DRAINED    <------------------------ DRAINED 02
                                             store READY at byte 4
READ control[4..8] ------------------------> wait for 0xffffffff
disconnect         ------------------------> retire
```

Either side may send DRAINED first. Each must complete its own FIN,
receive peer FIN and finish credit sends before sending DRAINED. Both
must complete local DRAINED and receive peer DRAINED before the READY
barrier. Control bytes `0..4` stay zero. Reject unearned credits, credit
payloads, invalid marker order, writes after FIN and early disconnect.
Keep the driver running until retirement, not just local FIN completion.
