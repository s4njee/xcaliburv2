# Rust transport security

## Security

`xs-rs` uses OpenSSH for `host:path` and `xs-helper` for `iroh:ID/path`. For the algorithms and guarantees of both transports, see the [cryptography inventory](crypto.md).

`xs-helper` authenticates peers by their Ed25519 endpoint IDs and carries transfers over end-to-end QUIC with TLS 1.3. Its rustls provider uses `aws-lc-rs`. It prefers the hybrid `X25519MLKEM768` key exchange and supports X25519 for older peers in default mode.

Set `xs-rs --require-pq` on the client or `xs-helper listen --require-pq` on the listener to limit that endpoint's TLS offers to `X25519MLKEM768`. A client that invokes `xs-helper connect` directly can set `XS_HELPER_REQUIRE_PQ=1`. The same provider applies to the endpoint's HTTPS connections, so its relay and HTTPS address lookup services also need to support the hybrid. The helper confirms the negotiated group before using the connection for a transfer. Set `XS_HELPER_VERBOSE=1` to see that group in the helper's diagnostics.

With `XS_HELPER_TCP=aes`, the QUIC connection carries the key for the encrypted TCP data streams. Current helpers choose AES-256-GCM when both have hardware AES, and ChaCha20-Poly1305 otherwise. Connections to older helpers use AES-256-GCM. The `plain-insecure` benchmark mode is incompatible with `--require-pq`.
