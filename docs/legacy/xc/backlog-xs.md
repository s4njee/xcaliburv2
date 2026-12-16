# xc — what xs-rs needs

Date: 2026-12-08. xs-rs (the Rust copier in [xsyncv4](https://github.com/s4njee/xsyncv4)) now
packs and unpacks archives by running xc's programs: `xs-rs --pack src/ host:backup.tar.zst` and
`xs-rs --unpack host:backup.tar.zst dst/` (feature F21, `rs/xs-rs/src/archive.rs`, documented in
`docs/archives.md` there). Tar formats go through `xct`, and ZIP, 7z and RAR through `xc`. This
file lists what would let xs-rs do more, or do it through one program.

The format matches [backlog.md](backlog.md): **Why**, **Scope**, **Done when**, a priority and a
size. Items already in [backlog.md](backlog.md) or [backlog-features.md](backlog-features.md) are
linked, not repeated.

## How xs-rs calls xc today

| Job | Command, run in the source directory or with the destination given |
|---|---|
| Pack a tar | `xct --force-local [--gzip\|--bzip2\|--xz\|--zstd] [--xattrs] [--acls] --create --format=posix --sparse --file OUT -- NAMES...` |
| Unpack a tar | `xct --force-local [codec] [--xattrs] [--acls] --extract --file IN [--skip-old-files] --directory DEST` |
| Pack a ZIP or 7z | `xc --progress auto\|never create --format F --overwrite OUT -- NAMES...` |
| Unpack a ZIP or 7z | `xc --progress auto\|never extract --overwrite --directory DEST IN` |

`OUT` and `IN` are `-` when the archive is on another host: xs-rs copies the stream over ssh.
xs-rs finds the programs through `XS_XC` and `XS_XCT`, beside its own executable, or on PATH.

## Why xct and not xc for tar

A probe on 2026-12-08 with `xc create` and `xc extract` on a tar.zst found that xc:

- dropped a `user.` extended attribute;
- extracted a 100 MiB sparse file fully allocated (204,800 blocks, against none in the source);
- kept modification times to the second;
- wrote the archive with mode 0600 while the umask was 022.

`xct --format=posix -S --xattrs` kept all four, and also kept hard links. xc's ZIP has the same
second-precision times and no hard links, which is ZIP's limit more than xc's.

---

### XS-1 — `xc create` keeps what `xct` keeps · P1 · M

**Why:** xs-rs needs two programs because only xct keeps Unix metadata. With one program, xs-rs
gets xc's progress bar for tar too, and users install one tool.

**Scope:** for tar formats, `xc create` writes POSIX (pax) headers with nanosecond times, xattrs
and ACLs (behind flags like xct's, or on by default), sparse files as holes, and hard links as
links. `xc extract` restores them. ZIP times survive to the second today; the NTFS extra field
(0x000a) would keep them to 100 ns.

**Done when:** a tree with a hard link, a 100 MiB hole, a `user.` xattr, a POSIX ACL and a
nanosecond mtime round-trips through `xc create` and `xc extract` unchanged, matching `xct`.

### XS-2 — A new archive's mode follows the umask · P1 · S

**Why:** `xc create out.tar.zst` writes the archive as 0600 (the temporary file's mode survives
the rename). A backup another user or a web server must read needs a `chmod` after every run.

**Scope:** create the temporary file with 0666 masked by the umask, or set that mode before the
rename. When replacing an existing archive with `--overwrite`, keeping the old file's mode is
also reasonable; pick one and document it.

**Done when:** with umask 022 a new archive is 0644, in a test.

### XS-3 — Extract without replacing, and without failing · P1 · S

**Why:** `xc extract` without `--overwrite` stops with "File exists" at the first file that is
already there. xs-rs's `--ignore-existing` means "pass it by and write the rest", which xct
offers as `--skip-old-files`, so xs-rs refuses `--unpack --ignore-existing` for ZIP and 7z.

**Scope:** a CLI flag such as `--skip-existing` that passes by existing files and reports how
many. This is the CLI end of EXT-5 ([backlog.md](backlog.md), conflict policies); it can land
first with the `Skip` policy alone.

**Done when:** extracting into a directory that already holds some of the members writes the
missing ones, leaves the others untouched, exits 0 and says how many it skipped.

### XS-4 — Create from an exact list of members · P1 · S

**Why:** xs-rs's filters (`--exclude`, `--include`, `--filter`, `--files-from`) decide which files
go in. xs-rs could walk the tree, apply its own rules and hand over the result, but `xc create`
only takes roots and recurses into them. xct already does this with
`--null --no-recursion -T -`.

**Scope:** `xc create OUT --files-from FILE|- [--null] [--no-recursion]`: names read from a file
or standard input, NUL-separated with `--null`, each stored as given, with directories added
without their contents under `--no-recursion`. The archive is standard output (`-`) at the same
time as the list is standard input, so the list must be read fully, or from a file, first. This
is a small, CLI-only slice of CRT-1 ([backlog.md](backlog.md)).

**Done when:** a list of 10,000 names, including names with newlines and a leading `-`,
produces an archive holding exactly those members, for tar, ZIP and 7z.

### XS-5 — Progress a program can read · P1 · M

**Why:** xs-rs shows its own progress (`--progress=json` for the GUI, a bar for people). While
xc runs, xs-rs can only pass xc's terminal bar through, and xct shows nothing at all. When the
archive goes to standard output there is no file to watch.

**Scope:** `--progress=json` on the CLI, writing one JSON object per line to standard error (or
to a file descriptor named with `--progress-fd=N`): bytes read from the source, bytes written to
the archive, the current member, members done, and a final record with totals and the exit
reason. Built on API-4 ([backlog.md](backlog.md), structured progress events). The same records
from xct (or from `xc` once XS-1 lands) would cover tar.

**Done when:** `xc --progress=json create - src | wc -c` prints a record at least every 250 ms
and a final record whose totals match the archive, and a test parses every line.

### XS-6 — Extract a ZIP from a stream · P2 · M

**Why:** unpacking a ZIP from another host, xs-rs first copies the whole archive beside the
destination, because `xc extract -` needs to seek in it. That costs disk space equal to the
archive, and the time to write it.

**Scope:** read a ZIP front to back from its local headers, as `bsdtar` and `funzip` do. Members
written with a data descriptor (sizes after the data) need their compressed stream's end to be
found by the codec. 7z keeps its index at the end and cannot be streamed; say so in the error.

**Done when:** `cat x.zip | xc extract - -C out` matches `xc extract x.zip -C out` for ZIPs from
xc, Info-ZIP, 7-Zip and Windows Explorer, including ones with data descriptors.

### XS-7 — A clear message for empty input · P2 · S

**Why:** when xs-rs unpacks a remote archive that does not exist, ssh's `cat` fails and xct
reads an empty stream. The user then sees "This does not look like a tar archive" under the real
error, which suggests a damaged file.

**Scope:** xc and xct say "no input: the archive is empty" for zero bytes, distinct from a stream
that is not an archive.

**Done when:** `xct -x -f - < /dev/null` and `xc extract - < /dev/null` print the new message and
exit non-zero.

### XS-8 — Release binaries xs-rs can ship beside itself · P1 · S

**Why:** xs-rs looks for `xc` and `xct` beside its own executable, so its release archives could
carry them, but only an x86-64 GNU/Linux build of xc exists. xs-rs builds for x86-64 and
aarch64 Linux (static musl), macOS and Windows, and runs on Raspberry Pis in the test lab.

**Scope:** static `xc` and `xct` builds for x86_64 and aarch64 musl, published as release assets
with checksums. macOS and Windows follow PLT-1 and PLT-4 ([backlog.md](backlog.md)); vendoring
libarchive and the codecs (PLT-2) is what makes a static build possible. Release artifacts in
general are PLT-3.

**Done when:** an aarch64 musl `xc` and `xct` from a release run on a Raspberry Pi 4 with nothing
else installed, and xs-rs's archive tests pass with them.

### XS-9 — Keep the commands above stable · P1 · S

**Why:** xs-rs builds the command lines in the table at the top. A renamed flag in xc breaks
xs-rs's `--pack` without any test in xc failing.

**Scope:** a CLI test in xc that runs each command in the table, including `-` for standard
input and output, `--` before member names, and names starting with `-`. Note the flags as a
contract in the CLI's documentation, and give a deprecation release before changing one.

**Done when:** the test is in `tests/cli.rs`, and changing any of those flags fails it.
