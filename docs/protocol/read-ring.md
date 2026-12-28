# Native read ring (tag 8)

[Protocol index and token layout](README.md#shared-ring-encoding) |
[Stream](../../rdma-io/src/v3/stream/read.rs) |
[Driver](../../rdma-io/src/v3/stream/read/driver.rs) |
[Sender](../../rdma-io/src/v3/stream/ring/read.rs) |
[Receiver](../../rdma-io/src/v3/stream/ring/receive.rs) |
[Peer tests](../../rdma-io-tests/tests/safe_api_tests/rings.rs)

The sender WRITEs payloads and READs only peer control words. The peer
can **repost a receive without releasing the payload**. Treat the two
resources independently. There are no credit SENDs.

## Setup and resources

Both endpoints need outbound READ capacity and matching native byte
order. Prepost one 32-byte token receive followed by `W_local + 1`
one-byte notification receives before connection establishment. The extra
receive is for FIN. Publish the grants after establishment, exchange
plain SEND tokens and validate them before issuing data operations.

| Setting | Constraint | Default |
|---|---|---:|
| Local send pipeline `S` | At least 3; reserve `S + 1` send entries | 43 (44 entries) |
| Advertised `recv_pipeline` (`W_local`) | 3 to 65,535; reserve `W_local + 2` receive entries | 128 (130 entries) |
| Payload capacity `C` | 2 bytes to 1 MiB | 131,072 |
| Maximum data WRITE | 1 to 65,535 bytes | 4,096 |
| Extra byte reserve `R` | `0 <= R < C_peer - 1` | 128 |

Sum the reservations per direction for shared CQs. A 1,024-entry receive
CQ fits seven default connections, not eight. Register the local payload
ring, control, eight-byte feedback sample, token buffer and notification
pool. Allocate registered send storage matching the peer's payload capacity.

Token byte 0 is `08`, byte 1 is zero, and `2..4` is `W_local` as a
little-endian `u16`. The two directions may advertise different windows.
Reject tag 6 and other formats, even though the token length is unchanged.
Example for 128 slots and a 128 KiB ring:

```text
08 00 80 00  01 02 03 04 05 06 07 08  00 00 02 00  aa bb cc dd
10 12 13 14 15 16 17 18  11 22 33 44
```

The tag implies a **12-byte** remote-read-only control region:

| Bytes | Native-endian `u32`, initially zero |
|---|---|
| `0..4` | Consumed byte head modulo the local ring capacity |
| `4..8` | Cumulative successful notification replacements modulo `2^32` |
| `8..12` | READY; only the acceptor writes `0xffffffff` |

## Sender: three independent limits

Start with `head = tail = sent = seen_reposted = 0`. Use the **peer's**
capacity `C` and advertised window `W`, not the local receive depth.

```text
used       = (tail + C - head) % C
free       = C - 1 - R - used
debt       = (sent - seen_reposted) mod 2^32
available  = W - debt
```

1. Require local source storage and
   `outstanding_writes + outstanding_read + 3 <= S`. The guard leaves
   room for padding, data and a feedback READ. Local completions release
   only local resources.
2. Choose a nonempty prefix within the WRITE limit. If it crosses the end,
   charge the entire suffix as padding and shorten the prefix if necessary
   to fit the usable ring. Require `padding + length <= free`.
3. Require one notification, or two for padding plus data. Post each
   WRITE_WITH_IMM at the current tail, with that offset as immediate data.
   Append its span and increment `sent` once per accepted WRITE. If padding
   succeeds and data would block, keep the padding charged and retry at
   zero. Padding never counts as application bytes.

## Receiver and feedback

Process notifications in posting order. For each valid data or padding
record, publish one repost increment only after its replacement RECV
succeeds. Never count setup, FIN, flushed work or an unreplaced receive.
Advance the head only over a contiguous prefix of fully consumed or
discarded, reposted spans. Do not release partial records.

```text
Writer                                   Reader
WRITE offset=0 len=64 -----------------> repost, queue unread record
READ control[0..8]    <----------------- head=0,  reposted=1
                                         application reads 64 bytes
READ control[0..8]    <----------------- head=64, reposted=1
```

The first sample restores one notification but no bytes; the second
restores 64 bytes but no notification. These are illustrative samples,
not a requirement to READ after every WRITE. The byte ledger can outgrow
the notification window.

Request one eight-byte READ on pipeline, byte or notification pressure, or after a
successful write when `available <= floor(W / 4)` (32 by default) or
`free < 2 * length`. Keep at most one outstanding. Continue posting from
cached budgets. Retry transient READ rejection through the driver; wake a
blocked writer even if a completed sample is unchanged.

Before applying **either** word, check the current ledger, including
WRITEs accepted since the READ was posted:

- `(reposted - seen_reposted) mod 2^32 <= debt`. From `0xfffffffe`
  with debt three, `1` is legal and `2` is not.
- `new_head < C` and `(new_head + C - head) % C` is zero or the exact
  sum of a prefix of outstanding spans. Reject a head inside a record.

The words may have different ages. Each must be coherent and untorn
across CPU publication and remote reads. Release stores alone do not
prove this provider property. See [publication assumptions](../design/rdma-io-v3/ring-streams.md#head-publication-and-grant-release).

## Shutdown and errors

Seal writes, stop new refreshes and drain accepted WRITEs and the pending
READ. Send one plain byte `01` (FIN) without waiting for all notifications
or bytes back. Continue receiving and publishing feedback for the opposite
direction. After local FIN completion and peer FIN, the acceptor publishes
READY. The connector READs **four bytes at offset 8**, retries zero and
disconnects on `0xffffffff`. There is no DRAINED message. A repost count
of `0xffffffff` is not READY.

Reject invalid samples, wrong completion types, overrun, data after FIN
and premature disconnect. Preserve already accepted data if a subsequent
refresh fails; report the failure rather than replaying that prefix.
