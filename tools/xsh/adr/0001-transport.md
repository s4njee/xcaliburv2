# 0001. xsh transport and service boundary

2026-12-11

Use `x-link` in `crates/common` for Iroh QUIC authenticated by pinned
Ed25519 endpoint keys. Use the workspace AWS-LC rustls provider with only
X25519MLKEM768. Check the negotiated group and the pinned identity in
Iroh's handshake hook before the application accepts a stream. Iroh
discovery and relays can supply addresses. Discovery records never grant
access. A LAN-only endpoint disables external lookup and relays.

Put the service name, protocol version, and typed arguments in a bounded
stream header. The daemon authorizes the requested service before it
reads the service payload. Phase 1 exposes an in-process xs-engine
receiver and sender to owner peers. Human login and forwarding grants
are independent of the owner role.

Use a per-user `xshd` on UDP 47820 and a separate `xsh` client. Keep
the ordinary SSH path. Phase 1 uses explicit `xsh:HOST/PATH` and a
short-lived connector at xs-engine's existing byte-stream boundary.
That keeps the standalone xs-rs dependency graph and the older peer
protocol intact while the daemon protocol is new. The connector loads
the same machine identity and can connect without a local daemon.

Keep the Ed25519 seed in the suite's private configuration folder.
Adopt a compatible legacy seed when possible. Store peer permissions
separately from identity and establish initial trust over existing,
host-key-checked SSH connections.

TCP data lanes share the UDP service port and use TLS 1.3 with X25519MLKEM768
and the same pinned raw Ed25519 keys. Each offer belongs to one authorized
QUIC stream. The lane proves possession of the QUIC exporter secret using
the TCP connection's own TLS exporter. This binds the proof to the transfer,
the TLS session, and its single-use lane slot. Session tickets retain
forward-secret hybrid exchanges and permit resumption after the first lane.

Use AES-256-GCM when both hosts have AES acceleration and
ChaCha20-Poly1305 otherwise. If TCP setup fails, open the data lanes on the
authenticated QUIC connection. Both paths reuse xs-wire's data-stream
feature while keeping listings, requests and completion on the control
stream. The default remains one control stream until adaptive lane selection
has benchmark evidence. kTLS is still an experiment to evaluate against
user-space TLS.
