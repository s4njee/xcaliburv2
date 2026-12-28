# xxbackup repository format 1

**Draft 1 • 2026-12-19 • Linux and Unix byte paths**

A snapshot is a complete recipe for a tree. Its data may be spread across older
tar archives. You need only the chosen snapshot, its listed parts and, for an
encrypted repository, the relevant age identities. No database, daemon, parent
snapshot or xxbackup executable is required. Start with §1 for recovery, §§2–9
for implementation, and §10 for a complete 5,120-byte tar test vector.

## 1. Recover a tree

Work on a read-only local copy. Use an unprivileged account in an isolated
environment with space for the decoded data. Keep the original untouched.
Use POSIX sh, GNU tar 1.30+ or bsdtar 3.5+, b3sum 1.8.1+, zstd, ordinary Unix file
utilities and, when needed, age or rage and minisign. Use a filesystem that
accepts the original byte names and hard links. Never run code from untrusted
storage or follow restored links. A checksum detects damage. An attacker who can
replace the checksum can also replace the data. Verify the signature with an
independently trusted host key or compare the commit's digest with a trusted
record. For an unsigned backup, proceed only with a trusted source.

### 1.1 Choose a committed snapshot

Run these blocks in one fresh POSIX shell. Change the first two values to an
absolute path and a directory name from `snapshots/`. The ID below is the §10
example. Ignore directories without the commit file. Check `config.json` for
`format: 1`, the repository ID, compression and encryption. Stop on any error,
hash mismatch, unexpected archive member or missing dependency.

```sh
set -eu
umask 077
repo=/absolute/path/to/repository
id=20261219T000000Z-0123456789abcdef
snap="$repo/snapshots/$id"
work=$(mktemp -d)
cd "$work"
cat "$repo/config.json"
ls "$snap"
```

For **plain** repositories run the following.

```sh
suffix=''
decode() { cp "$1" "$2"; }
```

For **age**, use the repository identity supplied on paper or unwrap one
`keys/*.age` file into private temporary storage. Choose one command. Omit
`-i` for a passphrase wrapper and let age prompt. For multiple generations
concatenate the recovered identity lines into one private file.

```sh
# age -d -i /secure/user.key -o "$work/repo.key" "$repo/keys/KEY_ID.age"
# age -d -o "$work/repo.key" "$repo/keys/KEY_ID.age"
identity="$work/repo.key"
suffix=.age
decode() { age -d -i "$identity" -o "$2" "$1"; }
```

For **both** modes, the commit is the exact stored object, including encryption.
Use the following to identify it and inspect its metadata.

```sh
commit="$snap/snapshot.json$suffix"
b3sum "$commit"
decode "$commit" snapshot.json
cat snapshot.json
```

Match `snapshot_id`, `repo_id` and `format`. If `signed` is true or the
source requires signatures, verify before trusting anything else. A missing
required signature is fatal. Do not accept a key from the repository itself.

```sh
decode "$snap/snapshot.sig$suffix" snapshot.sig
minisign -V -p /secure/trusted-host.pub -m "$commit" -x snapshot.sig
```

Compare the next four digests by eye with `hashes.manifest`, `hashes.files`,
`hashes.parts` and `hashes.restore_kit` in the authenticated commit, respectively.
Only after they match, run the second block. The paths in `parts.b3` must be
relative names of the form in §2. The list is public even for encrypted backups.

```sh
b3sum "$snap/manifest.jsonl.zst$suffix" "$snap/files.b3$suffix" \
      "$snap/parts.b3" "$snap/restore-kit.tar$suffix"
```

```sh
(cd "$repo" && b3sum --check "$snap/parts.b3")
decode "$snap/manifest.jsonl.zst$suffix" manifest.jsonl.zst
zstd -dq -o manifest.jsonl manifest.jsonl.zst
decode "$snap/files.b3$suffix" files.b3
decode "$snap/restore-kit.tar$suffix" kit.tar
tar -tvf kit.tar
```

### 1.2 Use the kit

Check that the kit contains only the ordinary relative files specified in §7
and their directories. Inspect the script before executing it. The destination
must be new, outside the repository. GNU tar can report an unknown `XXBACKUP.b3`
keyword. GNU tar 1.35 also reports `hdrcharset` for binary names. Never
ignore a failed exit status. Use `tar --pax-option=delete=XXBACKUP.b3 -tvRf ARCHIVE`
to list physical block numbers without that notice. The same option works
with `-xpf`. It skips the private digest in memory and leaves the archive
unchanged. For binary names the tested GNU tar option is
`--pax-option=delete=XXBACKUP.b3,delete=hdrcharset` with `LC_ALL=C`.
Use bsdtar without these GNU options. Verify the stored and restored bytes
separately as described here.

```sh
mkdir kit
tar -xf kit.tar -C kit
cat kit/restore.sh
```

```sh
if [ -n "$suffix" ]; then
  sh kit/restore.sh --repo "$repo" --identity "$identity" "$work/restored"
else
  sh kit/restore.sh --repo "$repo" "$work/restored"
fi
printf 'Recovered into %s/restored\n' "$work"
```

The kit verifies the files before removing any temporary verification names.
For a tree without aliases you can repeat `(cd restored && b3sum --check ../files.b3)`.
Check the number of files against `stats.files` even if the check command
succeeds. For the §10 example expect just `hello.txt` containing `61 62 63`
in hex, without a newline. Preserve the restored tree before cleaning scratch
space. Remove unwrapped keys and plaintext intermediates securely.

### 1.3 Manual recovery without executing the kit

Read the manifest as data. Each entry's `loc` tells you which bytes to use (§5).
To inspect **one** part, substitute its full relative tar object name from
`parts.b3`. Repeat with a new private directory for each part. Do not unpack
all historical members on top of each other. A shared part can contain stale,
deleted or unrelated files.

```sh
object=parts/63/63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493.tar
mkdir one
case "$object" in
  *.tar|*.tar.age) decode "$repo/$object" one/part.tar ;;
  *.tar.zst|*.tar.zst.age)
    decode "$repo/$object" one/part.zst
    zstd -dq -o one/part.tar one/part.zst ;;
  *) exit 1 ;;
esac
tar -tvf one/part.tar
tar -xOf one/part.tar .xxb/part.json >one/index.json
cat one/index.json
```

For the example these commands complete the manual restore **instead of** §1.2.

```sh
mkdir restored
tar -xpf one/part.tar -C restored -- hello.txt
(cd restored && b3sum --check ../files.b3)
```

In general, extract selected members into per-part scratch directories with
`tar -xpf ARCHIVE -C DIR --no-recursion --null -T LIST` (GNU tar) or
`bsdtar -xpf ARCHIVE -C DIR -n --null -T LIST`. LIST is §7's binary name list.
Skip empty lists. For arbitrary names, account for the tar implementation's
pattern matching and escaping. Prefer exact byte comparisons against the index.
For a dense ordinary file you can also use `dd if=ARCHIVE bs=1 skip=OFFSET count=LENGTH`
with the decoded offsets in §4, then check its digest. Copy whole members to
the manifest paths. For chunks find each `.xxb/c/ID` in a listed index, extract
and concatenate in array order, including repeats. Rebuild directories, links
and metadata as in §7. Confirm every file with §6. Missing data is a failed
restore even if other files were recovered.

For **standalone** snapshots only, decode the parts in snapshot order and
extract them directly into an empty root, private to you, with `tar -xpf`,
adding `--xattrs --acls --selinux` where supported. Remove the generated
`.xxb/part.json` and its empty directory between parts. Directories come
after everything in them, so their metadata is right at the end. Until then
tar makes them with your umask. Verify the resulting tree. A missing index sidecar
does not prevent reading the embedded index. A missing manifest or kit is
damage. If both are lost, extracting individual members is salvage only.

## 2. Object names and encoding

MUST, MUST NOT, SHOULD and MAY specify requirements, prohibitions,
recommendations and options respectively. All byte sizes are decimal unless
marked KiB, MiB or GiB (powers of 1024). Brackets below denote conditional
suffixes. No object is updated in place. No path outside these namespaces is
needed to restore data.

```text
XXBACKUP-FORMAT.md                       this document, UTF-8
RECOVERY.md                              instructions tailored at initialization
config.json                              immutable repository settings
keys/K.age                               one wrapped identity per recipient
parts/PP/P.tar[.zst][.age]               independent data part
parts/PP/P.idx[.zst][.age]               detached index
snapshots/S/snapshot.json[.age]          commit
snapshots/S/snapshot.sig[.age]           optional detached signature
snapshots/S/manifest.jsonl.zst[.age]     complete tree
snapshots/S/parts.b3                     public storage checksums
snapshots/S/files.b3[.age]               restored file checksums
snapshots/S/restore-kit.tar[.age]        portable extraction recipe
snapshots/S.N.checkpoint.zst[.age]       optional complete progress record
locks/L.json                             append-only lease event
pending-deletes/D.json[.age]             immutable deletion candidates
```

* `P` is 64 lowercase hex characters, the 32-byte BLAKE3 of the stored tar
  object, including all wrappers. `PP` is the first two characters. The index
  uses the same stem. Its own stored digest is recorded separately.
* `S` is the UTC snapshot time `YYYYMMDDTHHMMSSZ`, a hyphen and 16 random
  lowercase hex digits. `K`, `L`, `D`, repository IDs and lease IDs are
  independently random 128-bit values written as 32 lowercase hex digits.
  Use cryptographic randomness. `N` is a positive decimal sequence without
  leading zeroes. Never reuse an ID for different data.
* Every JSON object is UTF-8 without BOM, unique keys, scalar Unicode only.
  Writers emit one terminating LF. JSON Lines uses one compact object per
  physical line including the last, no blank lines or literal CR. Hash actual
  bytes including LF. Never reserialize for verification. Unsigned counts,
  sizes, offsets and sequence numbers fit u64. Use exact integer arithmetic,
  reject overflow and invalid calendar values. Times use UTC
  `YYYY-MM-DDTHH:MM:SSZ`, seconds 00–59. Digests are lowercase hex.
* A byte name is a nonempty NUL-free string encoded directly if valid UTF-8,
  otherwise exactly `{"b64":"..."}` containing its original bytes in canonical
  padded RFC 4648 base64 without wrapping. For example `{"b64":"Yf8="}` is
  `61 ff`. Never perform normalization, lossy conversion or case folding.
  Paths use byte 2f between components, with no leading or trailing slash,
  empty component, `.` or `..`. Apply checks **after** decoding. Source labels
  and symlink targets may be absolute. Never use either as extraction paths.
* Reject unknown fields, unsupported versions and wrong types. Required fields
  are listed below. Only explicitly nullable fields permit null. The accompanying
  JSON Schema 2020-12 files in `schema/` use local relative references to
  `common.schema.json`. Their identifiers are offline names. Schema checks do
  not replace ordering, byte, path, arithmetic or cross-object validation.

### Configuration

Example `config.json` for §10 (schema `config`). All fields shown are required.

```json
{
  "format": 1,
  "repo_id": "00112233445566778899aabbccddeeff",
  "created": "2026-12-19T00:00:00Z",
  "compression": "off",
  "encryption": "off",
  "chunking": {"algo":"fastcdc-2020","min":524288,"avg":2097152,"max":8388608,"threshold":8388608},
  "part_target_size": 134217728,
  "id_hash": "blake3"
}
```

The compression value is `off`, `zstd` or `auto` (default). Encryption is `age`
(default for non-local storage) or `off`. Use `blake3-keyed` exactly when
encrypted. The part target is 16 MiB through 4 GiB inclusive. FastCDC-2020
sizes are bytes with `0 < min ≤ avg ≤ max ≤ threshold`. Default values are
shown above. A regular file smaller than threshold is whole. At or above it,
split in logical file order, with only the last chunk allowed below min.
The manifest defines the actual boundaries. Readers never rechunk to recover.
Only data parts and sidecars follow the compression setting. Even in an
uncompressed repository the manifest is always zstd.

The optional field `"object_lock":{"mode":"governance","days":30}` (or
`compliance`) says that writers store every object with this S3 Object Lock,
except in `locks/` and `pending-deletes/` and checkpoints. A writer that
cannot do so MUST NOT write. Readers need nothing for it.

## 3. Layers, keys and trust

Apply tar or JSON serialization first, then compression, then encryption.
Reverse the order when reading. The suffixes MUST agree with config and the
layout. No sniffing, nested optional codecs or plaintext fallback is allowed.

1. With compression on, data parts use the [seekable Zstandard format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md).
   Split decoded tar into consecutive 1,048,576-byte frames, last possibly
   shorter. Each is independently decodable without a dictionary. Use level 3
   by default. In auto mode use a valid zstd frame with raw blocks if compressed
   size divided by input size exceeds 0.97. Never insert bare bytes. End with
   the standard skippable seek table (magic `0x184D2A5E`, little-endian pairs
   of compressed and decoded u32 lengths, u32 frame count, descriptor 0 and
   footer magic `0x8F92EAB1`). Reject mismatched totals. Compressed sidecars
   and manifests use ordinary dictionary-free zstd frames. With a verified
   detached index, locating a member requires no tar frame reads. Reading a
   decoded range of at most 1 MiB touches at most two adjacent zstd frames.
2. With encryption on, every `[.age]` object uses a separate binary
   [age v1](https://age-encryption.org/v1) envelope addressed to the repository
   X25519 public key. Use fresh randomness per object and authenticated
   decoding through the final STREAM block. Range readers must authenticate
   every touched 64 KiB plaintext block including its position and final flag.
   Map tar offsets through the seek table before mapping into age. A range
   check does not establish whole-object integrity.
3. The plaintext of `keys/K.age` is one standard uppercase ASCII age
   X25519 secret identity line with final LF, no comments. Encrypt that line
   once to one user's age recipient (X25519, SSH or plugin) or with age's
   interactive scrypt passphrase mode. KMS and hardware access use age plugins.
   Keep an offline identity for recovery without the plugin. Adding a wrapper
   leaves stored data unchanged. Removing a wrapper cannot revoke a known
   identity. Rotation creates new wrappers and uses the new identity for new
   data. Keep every required generation until all retained data is migrated.
   A rotation stores the replaced identity encrypted to the new one, and the
   new identity encrypted to itself, as two more `keys/K.age`. Whoever has the
   newest identity finds all earlier ones by opening these, one after the
   other. The identity that the others lead away from is the one for writing.
   Never put keys or passphrases in arguments, logs or public config.
4. `b3` is always unkeyed BLAKE3-256. For plain data `id = b3`. For encrypted
   data, use BLAKE3's standard derive_key interface with context
   `xxbackup v1 content IDs` (ASCII without terminator) and material consisting
   of the 16 decoded repo ID bytes followed by the 32 decoded X25519 secret
   bytes of the writing generation. Use the resulting 32 bytes as the BLAKE3
   keyed-hash key over the same logical content as `b3`. This key is for
   content IDs only. Recovery by location needs no key derivation.
5. If signed, generate a detached minisign signature over the **stored bytes**
   of the commit, then apply the signature's own age layer if required.
   Trust keys and the requirement to sign come from outside the repository.
   Neither a valid signature nor encryption proves this is the latest backup.

## 4. Data parts and detached indexes

Each decoded part is one independent POSIX pax archive. Use 512-byte blocks,
valid ustar checksums, local extended headers (type `x`), zero padding after
each payload up to a block boundary and exactly two terminal zero blocks.
No global headers, continuation volumes, duplicate effective names or entries
after the trailer. A member includes its local extensions. Roll before adding
a member if the resulting decoded archive, **including** index and terminator,
would exceed the target. Never split a member between archives. A standalone
file larger than the target MAY occupy a part alone with its index. Otherwise
reject an impossible configuration or oversized indivisible member.

Each logical member, including the index, has exactly one local
`XXBACKUP.b3`. A record is decimal total byte length, space, key, `=`, value,
LF. Length includes its own digits and LF. For `abc` the complete record is

```text
80 XXBACKUP.b3=6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85
```

* Whole members use the actual relative byte path, with `path` and `linkpath`
  where needed and `hdrcharset=BINARY` for non-UTF-8. Directories may have
  a single trailing slash in tar only. Use typeflags `0,5,2,1,6,3,4` for
  file, directory, symlink, hard link, FIFO, character and block device.
  Hard-link headers name an earlier regular member in the same part.
  Store uid/gid, names, permissions, device numbers and fractional `mtime`
  (seconds since Unix epoch with up to nine decimal places). Store xattrs as
  binary `SCHILY.xattr.NAME`, ACL text as `SCHILY.acl.access` and
  `SCHILY.acl.default`. Preserve SELinux as `security.selinux`.
  For sparse members use [GNU sparse 1.0](https://www.gnu.org/software/tar/manual/html_node/PAX-1.html)
  with `GNU.sparse.major=1`, `minor=0`, `name` and `realsize` under that prefix.
  The payload starts with an ASCII decimal count followed by offset and
  length pairs, one number per LF-terminated line. Include a final pair of
  logical size and zero length in the count to preserve trailing holes.
  Pad the map with zeroes to a block boundary, then concatenate extent bytes.
  GNU tar advances by whole blocks between extents. Make every nonfinal data
  extent a multiple of 512 bytes, extending it into verified zeroes and
  merging intersecting runs when needed. The manifest can retain the original
  hole boundaries. Hash the original logical byte stream in either case.
* `.xxb/` is the internal root. For a source whose first component is exactly
  `.xxb`, prefix its full storage path with `.xxb/u/` and use the manifest
  to map it back. Standalone writers must place such a source under a real
  parent or reject an ambiguous root. Chunk members are dense ordinary files
  named `.xxb/c/ID`, where ID is the chunk content ID. Never infer a file's
  order from archive or ID order.
* Hash logical bytes, expanding holes as zeroes. Hash symlink target bytes
  without a terminator and hard links as their referent's content. For other
  special entries and directories hash the empty string. The index is hashed
  as its exact JSON bytes. Reuse a member for identical data only when its
  type, logical content and any required metadata fixups are compatible.
* Last comes the ordinary file `.xxb/part.json`. Its payload MUST equal the
  **decoded** sidecar byte for byte. Schema `part` requires `format:1` and a
  nonempty `members` array in tar order, one row per preceding logical member.
  Exclude the index itself and pax headers. No part ID is embedded in its own
  preimage. Every row contains `member` (effective byte path), `header_offset`
  (real typeflag header after extensions), `data_offset` (header + 512),
  `length` (physical payload excluding final padding), `b3` and `id`. Offsets
  count decoded bytes from zero. A sparse payload starts with its block-padded
  extent map. Links have zero physical length. Never treat either as dense data.
  Check alignment, bounds, order, names and sizes against tar before trusting
  an offset. If the sidecar is lost, use the embedded index. If it is damaged,
  scan from the start using header lengths and pax overrides. Never search
  arbitrary file content for a trailer name.

## 5. Snapshot records and paths

The commit (schema `snapshot`) has these required fields.

| Field | Meaning |
|---|---|
| `format, repo_id, snapshot_id, time` | 1, matching config ID, directory S and corresponding UTC time |
| `host, user, program` | Nonempty text identifying the source, user and writer including version |
| `paths, tags, description` | Nonempty array of distinct source byte names, array of distinct nonempty text tags, text description |
| `parent, standalone, signed` | Prior S or null (informational), Boolean self-contained export, Boolean signature present |
| `stats` | `entries` excludes the header, `files` counts regular and hard-link paths, `bytes` sums logical sizes for those paths |
| `parts` | Distinct referenced parts in extraction order. Each row has `id` P, stored tar `size`, stored index `idx_b3` and `idx_size` |
| `hashes` | `manifest, files, parts, restore_kit` are unkeyed BLAKE3 of the four stored sibling objects in §1.1, before decoding |

The decoded manifest (schema `manifest` applied per line) begins with exactly
`{"format":1,"snapshot_id":"20261219T000000Z-0123456789abcdef"}` for the
example, substituting S in general. Thereafter include **every** tree entry
once in ascending unsigned raw path byte order, shorter prefix first. The
restore root is implicit. Every non-root ancestor must be a listed directory.
No entry may descend through a symlink. A reused directory still has a manifest
row referring to the earlier part. No need to retain the parent commit.

| Required entry fields | Meaning |
|---|---|
| `path, type` | Relative byte path and one of `file, dir, symlink, hardlink, fifo, char, block` |
| `mode, uid, gid, uname, gname` | Low 12 permission bits, unsigned 32-bit IDs, optional byte names (null if unknown) |
| `mtime_ns, size, b3` | Signed 64-bit nanoseconds from Unix epoch, logical file length (zero except files and hard links), logical hash per §4 |
| `xattrs, acl` | Array of distinct byte `name` and base64 `value` pairs. ACL is null or an object with `access, default` containing POSIX ACL text or null. Default ACLs only on directories |
| `target, group` | Target bytes for links, otherwise null. A hard link references the first regular path of the same unsigned group. All members share inode metadata, size and digest. Group null outside linked sets |
| `device, sparse` | Device `{major,minor}` (u32) for devices, otherwise null. Data extents `[{offset,length},…]` for sparse files, otherwise null. Ordered, disjoint, positive lengths bounded by size. Empty array means all holes |
| `loc` | Either `{"part":P,"member":NAME}` for a whole member or `{"chunks":[ID,…]}` for a nonempty ordered sequence of chunks of a regular file or its hard links |

Resolve every reference using **only** the listed parts. For a repeated chunk
ID use the first matching chunk in that order. Require identical decoded
content for duplicate IDs. Concatenation MUST yield the recorded size and
digest. A hard link repeats its primary's location (including chunks) or
points to a tar hard-link member with its primary in the same part.
Standalone exports store all data fresh, whole and at its final path, without
chunking or cross-snapshot reuse. They put every hard link into the part of
its primary as a tar hard-link member, whatever the manifest points to, and
directories after everything in them, the deepest first. Shared snapshots can reuse historical data
under different names. A zero-entry snapshot has just the manifest header,
empty lists and zero stats.

## 6. Checksum files

Both lists are UTF-8 in Unix `b3sum --check` format. For each path write its
64-digit lowercase hash, two ASCII spaces, relative name and LF. For a name
containing backslash, LF or CR prefix the **whole line** with one backslash
and replace those bytes in the name with `\\`, `\n` and `\r` respectively.
Use b3sum 1.8.1 or newer to read lists with the carriage-return escape.
No quoting, comments, headers, NULs or other escapes. Example for the same
three bytes at two different paths, the second with an embedded newline:

```text
6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85  hello.txt
\6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85  line\nbreak
```

* `parts.b3` contains exactly one **tar object** per `parts` row in order.
  Use P as digest and the full stored path relative to the repository.
  Sidecars are rebuildable and verified separately using `idx_b3`.
* `files.b3` contains one line per regular or hard-link path in manifest
  order, relative to the restored root, with its plain logical digest.
  Empty lists are zero bytes. Validate coverage separately from hash matches.
* Unix b3sum rejects U+FFFD in check paths and cannot round-trip invalid
  UTF-8. For either case use a temporary name `.xxb-verify-N/I` in the list.
  N is the least nonnegative decimal such that the first component is absent
  from the tree. I is the one-based manifest entry number excluding the header.
  Use no leading zeroes. The kit's `verify.lst0` maps original path to alias.
  In an isolated writable staging tree create the private directory and a
  **hard link** to each actual restored regular file, check the list, then
  unlink only those aliases and remove the empty directory. Never substitute
  a lossy spelling. Without hard links verify each affected path by comparing
  `b3sum --no-names < "$file"` with its manifest digest. Report any loss of
  hard-link semantics separately. Do not claim a full list check in that case.

## 7. Restore kit contract

The decoded kit is a complete POSIX tar of ordinary files, plus optional
parent directories. Paths below are literal. The UTF-8 POSIX sh program
`restore.sh` embeds S, accepts `[--repo DIR] [--identity FILE] TARGET`, locates
lists beside itself and defaults to the current directory for the repository.
All lists exist even when empty. In `.lst0` files every field, including
the last, ends in one NUL. A path field contains original bytes. Use a
NUL-capable helper such as `xargs -0` where required. Never split paths on
whitespace, interpret names as shell code or store NULs in shell variables.
Preserve trailing newlines when resolving directory and destination names.

| File | Record, in processing order |
|---|---|
| `parts.txt` | One repository-relative stored tar path per LF-terminated line in snapshot order |
| `members/P.lst0` | One effective tar member name per record, unique per part, including any required hard-link targets. Omit the trailer |
| `copies.lst0` | P, stored member, destination. Copy reused or renamed whole data from that part's private staging directory. Use separate copies for distinct inodes |
| `chunked.lst0` | Destination, one or more `.xxb/c/ID` fields in order, empty field. Resolve each as in §5 |
| `links.lst0` | Primary restored path, new hard-link path. Create after primary content is final |
| `fixups.lst0` | Destination, four octal mode digits, decimal uid, decimal gid, signed decimal Unix seconds rounded down, access ACL text, default ACL text, decimal xattr count, then exactly that many name and base64-value pairs. Empty ACL field means absent |
| `verify.lst0` | Original file path, temporary verification path, in manifest order (§6) |

For a whole member with no copies record, install it at its own path unless
it is an internal chunk or a hard-link dependency. When there are copies
records for a member, include **all** destinations, including the original
if still live. Use only the selected names. Reconstruct hard links from
`links.lst0`. Include fixups for changed or synthesized metadata, including
chunked files. The manifest is authoritative for exact nanoseconds and sparse
allocation. A stock kit may materialize holes as zeros.

The script MUST check tools and stored part hashes, decode to private staging,
verify every command's status, assemble the selected tree, verify file bytes,
apply final metadata (directories last, deepest first) and publish only after
success. Verify before restricting directory access. Create symlinks last and
never follow them when creating files or changing metadata. Reject absolute,
escaping, duplicate or conflicting outputs, missing dependencies, unsupported
required types, truncated records and an existing target. Never unpack into
the repository. Report metadata limits explicitly, including unsupported
ACLs, labels, xattrs, ownership or devices. An unprivileged restore must
not silently claim privileged metadata. Time fixups guarantee whole seconds.
Do not rely on the last command of a pipe to detect a decoder failure.

## 8. Publication, concurrency and deletion

* At initialization write the plain spec and recovery instructions, any key
  wrappers and finally config. Generate `RECOVERY.md` from the template by
  replacing `{{repo_id}}`, `{{compression}}` and `{{encryption}}` with config
  values. Settings are immutable. Changed settings require a new repository.
* Use exclusive creation with complete, durable object visibility (local
  temporary file, fsync, atomic no-replace publication and directory fsync,
  or conditional object creation). Before a snapshot reuses an existing part,
  compare the part's stored size and the BLAKE3 of its stored index with the
  known record. Reading all its bytes is the job of a check, not of every
  backup. Never overwrite an existing sidecar.
  For every snapshot publish parts, then indexes, then manifest, both lists
  and kit. Prepare the final commit bytes, publish any signature first and
  **create the commit last**. A crash before publication leaves no snapshot.
  Ignore incomplete directories in listings, report them during checks and
  protect them through the grace period. A visible but invalid commit is
  corruption, never a reason to guess a different snapshot.
* All records below require `format:1`, matching `repo_id` and UTC `time`.
  A checkpoint (schema `checkpoint`) also contains `snapshot_id` S, positive
  `sequence` N, uploaded `parts` as in §5 and sorted completed manifest
  `entries` without a header. All content of the entries is in these parts,
  whose indexes are published first. The JSON is Zstandard-compressed. Each is
  self-contained. Highest valid sequence wins for resume. Protect all referenced objects until commit or confirmed
  abandonment plus grace. A checkpoint cannot commit a snapshot.
* A lease record (schema `lock`) also contains `lock_id` L, `lease_id`,
  nonempty `host`, positive `pid`, `mode` (`shared` or `exclusive`) and
  `state` (`held` or `released`). Each acquisition uses a fresh lease ID.
  Refresh with new held records every five minutes, release with a terminal
  record for that lease. Keep host, pid and mode constant. After 30 minutes
  without refresh a lease is stale. Require authoritative time and serialized
  admission or fencing by the backend before treating it as inactive. Shared
  leases protect readers and writers. Exclusive maintenance must exclude
  them. If mutual exclusion or liveness is uncertain, **do not delete**.
* Only prune may delete. Under exclusive access mark unreachable objects,
  publish replacement parts **and new committed snapshots** before retiring
  old ones and write an immutable ledger (schema `pending-deletes`). It also
  contains `prune_id` D, UTC `delete_after` (default time plus 24 hours) and
  nonempty `objects`, each with a unique exact repository-relative `path` and
  unkeyed `b3` of the stored bytes. No globs, directory deletion, config or
  root documents. A ledger records candidates, never authority to delete.
  A ledger that names a commit retires that snapshot, which needs shared
  access only. Listings leave a retired snapshot out. It stays complete, and
  its objects stay protected, until the commit is deleted. The ledger stays
  for as long as anything is left in the directory of that snapshot.
* A snapshot whose parts are packed again gets a successor: a new commit with
  the same time, metadata and tree. The random half of its ID starts with the
  first 8 hex digits of BLAKE3 `derive_key("xxbackup v1 successor", old ID)`.
  If both are there, prune was interrupted and the next one retires the old.
* After grace, reacquire exclusive access, confirm the retention decision,
  validate exact names and hashes and recompute reachability across retained
  commits, checkpoints and leases. Remove eligible retired commits before
  their dependencies. Protect required identities and anything still live,
  locked, changed or uncertain. A missing candidate is already gone.
  The name of a stored part is its hash, so its bytes need no reading.
  Respect object-lock holds and retry deferred objects later. Each retry
  rechecks safety. Only prune can collect expired records and completed
  ledgers. Never edit a ledger to record progress.

## 9. Compatibility and limits

The integer `format` selects all interpretation rules. Reject unknown versions
before writing, restoring or pruning. A changed incompatible byte contract
requires a new version, published differences, migration writing fresh
objects, and permanent restore tests for released versions. Keep original
repositories readable. No released version is superseded by this draft.
Bound resource use before allocating, decoding or extracting. Public object
names, sizes, snapshot dates, locks and sharing patterns may reveal activity.
Age protects payloads. It cannot prevent deletion, rollback or a malicious
authorized writer.

## 10. Worked example and byte vector

Use §2's config and the snapshot ID in §1. This example has one uncompressed
part and one regular file. The complete decoded manifest is

```jsonl
{"format":1,"snapshot_id":"20261219T000000Z-0123456789abcdef"}
{"path":"hello.txt","type":"file","mode":420,"uid":1000,"gid":1000,"uname":null,"gname":null,"mtime_ns":0,"size":3,"xattrs":[],"acl":null,"target":null,"group":null,"device":null,"sparse":null,"b3":"6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85","loc":{"part":"63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493","member":"hello.txt"}}
```

The single `parts.b3` line is

```text
63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493  parts/63/63d3234b9669aa6afbf3bd2ee64600755c6cdfb1bffb78361be53c865e449493.tar
```

The first example line in §6 is the entire `files.b3`. The tar starts with
an extended header at 0 and its record at 512. The file header at 1024
specifies mode 0644, uid and gid 1000, mtime zero and size 3. Its data at
1536 is `abc`. The second extension at 2048 describes the index, whose
header begins at 3072. The 243 bytes from 3584 comprise the exact `.idx`,
including a final LF. Its BLAKE3 is
`cf9f958986a76e5c380a01a5cb72d8dacd3ee13de05e55627d324de38a4de1ce`.

```json
{"format":1,"members":[{"member":"hello.txt","header_offset":1024,"data_offset":1536,"length":3,"b3":"6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85","id":"6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"}]}
```

Complete sparse hex dump of the tar. Start with 5,120 zero bytes. Write the
16 bytes on each line at the hexadecimal offset in column one. Omitted rows
are all zero, including the end markers at 0x1000 and 0x1200. With `xxd`,
save just the rows as `part.hex`, then run
`dd if=/dev/zero of=part.tar bs=512 count=10` followed by
`xxd -r part.hex part.tar`. Verify the result against P above.

```text
0000: 2e 2f 2e 2f 40 50 61 78 48 65 61 64 65 72 00 00
0060: 00 00 00 00 30 30 30 30 30 30 30 00 30 30 30 30
0070: 30 30 30 00 30 30 30 30 30 30 30 00 30 30 30 30
0080: 30 30 30 30 31 32 30 00 30 30 30 30 30 30 30 30
0090: 30 30 30 00 30 31 30 32 30 36 00 20 78 00 00 00
0100: 00 75 73 74 61 72 00 30 30 00 00 00 00 00 00 00
0200: 38 30 20 58 58 42 41 43 4b 55 50 2e 62 33 3d 36
0210: 34 33 37 62 33 61 63 33 38 34 36 35 31 33 33 66
0220: 66 62 36 33 62 37 35 32 37 33 61 38 64 62 35 34
0230: 38 63 35 35 38 34 36 35 64 37 39 64 62 30 33 66
0240: 64 33 35 39 63 36 63 64 35 62 64 39 64 38 35 0a
0400: 68 65 6c 6c 6f 2e 74 78 74 00 00 00 00 00 00 00
0460: 00 00 00 00 30 30 30 30 36 34 34 00 30 30 30 31
0470: 37 35 30 00 30 30 30 31 37 35 30 00 30 30 30 30
0480: 30 30 30 30 30 30 33 00 30 30 30 30 30 30 30 30
0490: 30 30 30 00 30 30 37 36 33 34 00 20 30 00 00 00
0500: 00 75 73 74 61 72 00 30 30 00 00 00 00 00 00 00
0600: 61 62 63 00 00 00 00 00 00 00 00 00 00 00 00 00
0800: 2e 2f 2e 2f 40 50 61 78 48 65 61 64 65 72 00 00
0860: 00 00 00 00 30 30 30 30 30 30 30 00 30 30 30 30
0870: 30 30 30 00 30 30 30 30 30 30 30 00 30 30 30 30
0880: 30 30 30 30 31 32 30 00 30 30 30 30 30 30 30 30
0890: 30 30 30 00 30 31 30 32 30 36 00 20 78 00 00 00
0900: 00 75 73 74 61 72 00 30 30 00 00 00 00 00 00 00
0a00: 38 30 20 58 58 42 41 43 4b 55 50 2e 62 33 3d 63
0a10: 66 39 66 39 35 38 39 38 36 61 37 36 65 35 63 33
0a20: 38 30 61 30 31 61 35 63 62 37 32 64 38 64 61 63
0a30: 64 33 65 65 31 33 64 65 30 35 65 35 35 36 32 37
0a40: 64 33 32 34 64 65 33 38 61 34 64 65 31 63 65 0a
0c00: 2e 78 78 62 2f 70 61 72 74 2e 6a 73 6f 6e 00 00
0c60: 00 00 00 00 30 30 30 30 36 34 34 00 30 30 30 31
0c70: 37 35 30 00 30 30 30 31 37 35 30 00 30 30 30 30
0c80: 30 30 30 30 33 36 33 00 30 30 30 30 30 30 30 30
0c90: 30 30 30 00 30 31 30 35 32 31 00 20 30 00 00 00
0d00: 00 75 73 74 61 72 00 30 30 00 00 00 00 00 00 00
0e00: 7b 22 66 6f 72 6d 61 74 22 3a 31 2c 22 6d 65 6d
0e10: 62 65 72 73 22 3a 5b 7b 22 6d 65 6d 62 65 72 22
0e20: 3a 22 68 65 6c 6c 6f 2e 74 78 74 22 2c 22 68 65
0e30: 61 64 65 72 5f 6f 66 66 73 65 74 22 3a 31 30 32
0e40: 34 2c 22 64 61 74 61 5f 6f 66 66 73 65 74 22 3a
0e50: 31 35 33 36 2c 22 6c 65 6e 67 74 68 22 3a 33 2c
0e60: 22 62 33 22 3a 22 36 34 33 37 62 33 61 63 33 38
0e70: 34 36 35 31 33 33 66 66 62 36 33 62 37 35 32 37
0e80: 33 61 38 64 62 35 34 38 63 35 35 38 34 36 35 64
0e90: 37 39 64 62 30 33 66 64 33 35 39 63 36 63 64 35
0ea0: 62 64 39 64 38 35 22 2c 22 69 64 22 3a 22 36 34
0eb0: 33 37 62 33 61 63 33 38 34 36 35 31 33 33 66 66
0ec0: 62 36 33 62 37 35 32 37 33 61 38 64 62 35 34 38
0ed0: 63 35 35 38 34 36 35 64 37 39 64 62 30 33 66 64
0ee0: 33 35 39 63 36 63 64 35 62 64 39 64 38 35 22 7d
0ef0: 5d 7d 0a 00 00 00 00 00 00 00 00 00 00 00 00 00
```
