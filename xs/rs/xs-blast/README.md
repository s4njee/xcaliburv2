# xs-blast

A rate-based UDP transport for xs, after the way Aspera FASP, Signiant and UDT fill long, fast links:

- **Encrypt once per chunk.** The byte stream is cut into 64 KiB chunks; each is sealed once with
  AES-256-GCM (ring), its nonce the chunk's number. QUIC seals every 1.2–1.5 KB packet and protects
  every header besides; here the per-byte cost of encryption is the AEAD's alone.
- **Repair by code, not by round trip.** A sealed chunk is cut into fixed-size symbols, which are
  RaptorQ's (RFC 6330) systematic source symbols: with no loss the receiver reassembles them and no
  coding runs at all. Repair symbols go out ahead (as many as the measured loss calls for) and on
  request (the receiver names chunks still incomplete). Any K of a chunk's symbols, source or repair,
  rebuild it, so a lost packet costs one more symbol, never a retransmission of that packet, and the
  sender never waits on a round trip before moving on.
- **Send at a rate.** One pacing thread sends at a rate R, in batches: `sendmmsg` with UDP segmentation
  (GSO) on Linux, so 64 equal-sized datagrams are one system call. The receiver reports every few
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

## Status

A prototype, to measure against TCP (ssh) and QUIC (xs-helper over iroh) on clean and lossy, short
and long paths. The key is given out of band (`XS_BLAST_KEY`); joined to xs-helper it would come from
the iroh connection, which already authenticates both ends. Not yet: xs's own framing over it (it
carries one byte stream), several senders, fairness against other traffic beyond backing off on
loss and delay.

## On the wire

Every datagram starts with `XB`, a type and a flags byte, then the session id (u32). DATA adds the
packet's sequence number (u64), the send time in µs (u32), the chunk number (u64), the sealed
chunk's length (u32) and the symbol's id (u32), then the symbol. FEEDBACK (receiver to sender) carries
the next chunk the receiver needs in order, the highest packet sequence it has seen and how many
packets it received, the latest timestamp it saw (echoed with the time it held it), and up to 64
incomplete chunks with how many symbols each still needs. DONE (sender) says the stream ended and how
many chunks it had; the receiver answers with a last FEEDBACK past it, and both stop.
