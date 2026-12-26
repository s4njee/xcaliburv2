# Rust transport security

## Security

`xs-rs` uses OpenSSH for `host:path` and `xs-helper` for `iroh:ID/path`. For the algorithms and guarantees of both transports, see the [cryptography inventory](crypto.md).

`xs-helper` authenticates peers by their Ed25519 endpoint IDs and carries transfers over end-to-end QUIC with TLS 1.3. Its rustls provider uses `aws-lc-rs`. It prefers the hybrid `X25519MLKEM768` key exchange and supports X25519 for older peers in default mode.

Set `xs-rs --require-pq` on the client or `xs-helper listen --require-pq` on the listener to limit that endpoint's TLS offers to `X25519MLKEM768`. A client that invokes `xs-helper connect` directly can set `XS_HELPER_REQUIRE_PQ=1`. The same provider applies to the endpoint's HTTPS connections, so its relay and HTTPS address lookup services also need to support the hybrid. The helper confirms the negotiated group before using the connection for a transfer. Set `XS_HELPER_VERBOSE=1` to see that group in the helper's diagnostics.

With `XS_HELPER_TCP=aes`, the QUIC connection carries the key for the encrypted TCP data streams. Current helpers choose AES-256-GCM when both have hardware AES, and ChaCha20-Poly1305 otherwise. Connections to older helpers use AES-256-GCM. The `plain-insecure` benchmark mode is incompatible with `--require-pq`.

## When iroh is slow

An `iroh:` copy starts through a relay on the internet and moves to a direct connection when it finds one, normally within a second or two. Some networks allow no direct connection. The copy then stays on the relay, which carries only as much as its owner allows. On 2026-12-26 a public relay let through about 55 KB/s for each computer, so a big copy can look stuck.

After five seconds on a relay, `xs-helper` says so once, and says when a direct connection is found later. `-q` turns both messages off (as does `XS_HELPER_QUIET=1` when you start `xs-helper connect` yourself). `XS_HELPER_VERBOSE=1` shows every change of path.

To get a direct connection:

- Allow outgoing UDP in the firewalls of both computers.
- Or give the listener a fixed port with `xs-helper listen --port N`, let UDP to that port through its firewall or router, and set `XS_HELPER_PEER_ADDR=IP:N` on the other computer.
- Or use `ssh` if one computer can reach the other that way.

## Announcing a computer on the local network

xs through SSH runs no server, so nothing tells other computers that it is there. [`avahi-xs.service`](../scripts/avahi-xs.service) does that on a Linux machine with Avahi: xxplorer then lists the machine in Connect via SFTP. It is optional, and nothing installs it for you:

```sh
sudo install -m 644 xs/scripts/avahi-xs.service /etc/avahi/services/xs.service
```

**It tells everyone on the local network that this computer has xs and an SSH server**, with its name and SSH port (`_xs._tcp`). It lets nobody in: signing in still takes an SSH key or password. Install it only on a network where that may be known. If SSH uses another port than 22, change it in the file. To stop, delete `/etc/avahi/services/xs.service`.
