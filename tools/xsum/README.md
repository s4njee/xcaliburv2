# xsum

Hash, verify, sign, and compare trees of regular files. Install with
`cargo install --locked --path xsum`. The binary is also available as `xcalibur xsum`.

```sh
xsum -r photos > photos.b3
xsum -c photos.b3 --root photos
xsum -c parts.b3 --listed-only --root backup-repo
xsum diff photos/ apollo:/backup/photos/
xsum diff --quick photos/ copy/
xsum --algo sha3-512 -r photos > photos.sha3
```

Manifest paths are relative to the directory being recorded. For BLAKE3, the
default, the format matches XXBackup's `files.b3` and `parts.b3` format, including
b3sum's filename escapes. From the tree root, stock b3sum can verify the list.
xsum preserves non-UTF-8 Unix names as raw bytes for its own checks. The stock
b3sum parser requires UTF-8 names. Other supported file hashes are XXH3-128
(`xxh3`), SHA-256, SHA-512, SHA3-512, and SHAKE256 with 512 bits of output
(`shake256-512`). Manifests for these hashes start with
a header that identifies the algorithm.

Checks report missing, changed, and extra regular files. Use
`--listed-only` for a partial manifest. Symlinks, directory metadata, and
special files are outside the checksum format. The manifest, public key, and
detached signature supplied to a check can live in the checked root.

`diff` reports names as only on the left, only on the right, or changed.
By default it hashes files of matching size and reports different sizes as
changed immediately. `--quick` accepts matching size and nanosecond mtime as
evidence of a match. For content verification, use the default comparison.
Checks and comparisons return 1 on any difference. When xsum could not find out, such as for a
tree that does not exist, the code is 65 or higher ([xsum(1)](../../man/xsum.1)). `diff --json`
prints the differences as one JSON document.

For remote roots, install the same xsum protocol version on the peer. The
peer reads and hashes its own files and exchanges paths, sizes, mtimes, and
digests through xs-wire. Pair the hosts and register the receiver's read-only
`[services.xsum]` command to use xsh. [Stdio service setup](../xsh/README.md#stdio-services)

With `transport = "auto"` in `hosts.toml`, xsum tries the paired xsh service
and uses the shared SSH connection if xsh is unavailable or the service is
unregistered.
Set `transport = "xsh"` to require it or `transport = "ssh"` to use SSH.
A plain SSH host works without a catalog entry. `XS_XSH_BIN` names the local
xsh connector if it is outside `PATH`. `XCAL_XSUM_REMOTE_BIN` selects an
executable for SSH and chooses SSH in automatic mode. Prefix a local path
containing a colon with `./`.

## Post-quantum signatures

```sh
xsum keygen --out archive.key
xsum sign photos.sha3 --key archive.key --out photos.sig
xsum verify-signature photos.sha3 --key archive.key.pub --signature photos.sig
xsum -c photos.sha3 --root photos --public-key archive.key.pub --signature photos.sig
```

Key generation defaults to ML-DSA-65. `--sig-algo` also accepts ML-DSA-44,
ML-DSA-87, and SLH-DSA-SHA2-192f. ML-DSA uses AWS-LC and SLH-DSA uses the
RustCrypto implementation. The private key is written with mode 0600.
Distribute the corresponding `.pub` file through a trusted channel.

The detached signature authenticates the manifest's exact bytes and digest
algorithm. When supplied with `-c`, the signature is checked before any
files in the target tree are opened. Signed manifests require a cryptographic
file hash. For a wider file digest, use SHA3-512, SHAKE256-512, or SHA-512.
[SHA-3 and SHAKE standard](https://csrc.nist.gov/pubs/fips/202/final) ·
[ML-DSA standard](https://csrc.nist.gov/pubs/fips/204/final) ·
[SLH-DSA standard](https://csrc.nist.gov/pubs/fips/205/final)

Version 1 signs the byte string `xsum manifest signature v1\0`, followed by
the canonical digest algorithm name, a NUL byte, and SHA3-512 of the entire
manifest. Each binary key or signature starts with the eight-byte magic
`XSUMSK\0\x01`, `XSUMPK\0\x01`, or `XSUMSG\0\x01`, then a one-byte scheme ID
(1 for ML-DSA-44, 2 for ML-DSA-65, 3 for ML-DSA-87, 4 for
SLH-DSA-SHA2-192f). ML-DSA private payloads are PKCS#8 DER. ML-DSA public
keys, SLH-DSA keys, and both signature payloads use their raw algorithm
encodings.

See [xsum(1)](../../man/xsum.1) for command options.
