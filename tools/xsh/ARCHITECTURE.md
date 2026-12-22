# Architecture

This document explains why xsh is built on QUIC, what post-quantum key exchange protects, and why it uses
AWS-LC, rustls and iroh and not their competitors. The [README](README.md) covers what xsh does and how to use
it. xsh is [an experiment](README.md#this-is-an-experiment), and this document also says what each choice costs.

[The layers](#the-layers) ·
[QUIC](#quic) ·
[Post-quantum key exchange](#post-quantum-key-exchange) ·
[TCP for bulk data](#tcp-for-bulk-data) ·
[The libraries](#the-libraries) ·
[What xsh adds](#what-xsh-adds)

## The layers

```mermaid
flowchart TB
  A["Shells, commands, forwards, file copies"]
  B["xsh: pairing, permissions, sessions, replay"]
  C["iroh: finds the peer, crosses NAT, relays"]
  D["QUIC (noq): streams, loss recovery, moving between networks"]
  T["TCP: bulk file data"]
  E["TLS 1.3 (rustls): handshake, identity, keys"]
  F["AWS-LC: X25519, ML-KEM-768, Ed25519, AES-GCM, ChaCha20-Poly1305"]
  A --> B
  B --> C --> D --> E --> F
  B --> T --> E
```

Only the layer marked xsh is this project's own. Everything below it is a library that other projects use too.

## QUIC

QUIC is the transport under HTTP/3, standardized as [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000.html). It
does the work of TCP and TLS together, over UDP. ssh does its own encryption on top of TCP. That difference
explains most of what xsh can do and ssh cannot.

### A connection that can move

TCP identifies a connection by four numbers: both addresses and both ports. Change one, and the connection is
gone. Moving from Wi-Fi to Ethernet, or waking a laptop on another network, changes one.

QUIC gives each connection its own identifiers, which do not depend on the address. When your address changes,
the connection carries on from the new one, after a check that you can be reached there. iroh also keeps more than
one path open at a time, so a relayed connection can become a direct one without starting again.

Moving is not enough if the network is gone for an hour. For that, xsh keeps the program running and replays
the output you missed. That part is xsh's own, and works the same on any transport.

### Streams that do not wait for each other

ssh puts every shell, forward and copy of a connection into one TCP stream. If one packet is lost, TCP holds back
everything behind it, so a lost packet of a file copy delays your keystrokes.

QUIC carries many streams in one connection, and knows which packet belongs to which. A lost packet delays only
the streams that had data in it. Each stream also has its own flow control, so a forward that nobody reads does
not stop a shell. The streams still share the connection's overall speed limit, and a busy copy can still compete
with a shell for it.

### A shorter beginning

An ssh connection first opens TCP, then exchanges versions, agrees on algorithms, exchanges keys, and
authenticates the user. Each step waits for the other side.

QUIC opens the transport and runs the TLS handshake at the same time. One round trip sets up an encrypted
connection in which each side has proved who it is. QUIC can also send data with the very first packet (0-RTT), but
someone who records that data can send it again. A repeated command could do harm, so xsh never uses it.

### Less to see on the wire

An observer of a TCP connection sees its sequence numbers, acknowledgements and resets, and can forge a reset
that ends the connection. QUIC encrypts nearly all of this. An observer still sees the addresses, the size and
timing of packets, and the connection identifiers.

### Getting through NAT

Most home and mobile networks let connections out and not in. Two machines behind such networks can still connect if
both send at the right moment, which is called hole punching. This is easier over UDP than over TCP. iroh does it
through QUIC itself, and uses a relay when it fails. The relay forwards packets that it cannot decrypt.

### What QUIC costs

The kernel does TCP's work, with years of tuning and help from the network card. QUIC does the same work inside
the program. Each packet costs a share of a system call, its own encryption and its own bookkeeping.

We measured the first of those costs with `iperf3`, between two Ryzen 9 7950X machines on a 10 Gb/s link. Both were
busy encoding video. The figures are processor time per GiB in the two `iperf3` processes together, as medians of
three runs in each direction. They leave out encryption and everything else QUIC does.

| | CPU per GiB |
|---|---|
| TCP | 0.3–0.6 s |
| UDP, 1452-byte packets, one call each | 3.7–5.6 s |
| UDP, 1452-byte packets, sent and received in batches | 1.1–1.7 s |

Batching (GSO and GRO) cuts the cost to a third, and UDP still needs two to six times the processor time of TCP.
That is why xsh moves [bulk data to TCP](#tcp-for-bulk-data).

UDP has one more weakness: some networks block it or slow it down. A relay connection uses HTTPS over TCP, which
gets through most of them.

## Post-quantum key exchange

### The problem

Both sides of a connection agree on a secret key over a network that anyone can watch. Since the 1990s this
has relied on two mathematical problems, factoring and discrete logarithms, that are too hard for ordinary
computers. A large quantum computer could solve both with Shor's algorithm. X25519, which ssh, TLS and WireGuard
all use, would be broken.

No such computer is known to exist. But an attacker can **record traffic now and decrypt it later**. If what you
send must stay secret for ten years, then the key exchange must withstand the computers of ten years from now.

Encryption itself is in a better position. The best known quantum attack on AES-256 and ChaCha20 still needs about
2¹²⁸ steps, which is out of reach. The key exchange is the part that has to change.

### What xsh does

Every connection uses **X25519MLKEM768**. It runs two key exchanges and mixes both results into the keys:

- **X25519**, the elliptic curve exchange in use for over a decade.
- **ML-KEM-768**, which NIST standardized as [FIPS 203](https://csrc.nist.gov/pubs/fips/203/final) in August 2024. It
  relies on a lattice problem that no known quantum algorithm solves efficiently.

An attacker has to break both. If someone finds a flaw in ML-KEM, which is young, xsh is still as strong as
ordinary TLS today. If a quantum computer breaks X25519, ML-KEM still protects the traffic.

Each connection uses new keys and then discards them. Someone who steals a machine's identity key later
cannot decrypt old traffic with it.

### No fallback

Recent OpenSSH also has this protection. It has used a post-quantum key exchange by default since version 9.0, and
ML-KEM with X25519 [since 10.0](https://www.openssh.org/pq.html). Since 10.1 it warns you when a connection does
not have it. It must still talk to millions of older servers, so it keeps the older methods.

xsh has no older peers to support, and therefore offers only one method. There is no setting to get wrong, and no
list that an attacker could try to shorten. After the handshake, xsh also checks which method was used, and
closes the connection if it is any other. The same rule applies to the TCP connections and to xsh's own relay.

### What it costs

| | X25519 alone | With ML-KEM-768 |
|---|---|---|
| Extra data, client to server | | 1184 bytes |
| Extra data, server to client | | 1088 bytes |
| Extra processor time, client | | about 0.07 ms |
| Extra processor time, server | | about 0.01 ms |
| A whole ssh connection, `ssh HOST true` | 169 ms | 169 ms |

The sizes are from FIPS 203. The processor times are from `openssl speed` on one core of a Ryzen 9 7950X. The last row
is the median of 15 ssh connections each, between two busy machines. The client's
first message no longer fits into one QUIC packet and takes two. Nothing after the handshake is slower, because
the encryption is the same.

### What it does not protect

**Identity is not post-quantum yet.** Each machine proves who it is with an Ed25519 signature, which a quantum
computer could forge. This is less urgent than key exchange: a forged signature only helps someone who has the
computer during the connection, and not someone who reads old recordings. We plan to add ML-DSA, the standard
post-quantum signature, beside Ed25519.

**It does not protect the ends.** If someone controls your machine, or a paired one, no key exchange helps.

## TCP for bulk data

Large copies use TCP connections next to the QUIC connection. Each one is encrypted with TLS 1.3, with the same
pinned keys and the same post-quantum key exchange. `xs-rs` starts with one and adds others while each makes the
copy faster.

A second set of connections brings a new question: how does the server know that a TCP connection belongs to this
transfer? Both ends derive a secret from the QUIC connection's own keys, using a standard TLS function (an
*exporter*). The client mixes that secret with a value from the new TCP connection, and sends the result. This
proves three things at once:

- The same client opened both connections.
- The proof was made for this TCP connection, and cannot be copied to another one.
- It is for this transfer, and for one numbered place in it.

If TCP cannot connect, the data uses QUIC streams. If a TCP connection breaks, the client opens another and
resends what the server has not confirmed.

Commands without a terminal and forwarded connections begin on QUIC, because most are short and a second handshake
would only delay them. After 4 MiB they go on over one TCP connection. Both ends number their bytes and keep them
until the other end has them, so they can change over in the middle. If the TCP connection breaks or falls silent,
they return to QUIC in the same way. Terminals always stay on QUIC, which follows a laptop to another network.

On the server, each session has a process of its own, so that it survives a restart of the daemon. The daemon accepts
the TCP connection and checks whose it is. Then it gives the socket and the keys to the session's process, over a
private local socket. That process encrypts and sends by itself, with AWS-LC, and the bytes take no detour. rustls
cannot move between processes, so this is our own code: it numbers, encrypts and decrypts TLS records, in less than 700
lines of [records.rs](../../crates/common/x-link/src/records.rs). The client uses it as well once the handshake is over, because it copies
the data less often than rustls. The handshake, and everything that checks an identity, stays with
rustls at both ends. When the daemon stops, or a peer loses its access, the process drops the connection.

TLS can also run inside the kernel (kTLS), which saves copying. xsh does not use it yet. Neither network card we
tested can do the encryption itself, so the gain there would be small.

## The libraries

We looked for three things: post-quantum key exchange that is ready to use, as little code of our own near the
cryptography as possible, and Rust where it protects us most, in code that reads data from strangers.

### AWS-LC: the algorithms

[AWS-LC](https://github.com/aws/aws-lc) is Amazon's general-purpose cryptography library, based on BoringSSL and
OpenSSL. xsh uses it through [aws-lc-rs](https://github.com/aws/aws-lc-rs).

| Library | Strengths | Why not here |
|---|---|---|
| **AWS-LC** | ML-KEM and ML-DSA. Fast assembly, some of it [formally verified](https://aws.amazon.com/blogs/security/make-post-quantum-cryptography-updates-routine-with-aws-lc/). Its FIPS 3.0 module was [the first validated with ML-KEM](https://aws.amazon.com/blogs/security/aws-lc-fips-3-0-first-cryptographic-library-to-include-ml-kem-in-fips-140-3-validation) | *Used* |
| [ring](https://github.com/briansmith/ring) | Small, careful, long the default in Rust | No ML-KEM in version 0.17.14, so no post-quantum key exchange |
| [OpenSSL](https://openssl-library.org) | The most widely deployed. ML-KEM and ML-DSA [since 3.5](https://openssl-library.org/post/2025-02-04-release-announcement-3.5/) | A much larger library with a C interface. rustls does not use it by default |
| [BoringSSL](https://boringssl.googlesource.com/boringssl/) | Runs in Chrome and Android. Has ML-KEM | Google makes it for its own use and promises no stable interface |
| [RustCrypto](https://github.com/RustCrypto) | Pure Rust, with no C compiler needed | Its [ML-KEM crate](https://docs.rs/ml-kem) says that it has never been independently audited, and rustls does not use it by default |

**What we give up.** AWS-LC is C and assembly, so Rust's memory safety stops at its edge. It needs a C compiler
to build. One company leads it. And xsh uses the ordinary build, not the FIPS module: the validation says something
about the code's quality, but it does not make xsh "FIPS certified".

### rustls: TLS 1.3

[rustls](https://github.com/rustls/rustls) is a TLS library in Rust. It handles the handshake and certificates and
leaves the algorithms to AWS-LC.

| Library | Strengths | Why not here |
|---|---|---|
| **rustls** | Memory safe. Only TLS 1.2 and 1.3, and no old ciphers to turn off. Offers X25519MLKEM768 by default. Accepts plain public keys in place of certificates | *Used* |
| OpenSSL | Supports everything, including very old peers. Offers X25519MLKEM768 by default since 3.5 | C code that parses data from strangers. Decades of options we would have to turn off |
| BoringSSL | Proven at very large scale | C++ and C, with no stable interface |
| [s2n-tls](https://github.com/aws/s2n-tls) | Small, and made for large servers by Amazon | C. QUIC libraries for Rust are mostly built around rustls |

Memory safety is the main reason. Heartbleed, the best known TLS bug, was a read beyond the end of a buffer in
OpenSSL. In safe Rust that program stops instead of sending out its memory.

Speed is not a reason to avoid it. In the [rustls project's own tests](https://www.memorysafety.org/blog/26q1-rustls-performance/)
of March 2026, rustls completed more handshakes per second than OpenSSL and BoringSSL, and moved data about as fast.
Those are its makers' numbers, not independent ones.

Plain public keys matter too. xsh has no certificate authorities, names or expiry dates. The peer's key is the
identity, as in ssh, and xsh compares it with the one that was pinned.

**What we give up.** rustls is younger than OpenSSL and has been attacked for fewer years. xsh also replaces
its certificate check with its own comparison of pinned keys. That is a small piece of code, and a mistake in it
would be serious.

### iroh: finding and reaching the peer

[iroh](https://github.com/n0-computer/iroh) connects to a machine by its public key rather than its address. It finds the
machine, tries to connect directly, and uses a relay if it must. Its QUIC library is
[noq](https://iroh.computer/blog/noq-announcement), a fork of Quinn that adds several paths per connection and NAT
traversal.

| Library | Strengths | Why not here |
|---|---|---|
| **iroh** | The key is the address. Hole punching, relays and several paths in one library. We can run our own relay | *Used* |
| [Quinn](https://github.com/quinn-rs/quinn) | The best known QUIC library in Rust, also on rustls | Needs an address. Discovery, hole punching and relays would be ours to write |
| [s2n-quic](https://github.com/aws/s2n-quic), [quiche](https://github.com/cloudflare/quiche), [MsQuic](https://github.com/microsoft/msquic) | Made and used by Amazon, Cloudflare and Microsoft for their services | Made for servers with public addresses. The same parts would be missing |
| [libp2p](https://libp2p.io) | Peer-to-peer networking in many languages, with hole punching. In a [large study](https://arxiv.org/abs/2510.27500), its hole punching step worked about 70% of the time | A framework for networks of strangers, with many parts we do not need |
| [Tailscale](https://tailscale.com) and WireGuard | Very good at reaching machines. Tailscale added [ML-KEM in version 1.106](https://tailscale.com/blog/pqc-key-exchange), in December 2026 | A network for the whole machine, not a library for one program. It usually needs administrator rights. Tailscale has its own ssh login, which depends on its coordination service. xsh also runs over either one unchanged |

**What we give up.** iroh and noq are the youngest parts of xsh. noq has had far less use than Quinn. The NAT
traversal extension it uses is still a
[draft](https://datatracker.ietf.org/doc/draft-bruynooghe-n0-quic-nat-traversal/) and may change. By default, iroh also
uses public relays and a public directory run by its makers, number 0. They cannot read your traffic, but they can see
which keys connect and from where. `lan_only = true` or your own relay avoids that.

**What we changed.** We carry patched copies of iroh and noq-proto in
[vendor](../../crates/common/x-link/vendor), each with its changes in a `.patch` file. They allow larger packets, let a
client dial sooner, and fix two bugs that kept an idle daemon busy. Finding peers on the local network is our
own code, in [mdns.rs](../../crates/common/x-link/src/mdns.rs), because iroh's version asks the network all the time.

## What xsh adds

These parts are ours. They are where a security mistake would most likely be, and nobody outside the project has
reviewed them:

| Part | What it must get right |
|---|---|
| Pairing and the list of trusted keys | Only a key that you added is accepted, and a removed one stops working at once |
| The check after the handshake | The right key, and the right key exchange, before any request is read |
| Roles and grants | Each service checks the peer's permission before it reads what the peer sends |
| Tying TCP connections to a transfer | The proof described [above](#tcp-for-bulk-data), used once |
| Sessions and replay | Nothing is lost or repeated after a reconnect, and only the right peer can attach |

Some choices keep this part small. The daemon runs as an ordinary user and not as root. There are no passwords, no
agent forwarding and no X11. The daemon reads what a request
contains only after it knows the peer and has checked that the peer may make it.

[ADR 0001](adr/0001-transport.md) records the original decision. [backlog-daemon.md](backlog-daemon.md) holds the full
design and what is left to do, and [backlog-tuning.md](backlog-tuning.md) the performance work.
