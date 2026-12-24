# xc archive manifest version 1

An xc manifest records the bytes and members of one archive. A sidecar uses
the archive's full filename plus `.manifest`. The manifest lists what was
stored, including repeated member names, in the archive's own order.

## Framing and canonical JSON

Each record is one UTF-8 JSON object followed by one LF byte. The first is a
header and all subsequent records are members. An empty archive has only a
header. The final LF is required. A record including its LF can occupy up to
1,048,576 bytes. The outer object is level 1. Every child value increases the
level by one, up to level 64. Readers can process one member at a time.

Sort object keys recursively in increasing byte order of their unescaped UTF-8
names. Preserve array order. Write no spaces outside strings and emit no BOM.
Integers range from −2⁶³ through 2⁶⁴−1 and use decimal digits without a leading
plus or leading zeros. Write zero as `0`. Fractions and exponents are invalid.

For JSON strings, emit the UTF-8 code points directly except for double quote,
backslash, and ASCII U+0000 through U+001F. Use `\"` and `\\` for quote and
backslash. Use `\b`, `\t`, `\n`, `\f`, and `\r` for their respective control
characters. Escape the remaining ASCII controls as `\u00xx` with lowercase hex.
A slash stays literal. A reader rejects duplicate keys and noncanonical records.

## Header

| Key | Value |
|---|---|
| `record` | `"header"` |
| `version` | The integer `1` |
| `format` | A nonempty archive format identifier such as `"tar.zst"`, `"zip"` or `"7z"` |
| `settings` | An object of known effective creation settings, or `{}` when unknown. Never include secrets or machine-specific source or output paths. |
| `algorithms` | A nonempty array of algorithm names in increasing UTF-8 byte order, without duplicates |
| `archive` | An object containing `bytes` and `digests` |
| `extensions` | An optional object of nonessential data. Omit it when empty. |

Algorithms are `blake3` (256-bit), `blake3-keyed` (see
[Manifests inside age](#manifests-inside-age)), `sha256`, `sha3-256`, and `sha512`. Each digest
map uses the header's complete algorithm set and lowercase hexadecimal values.
Use 64 digits for 256-bit digests and 128 for SHA-512.

The archive digest covers the first `archive.bytes` bytes of the archive byte
stream, starting at offset zero. Store that exact length as a nonnegative
integer. This includes compression framing and any seek index. A plain sidecar
describes the complete archive unless the archive format defines an embedded
manifest after that prefix. In that case the digest ends before the frame
containing the manifest and the format must account for the remaining bytes.
This lets the sidecar and the embedded copy have identical bytes. An encrypted
outer archive and an authenticated inner archive have separate manifests. In an
outer sidecar the prefix refers to ciphertext, and inside an encryption envelope
it refers to authenticated plaintext.

## Embedded tar.zst manifest

An embedded manifest follows the complete, independently readable seekable
zstd prefix, including its seek table. The skippable frame starts at offset
`archive.bytes`. It uses magic `0x184D2A5D` and the standard four-byte
little-endian skippable payload length. Its payload is the ASCII tag
`XCMANIFEST` followed by one NUL byte and the exact sidecar bytes.

The file ends with a second zstd seek table. It reproduces the prefix table's
entries and adds two entries with zero decompressed bytes for the prefix
table and the manifest frame. A verifier can reconstruct the terminal table
from the prefix index and manifest frame sizes and compare it byte for byte.
Standard zstd decompression skips these frames, and the terminal index keeps
the original tar offsets usable for random access.
[Zstandard Seekable Format](https://github.com/facebook/zstd/blob/v1.6.0/contrib/seekable_format/zstd_seekable_compression_format.md)

The skippable frame's complete length must fit in a seek-table `u32` size
field. Archives split with `--split-size` have one independent manifest per
shard. Other unencrypted creation formats use sidecars covering the complete
archive. Encrypted ZIP sidecars describe the ciphertext and contain no member
records.

## Manifests inside age

The sidecar of an age file has the format `"age"`, empty `settings` and no member
records. Its `archive` describes the encrypted file as it is, ASCII armour included.

The plaintext of a `.tar.zst.age` can hold an embedded manifest as described above.
By default its only algorithm is `blake3-keyed`, for the archive and the members:
BLAKE3 in keyed mode. The key is BLAKE3's `derive_key` with the context string
`xcalibur.xc 2026-12-24 manifest digests of members inside age` and the 16-byte file
key of the age file as key material. No other algorithm may stand beside it. A file
key that changes gives every digest another value of the same length. `xc create
--plain-hashes` records ordinary digests instead.

Padding may follow the manifest frame: skippable frames with the magic `0x184D2A5C`
whose content is all zeros. The terminal seek table lists each with zero decompressed
bytes. A verifier checks the zeros, because no digest covers them.


New manifests use BLAKE3 by default. `--hash` on `xc create` enables the
manifest and selects its complete hash set. Use a comma-separated list or
repeat the option to request multiple hashes. Include `blake3` to keep it
alongside other algorithms.

```sh
xc create backup.tar.zst project/ --hash blake3,sha256
xc create archive.zip project/ --hash sha512
xc manifest archive.zip --hash sha512 > archive.zip.manifest
```

The supported names are `blake3`, `sha256`, `sha3-256`, and `sha512`. Each
selected hash sees the same archive or logical member bytes as they pass
through the reader or writer. Repeating a hash has the same effect as
selecting it once. `xc manifest` uses an embedded manifest's hash set unless
you give an explicit `--hash`. For a sidecar-only archive, pass the original
set when regenerating a manifest that used a different selection.

The ordinary BLAKE3 digest path hashes members over 64 MiB in parallel
when the resource limits allow it. `--threads` limits compression and
hashing workers together, including the seekable zstd writer. A one-thread
limit or a tight memory budget uses serial hashing.

## Verified range reads

```sh
xc create backup.tar.zst video.mp4 --hash blake3 --outboard
xc cat backup.tar.zst video.mp4 --range 1048576-1049599 --verify > range.bin
```

`--outboard` includes BLAKE3 range proofs for regular members larger than
64 MiB. It also works with `xc manifest` when adding proofs to an existing
archive. For a local archive, `xc cat --verify` uses the sidecar if present and otherwise looks
for the embedded manifest in seekable tar.zst. It verifies every BLAKE3
group touched by the requested range and releases the requested bytes only
after verification succeeds. Plain tar, seekable tar.zst, and stored ZIP
members can seek directly to these groups. Sequential codecs decode up to
the range. For a member at or below 64 MiB, a manifest with ordinary
digests suffices. A range of a larger member requires its outboard.
Verification checks bytes against the recorded member digest, so use a
manifest from a trusted source.

The header records `"xc.blake3-outboard":true` in `extensions` when
outboards were requested. For members with an outboard, the same key in
the member's `extensions` holds padded standard Base64. Its decoded
bytes are the pre-order Bao parent pairs, each containing a 32-byte left
and right BLAKE3 chaining value. Decoding starts at the root pair. Use the
member's `size` and the smallest power-of-two group size at least 64 KiB
that yields at most 8,192 groups. Omit parents inside each group. Every
group uses its absolute offset into the member for BLAKE3 chunk
numbering. Member digests remain standard BLAKE3 root hashes, and holes
in sparse members contribute their logical zero bytes.

## Verifying an archive

```sh
xc verify backup.tar.zst
xc verify backup.tar.zst --members --json
```

The default check hashes the recorded archive prefix and checks its length
and any embedded manifest framing. xc uses a detached manifest when present,
then an embedded manifest, then the legacy `.sha256` file. `--members` needs
a manifest and runs after the archive digest check, even when that check
finds damage. It compares member order, paths, file data, and stored metadata.
When seekable Zstandard can resume after a damaged frame, the report names
the affected members and gives the failed frame's compressed and decoded
byte ranges. An unreadable member is reported by its manifest path.

`--json` writes one versioned report on stdout when the checks run to
completion, including when they find damage. It uses the path encoding
below, zero-based record and frame indexes, and half-open byte ranges.
The `archive` object reports expected and actual digests. The `members`
object contains the member count, problems, and damage ranges when requested.
An operational error, such as a missing input, goes to stderr.
[JSON Schema](verify.schema.json) · [Exit status](errors.md#exit-status)

## Signing a manifest

Create and use a named signing key with XC.

```sh
xc key new --sign release --protect
xc create backup.tar.zst project/ --manifest
xc sign backup.tar.zst --key release
xc key show --sign release > release.xc-sign.pub
```

Use `xc create backup.tar.zst project/ --manifest --sign release` to create
and sign in one run. `--sign` enables the manifest and accepts the same key
name or prefix and password options as `xc sign`. When used with
`--reproducible`, creation also writes `SHA256SUMS` for the release files.
[Reproducible release archives](release-archives.md)

XC stores named signing keys under `$XDG_DATA_HOME/xcalibur/xc/keys/signing`,
or `~/.local/share/xcalibur/xc/keys/signing`. Private files have mode
`0600`. `xc key list --sign` shows names, short fingerprints and protection
status. Use `--json` with `key new`, `key list` or `key show` for scripting.

The file from `key show --sign` includes the public signing keys. Transfer it
through a trusted channel. XC can also use existing Minisign and xsum
keys under the same prefix. With prefix `release`, use
`release.ed25519.key`, `release.ed25519.pub`, `release.ml-dsa.key`,
and `release.ml-dsa.key.pub`.

Signing checks the archive against its manifest first. If the archive has
only an embedded manifest, signing also writes its exact bytes to
`backup.tar.zst.manifest`. It creates `backup.tar.zst.manifest.sig`, which
contains the hybrid signatures, and `backup.tar.zst.manifest.minisig` for stock
Minisign. Signing refuses to overwrite existing signature files.

Give `xc verify --key` an explicit public key file, a local key name, a
trusted signer name or an existing file prefix to require the signatures
before checking the archive or restored tree.

```sh
xc verify backup.tar.zst --key ./release.xc-sign.pub --members
xc verify --tree restored/ backup.tar.zst.manifest --key ./release.xc-sign.pub
minisign -V -m backup.tar.zst.manifest -p release.xc-sign.pub
```

### Adding SLH-DSA

Use `--sign-also slh-dsa` to generate a key with an additional
SLH-DSA-SHA2-192f component and to select it for signing.

```sh
xc key new --sign archive --sign-also slh-dsa --protect
xc create backup.tar.zst project/ --sign archive --sign-also slh-dsa
xc key show --sign archive > archive.xc-sign.pub
xc verify backup.tar.zst --key ./archive.xc-sign.pub
```

For a completed archive, use `xc sign ARCHIVE --key archive --sign-also slh-dsa`.
The additional proof takes longer to generate and adds 35,664 signature
bytes and a 48-byte public key to `.manifest.sig`. With `--reproducible`,
`SHA256SUMS` covers that file. The first two lines of the extended public
bundle still work with stock Minisign.
[NIST FIPS 205](https://csrc.nist.gov/pubs/fips/205/final)

Register the extended public bundle to trust all three keys. The extended
bundle can also verify ordinary two-proof signatures from the same key.
XC reports the fingerprint of the keys used and adds `signer.slh_dsa`
to a JSON verification report when it has verified the extra proof.
Age protection and paper recovery include the extra private key.

With separate key files, generate `release.slh-dsa.key` and
`release.slh-dsa.key.pub` using
`xsum keygen --sig-algo slh-dsa-sha2-192f --out release.slh-dsa.key`.
Use the same prefix as the Ed25519 and ML-DSA-65 files.

### Trusting a signer

Obtain the signer's public bundle through a trusted channel and register
it under a local name. Use `--for` to restrict that signer to a glob over
archive basenames.

```sh
xc key trust release release.xc-sign.pub --for 'release-*.tar.zst'
xc verify release-2026.tar.zst --members
```

XC checks both the authenticated original archive basename and the
basename presented to `xc verify`. For `--tree`, it takes the presented
basename from the manifest filename and removes a trailing `.manifest`.
An explicit path to a public bundle with `--key` pins that key for a
single invocation. A trusted signer name supplied to `--key` retains
the registered scope. Pass `--key` when you expect a signed archive and
want absence of a signature to fail the check.

Trust records live under `$XDG_CONFIG_HOME/xcalibur/xc/trusted-signers`,
or `~/.config/xcalibur/xc/trusted-signers`. Each named file holds the
public key and its optional glob. Signing-key records remain in the data
directory. A trust alias cannot overwrite an existing record.

Successful verification reports the signer and full fingerprint. JSON
reports include a `signer` object with the `fingerprint` and the `name`
when known. An unknown signer exits with status 8. A known signer
outside its configured scope exits with status 9.
[Verification exit statuses](errors.md#exit-status)

### Signature format

With SLH-DSA, version 3 inserts the 48-byte SLH-DSA-SHA2-192f public key
after the ML-DSA-65 public key and appends the 35,664-byte proof after
the ML-DSA-65 signature. Its binding is SHA-512 over the ASCII domain
`xc signature v3 keys and basename`, a NUL, the three public keys in
stored order, and the basename bytes. Minisign uses the trusted comment
`xc manifest v3 ` followed by the lowercase hex binding. ML-DSA-65 and
SLH-DSA sign the ASCII domain `xc manifest signature v3`, a NUL, the
64 binding bytes, and the SHA-512 digest of the exact manifest bytes.
XC signs that message with the pure FIPS 205 API and ASCII context
`xc manifest signature v3`. XC verifies all three proofs against the
same key bundle. Removing the SLH-DSA material invalidates the signed
context. The fingerprint for three keys uses the domain
`xc signing public key v2`, a NUL, and the three public keys in stored
order.

Version 2 starts with the ASCII bytes `XCMFSIG`, a NUL, and version
byte `2`. It then carries the 42-byte Minisign public key, the 1952-byte
ML-DSA-65 public key, the original archive basename bytes, the complete
Minisign signature text, and the 3309-byte ML-DSA-65 signature. Two-byte
little-endian lengths precede the basename and the Minisign text.

The signature binding is SHA-512 over the ASCII domain
`xc signature v2 key and basename`, a NUL, both public keys in stored
order, and the basename bytes. Minisign signs the exact manifest bytes
using its Ed25519 prehashed format. Its trusted comment is
`xc manifest v2 ` followed by the lowercase hex binding. ML-DSA-65 signs
the ASCII domain `xc manifest signature v2`, a NUL, the 64 binding bytes,
and the SHA-512 digest of the exact manifest bytes. XC uses the pure
FIPS 204 signing API with an empty context.
[Minisign format](https://jedisct1.github.io/minisign/#signature-format)
· [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final)

The full `xc:` fingerprint is the first 32 bytes of SHA-512 over the
ASCII domain `xc signing public key v1`, a NUL, and both public keys
in stored order, printed as lowercase hex. The short fingerprint
printed by `xc key show` uses the first four bytes.

XC still reads version 1. It contains only the length-prefixed
Minisign text and the ML-DSA-65 signature after the version byte.
Minisign's trusted comment is `xc manifest v1`. The ML-DSA-65
message is the ASCII domain `xc manifest signature v1`, a NUL, and
the manifest's SHA-512 digest. Version 1 works with an unscoped trust
entry or an explicitly supplied public key. For an unknown version 1
signer, XC reports the Minisign key ID recorded in the signature.

ML-DSA-65 uses the workspace's pinned `aws-lc-rs` 1.19.0 and its vendored
AWS-LC backend. XC exercises the implementation with NIST ACVP
key-generation and verification vectors.
[AWS-LC Rust release](https://github.com/aws/aws-lc-rs/releases/tag/v1.19.0)
· [Vector provenance](../crates/xc-cli/tests/fixtures/signatures/README.md)

### Protecting and recovering a signing key

`xc key new --sign NAME --protect` encrypts the private key with an age
scrypt passphrase. `xc key protect --sign NAME` adds protection to an
existing cleartext key. Add `--keyring` to `key protect` to save the
passphrase in the active system wallet. An unlocked Linux Secret Service
or macOS Keychain can supply it during signing. In headless use, pass
one line from a file with `--password-file` or an open descriptor with
`--password-fd`.

```sh
xc key protect --sign release --keyring
xc key export --sign release --paper
xc key import --sign --paper --input offline-copy.txt --protect
```

The paper export contains the private key. Keep it private. XC prints a
checksum on each line and includes a QR code when the record fits. Keep
the text between the markers or scan the QR to recover it. Import uses
the saved name by default and refuses to replace an existing key. Specify
`xc key import --sign NEW --paper` to use another name.

Go age 1.3 can decrypt the protected `.key` file directly. Its output is
the same checksummed record and can be fed to `xc key import --sign --paper`.
[age format](https://age-encryption.org/v1)

## Verifying during extraction

```sh
xc extract backup.tar.zst -C restored
xc extract backup.tar.zst -C restored docs/reference.md
```

`xc extract` uses the detached `.manifest` first and looks for an embedded
tar.zst manifest when the detached file is absent. It checks every recorded
digest for each file it restores. Selected files are matched by their original
archive entries, including when extraction strips path components.
Sparse file digests include the logical zero bytes in holes.

xc writes verified files in a private staging directory and publishes each
file after its check passes. If a check fails, extraction stops. The existing
destination file and any earlier successful restores stay in place. For an
encrypted ZIP whose manifest lists only the ciphertext digests, xc checks
those digests before extraction.

With an explicit destination, tar input can stream from a pipe. Zstd input
without a detached manifest is buffered to check the footer before any files
are written. Pass `--no-verify` to skip manifest checks.

## Verifying a restored directory

```sh
mkdir restored
tar -xf backup.tar.zst -C restored/
xc verify --tree restored/ backup.tar.zst.manifest
xc verify --tree restored/ backup.tar.zst.manifest --content-only --json
```

Start with the directory that received the extracted members. The command reads
the detached manifest and the restored tree. It names missing and extra paths,
compares file lengths and digests, and checks recorded ownership, permissions,
modification times, and link relationships. It accepts implicit parent
directories and compares repeated member names in extraction order.

Symbolic links are read as link text. The verifier walks the tree without
following them. Hardlinks are checked against the file object they referenced
when stored, including when a later member replaced that object's original
path. `--content-only` checks the same relative paths, entry types, file bytes,
and symbolic link targets while allowing different permissions, ownership,
modification times, and hardlink identity.

Tree verification treats access and status-change timestamps as provenance.
Stock tar can assign new values to both when it restores a backup.
Differences exit with status 5. The JSON report uses the same lossless path
encoding as the manifest. [Tree report schema](verify-tree.schema.json)

## Existing archives

Use `xc manifest ARCHIVE` to generate a manifest on standard output. Tar
payloads are decoded and hashed in one forward scan of the input. ZIP, 7z,
RAR, and read-only formats use a temporary copy for their seekable decoder.
The source is read once during staging, when the archive digest is computed.
Zstd streams from stdin or a FIFO are staged so xc can inspect the terminal
index and choose the digested prefix when a manifest is embedded.

The generated digests and member records describe the input archive. For a
valid embedded manifest with matching archive digests, generation
also carries over the creation settings in its header. Settings unavailable
from the archive are omitted. For read-only container families, `format`
uses the decoder's reported archive format name. Encrypted ZIP output
contains only the ciphertext facts.

## Stock verification tools

Keep these verification files with the archive and run the checks from the
root of the restored tree.

```sh
xc manifest --export b3sum backup.tar.zst > backup.b3sum
xc manifest --export sha256sum backup.tar.zst > backup.sha256
xc manifest --export mtree backup.tar.zst > backup.mtree

cd restored
b3sum -c ../backup.b3sum
sha256sum -c ../backup.sha256
mtree -f ../backup.mtree > ../mtree.report
test ! -s ../mtree.report
```

An archive export computes the digest required by that format. You can also
pass a saved `.manifest` file containing the required member digests.
BLAKE3 lists use `blake3`, and SHA-256 lists and mtree use `sha256`.

The two checksum lists cover regular files and hardlink names. The mtree
specification adds entry types, symbolic link targets, and recorded
permissions, ownership, and modification times. Its hardlink counts apply
to a fresh restore. Use `mtree` to compare a tree and `bsdtar -tf backup.mtree`
to list the specification. A clean mtree comparison produces an empty
report. Some versions report missing paths with a zero exit status.
[NetBSD mtree verifier](https://github.com/NetBSD/src/blob/trunk/usr.sbin/mtree/verify.c)

`b3sum` requires Unicode filenames and reserves the replacement character.
Names containing carriage returns require a `b3sum` version that supports
`\r` escapes. SHA-256 lists also support non-UTF-8 Unix names.
[BLAKE3 checkfile format](https://github.com/BLAKE3-team/BLAKE3/blob/master/b3sum/what_does_check_do.md)

NetBSD mtree interprets `*`, `?`, and `[` in filenames as patterns even
after decoding escapes. Use a checksum export for literal names with those
characters. [NetBSD mtree parser](https://github.com/NetBSD/src/blob/trunk/usr.sbin/mtree/spec.c)

## Editing and converting

`xc add`, `xc rm`, and `xc mv` refresh an archive’s existing manifest. An
embedded manifest is enough to enable refresh. For `.tar.zst` the rewritten
archive contains the same manifest bytes as its sidecar. An existing `.sha256`
file is refreshed alongside the archive.

When `xc convert` or `xc recompress` reads an archive with a manifest, it
checks that manifest against the input and writes a new manifest for the
output. The conversion preserves the ordered member records byte for byte and
recomputes the archive-level digest. A destination format that would change a
record, for example by turning a hardlink into a separate file, causes the
conversion to fail before replacing the destination.

## Members

| Key | Value |
|---|---|
| `record` | `"member"` |
| `path` | The member name, encoded as described below |
| `kind` | `file`, `directory`, `symlink`, `hardlink`, `fifo`, `character_device`, `block_device`, or `other` |
| `size` | Nonnegative logical byte length for a file and `0` for every other kind |
| `digests` | For a file, one digest per header algorithm over its logical bytes. Holes in sparse files contribute zero bytes of their full logical length. For every other kind, use `{}`. |
| `link` | The stored link target for a symlink or hardlink. Use `null` for other kinds. |
| `mode` | Stored Unix permission and special bits as a decimal integer from 0 through 4095, or `null` |
| `uid`, `gid` | Stored numeric IDs as nonnegative integers, or `null` |
| `atime`, `ctime`, `mtime` | A time object, or `null` if absent. A time object has signed Unix `seconds` rounded down and `nanos` from 0 through 999999999. |
| `extensions` | An optional object of nonessential data. Omit it when empty. |

Names and targets are nonempty byte strings without NUL. Encode well-formed
UTF-8 as a JSON string. For other bytes, use `base64:` followed by padded
standard Base64 with the `A–Z a–z 0–9 + /` alphabet and no whitespace. Also use
this encoding for valid UTF-8 whose literal spelling begins with `base64:`,
so the prefix is unambiguous. For example, the four bytes `72 61 77 ff` encode as
`"base64:cmF3/w=="`, and the literal name `base64:x` encodes as
`"base64:YmFzZTY0Ong="`. Paths describe the archive and can name unsafe
locations. Extraction and verification against files must independently apply
their path confinement rules.

A hardlink record records the target and carries no separate content digest.
Readers should compare member order and occurrences to the archive rather
than interpreting the manifest as a map keyed by path.

## Versioning and vectors

All fields except `extensions` are required, including the explicitly nullable
fields. Readers reject unknown top-level keys and unsupported versions.
Extension keys should use a namespace such as `org.example.backup`. Readers
can ignore their meaning. Changes to interpretation, required fields, allowed
record types, or the hash algorithm set require a new version.

The [canonical byte vector](../crates/xc-core/tests/fixtures/manifest/v1.jsonl)
includes ordinary UTF-8, a non-UTF-8 name, and an escaped Base64 prefix. Its
archive digest is a framing example for the byte sequence `abc`. Unit tests
check the exact bytes in both directions and reject malformed records. The
manifest fuzz target starts from the same vector and checks that any input the
parser accepts round-trips as the identical byte sequence.

Run the parser's fuzz target for a minute, starting from the published vector, with
`xc/fuzz/fuzz.sh 60 manifest`. [Fuzzing](../fuzz/README.md) lists the other targets.
