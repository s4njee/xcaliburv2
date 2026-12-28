# xs-blast

A rate-based UDP transport for xs, after the way Aspera FASP, Signiant and UDT fill long, fast links:

- **Encrypt once per chunk.** The byte stream is cut into 64 KiB chunks; each is sealed once with
  AES-256-GCM (aws-lc), its nonce the chunk's number. QUIC seals every 1.2–1.5 KB packet and protects
  every header besides; here the per-byte cost of encryption is the AEAD's alone.
- **Repair by code, not by round trip.** A sealed chunk is cut into fixed-size symbols, which are
  RaptorQ's (RFC 6330) systematic source symbols: with no loss the receiver reassembles them and no
  coding runs at all. Repair symbols go out ahead (as many as the measured loss calls for) and on
  request (the receiver names chunks still incomplete). Any K of a chunk's symbols, source or repair,
  rebuild it, so a lost packet costs one more symbol, never a retransmission of that packet, and the
  sender never waits on a round trip before moving on.
- **Send at a rate.** One pacing thread sends at a rate R, in batches: `sendmmsg` on Linux,
  so that 32 datagrams are one system call. The receiver reports every few
  milliseconds: chunks delivered in order, packet loss (from a per-packet sequence number), the
  sender's timestamp echoed for the round trip, and incomplete chunks. R grows 5% a report while loss
  and queueing delay stay under their targets, and falls 10% when either is over; nothing waits on a
  congestion window, so a 100 ms round trip costs no throughput once R is found.
- **Flow control.** The sender keeps at most a window of chunks beyond what the receiver has
  delivered (default 1024, 64 MiB), so a slow receiver slows the sender rather than dropping data.

```sh
cargo build -p xs-blast --release
export XS_BLAST_KEY=$(openssl rand -hex 32)          # the same 32-byte key on both ends, for now
xs-blast recv --bind 0.0.0.0:47100 > out.bin          # on the receiver
xs-blast send --to RECEIVER:47100 < in.bin            # on the sender; --rate/--max-rate in Mb/s
```

Either end gives up after 30 seconds without a word from the other (`--timeout SECONDS`); `recv` waits
for a sender as long as it takes.

## From Rust

The program is a thin layer over the library. `Sender` is a `Write`, `Receiver` a `Read`, and
`SendOptions` sets the rate to start at and the highest one:

```rust
let mut sender = xs_blast::Sender::connect(to, &key, SendOptions { rate_mbps: 500.0, max_rate_mbps: 500.0, ..Default::default() })?;
std::io::copy(&mut file, &mut sender)?;
sender.finish()?; // the receiver holds every byte
```

`cargo doc -p xs-blast --open` says what a caller can rely on.

## Status

Measured against TCP (ssh) and QUIC (xs-helper over iroh) with `compare.sh`; xxbackup
sends large objects with it (`ssh+udp://`). The key is given out of band; joined to xs-helper it would come from the iroh connection,
which already authenticates both ends. Not yet: xs's own framing over it (it carries one byte
stream), several senders, fairness against other traffic beyond backing off on loss and delay.

## On the wire

Both ends must be of the same version: the format changed on 2026-12-25 and may change again.

Every datagram starts with `XB`, a type and a flags byte, then the stream's random id (u64). The one flag
is 1 in a FEEDBACK: the receiver has everything and knows the stream has ended, so the sender may leave. Numbers are
little-endian. All but DATA end in an HMAC-SHA256 tag (32 bytes) over the rest of the datagram.

| Type | From | Carries |
|---|---|---|
| 3 OPEN | sender | nothing; repeated until ACCEPT |
| 4 ACCEPT | receiver | the receiver's random number (u64) |
| 5 STATE | sender | send time in µs (u32), chunks sent so far (u64), chunks in the stream or all ones (u64) |
| 1 DATA | sender | datagram number (u64), send time (u32), chunk number (u64), the sealed chunk's length (u32), symbol id (u32), the symbol |
| 2 FEEDBACK | receiver | next chunk needed in order (u64), datagrams expected and received (u64 each), the latest send time seen (u32) and how long it was held (u32), then up to 64 incomplete chunks (count u16; chunk u64, symbols needed u16) |

OPEN and ACCEPT are tagged with a key made from the shared key alone. Everything after them uses keys made
(HKDF-SHA256) from the shared key, the stream's id and the receiver's number. So two streams never
use one encryption key, although the nonces are chunk numbers, and a recorded stream sent to another
receiver is refused. DATA has no tag of its own: the chunk it belongs to has one, and a chunk that
does not match it ends the stream with an error.

STATE goes out every 50 ms, every 10 ms until the first report and every 2 ms once all has been sent. It
lets the receiver ask for chunks of which nothing arrived, and shows that a quiet sender is still
there. A receiver that has everything answers until the sender has been silent for 100 ms.
