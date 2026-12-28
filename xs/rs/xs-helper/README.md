# xs-helper

The user's guide is [docs/transports.md](../../docs/transports.md); this page is the helper's own notes.

Carries an xs transfer over [iroh](https://iroh.computer) in place of ssh. iroh dials a peer by its
public key: it starts through a relay, punches a direct UDP path through both NATs when it can, and runs
QUIC (TLS 1.3) over whichever path it has. To xs the helper is just another remote shell, so xs-rs and
the C++ xs work with it unchanged.

```sh
cargo build -p xs-helper --release          # not in the workspace's default members: iroh is large

xs-helper id                                # this machine's ID; the key is kept in ~/.config/xs-helper/secret.key
xs-helper listen --allow ID_OF_SENDER       # on the receiver: runs `xs-rs --server` (or --program PATH) per transfer
xs-rs -a SRC/ iroh:ID_OF_RECEIVER/DST/      # on the sender (or iroh:ID/SRC/ DST/ to pull); iroh:ID:/abs/path too
xs -a -e 'xs-helper connect' SRC/ ID_OF_RECEIVER:DST/     # the same with the C++ xs, as a remote shell
```

`XS_HELPER_VERBOSE=1` on the connecting side prints the path whenever it changes (relay, then direct).
Without it, the helper says once when a copy is still on a relay after five seconds, unless
`XS_HELPER_QUIET=1` (which xs sets for `-q`); see [When iroh is slow](../../docs/transports.md#when-iroh-is-slow).

## Security

The listener accepts only the IDs it is given with `--allow` (or any with `--allow-any`), and runs only
its own `--program`, with `--server` and xs's `--chown=` as the only arguments; it ignores the program
the client names. Keys are 32-byte ed25519 secrets, mode 0600. A web front end that pairs two people
would pass each side the other's ID, which is all either side needs; both IDs are public keys, so no
relay or signaling server can stand in for either side.

## What it does today, and what is next

- One QUIC bidirectional stream carries xs's protocol, exactly as ssh's channel would; a second,
  one-way stream carries the server's stderr and exit status. The client closes the connection after it
  has read both, so no data in flight is lost.
- First runs (2026-10-22, both ends on one busy Mac, the C++ xs e51c1df as client and server): a 94 MB
  project tree copied correctly in 4 s; the path started on n0's relay (205 ms round trip) and moved to a
  direct path within the first second. A 1 GiB random file went at 34–37 MB/s with the Mac's CPUs 87%
  busy with other work, so that is not yet a measurement of the helper.
- Next: measure on two idle Linux hosts on a gigabit LAN against ssh (raw throughput and a
  many-small-files tree); then give xs-rs an in-process iroh transport with one QUIC stream per worker,
  so reading, compression, encryption and writing all run in parallel over one connection.
