# Format and stream support

## `xc`

| Format | Create | List and extract | Stream support |
| --- | --- | --- | --- |
| tar | Built in | Built in | stdin and stdout |
| tar.gz | Built-in gzip filter | Built in | stdin and stdout |
| tar.bz2 | Built-in bzip2 filter | Built in | stdin and stdout |
| tar.bz3, tbz3 | Experimental bzip3 filter | Detects the bzip3 magic | stdin and stdout |
| tar.xz | Built-in xz filter via liblzma | Built in | stdin and stdout |
| tar.zst | Built-in Zstandard filter | Built in | stdin and stdout |
| tar.lz4, tlz4 | Built-in LZ4 filter, which takes no level | Built in | stdin and stdout |
| ZIP and ZIP64 | Libarchive with Deflate or stored entries | Libarchive | stdout creation only |
| 7z | Libarchive with solid LZMA2 | Libarchive, including non-solid LZMA2 | stdout creation only. Output may be staged |
| RAR | Optional RARLAB `rar` executable writes RAR5 | Libarchive reads legacy RAR and RAR5 | stdout creation only. Inputs and output are staged |
| Raw gz, bz2, xz, zst, lz4 | `xc compress` | `xc decompress`, not archive listing | stdin and stdout |
| Raw bz3 | Experimental `xc compress --format bz3` | `xc decompress`, not archive listing | stdin and stdout |

An explicit `--format` wins over the output suffix. Listing, extraction,
and raw decompression identify the input format from its bytes. ZIP, 7z,
and RAR reads need a named, seekable archive file and a UTF-8 locale. Use
`--format` to select one of those writers when sending its output to
stdout.

The [experimental bzip3 build](install.md#experimental-bzip3) uses upstream's
CLI file format, not its one-shot library frame. Each input is one stream.
For bzip3, `--level` sets the block size in MiB (1–511, default 16). A
thread needs about seven blocks of memory, so blocks of more than 290 MiB
need a `--memory-limit` above the default of 2 GiB. Reading needs as much as
writing, and is refused where the machine, or a configured limit, has less. Blocks
have individual checksums, but the file format has no footer or block
count, so it cannot detect truncation exactly at a block boundary.

xc reads ZIP members that are stored or compressed with Deflate, Deflate64, bzip2, LZMA, xz or
Zstandard, whatever the libarchive that it uses was built with. PPMd needs one that has it. A program with a ZIP
or 7z archive behind it opens as that archive. Split archives are unsupported. The RAR writer
does not accept symlinks. See [container details](container-backends.md)
for the differences in metadata, staging, and progress.

## What each format can do

Generated from `xc_core::capabilities` (`markdown_matrix`), the same data a
GUI queries and that request validation checks; a test fails when this table
and the code disagree (`XC_BLESS=1 cargo test -p xc-core --test capabilities`
rewrites it). It shows a build with every feature and every helper installed.
A GUI asks `Format::support()` for what this build and machine can do, or
`capabilities::of_archive` for an archive on disk; see [jobs](jobs.md#capabilities).

<!-- capabilities:begin -->
| Format | Create | List, extract, test | Levels (default) | Methods | Solid | Reads from | Writes to | Stores |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| tar | Yes | Yes | — | — | no | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.gz | Yes | Yes | 0–9 (6) | gzip | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.bz2 | Yes | Yes | 1–9 (6) | bzip2 | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.bz3 (experimental-bzip3) | Yes | Yes | 1–511 (16) MiB blocks | bzip3 | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.xz | Yes | Yes | 0–9 (6) | xz | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.zst | Yes | Yes | 0–22 (3) | zstd | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| tar.lz4 | Yes | Yes | — | lz4 | yes | any stream | any stream | mode, modified time, owner, symlinks, hardlinks, extended attributes |
| ZIP (libarchive) | Yes | Yes | 0–9 (6) | deflate, store | no | a seekable file | any stream | mode, modified time, symlinks |
| 7z (libarchive) | Yes | Yes | 0–9 (6) | lzma2 | yes | a seekable file | any stream, buffered | mode, modified time, symlinks |
| RAR (libarchive, rar-create) | With RARLAB `rar` | Yes | 0–5 (3) | rar5 | no | a seekable file | any stream, staged | mode, modified time |

These are only read, through libarchive, and need a seekable file:

| Format | File names | Needs |
| --- | --- | --- |
| Debian package | `.deb` | — |
| ar | `.ar`, `.a` | — |
| RPM package | `.rpm` | — |
| cpio | `.cpio` | — |
| Cabinet | `.cab` | — |
| LHA | `.lha`, `.lzh` | — |
| XAR | `.xar`, `.pkg` | — |
| ISO 9660 | `.iso` | — |
| tar.lz | `.tar.lz` | — |
| tar.lzma | `.tar.lzma`, `.tlz` | — |
| tar.Z | `.tar.z`, `.taz` | — |
| tar.lzo | `.tar.lzo`, `.tzo` | The program `lzop`, unless libarchive has it built in |
| tar.lrz | `.tar.lrz`, `.tlrz` | The program `lrzip`, unless libarchive has it built in |
| tar.grz | `.tar.grz` | The program `grzip`, unless libarchive has it built in |
<!-- capabilities:end -->

A job reads encrypted ZIP and 7z archives and writes encrypted ZIP. Encrypted
RAR and writing encrypted 7z (ENC-2) are not supported. Any tar can be
encrypted as a whole with age; see [encryption](encryption.md).

## Split archives

Name any volume of a split archive, and xc reads the whole of it:

| Volumes | Written by |
| --- | --- |
| `backup.7z.001`, `backup.7z.002`, …, and the same for any other format | 7-Zip, `xc create --volume-size` |
| `backup.z01`, `backup.z02`, …, `backup.zip` | Info-ZIP (`zip -s`), WinZip |
| `backup.part1.rar`, `backup.part2.rar`, …, and the older `backup.rar`, `backup.r00`, … | RAR |

All the volumes have to be in one folder under these names. When one is not there, xc says which. After
the last one it can tell only for ZIP, 7z and RAR.

`list`, `info`, `cat` and `grep` read the volumes where they are. `extract` and `test` first join them in a
temporary file, which needs as much free space as the volumes have (`TMPDIR` says where). `convert` makes one
file of a split archive. Changing one, and writing its manifest, are refused.

`xc create backup.7z folder/ --volume-size 2G` writes `backup.7z.001` and so on. The volumes joined with `cat`
are the ordinary archive. While it runs it needs room for the archive and one more volume. `--overwrite`
replaces a whole set, also one that had more volumes. `--split-size` is another thing: each of its
`.tar` files is an archive that can be read without the others.

xc can't write Info-ZIP's or RAR's kind of volumes. RAR sets were tested only with uncompressed volumes that
the tests write after the format's description, and sets from 7-Zip only as plain pieces, because neither
program was at hand.

## `xct`

| Tar format or filter | Support |
| --- | --- |
| GNU, ustar, v7, and POSIX/PAX | Create and read ordinary files, directories and links |
| Old GNU and PAX sparse | Read and write supported sparse records, including PAX 0.0, 0.1 and 1.0 |
| gzip, bzip2, xz, Zstandard | Native filters work with files and streams. For a compressed archive on stdin, specify the filter |
| bzip3 | With the experimental build, named reads detect `BZ3v1`. There is no bzip3 flag or `-a` suffix mapping. Use `-I bzip3` for explicit filtering with the external command |
| compress, lzip, lzma, lzop | Optional executable matching the selected legacy filter |
| User-supplied compression | `-I COMMAND` |
| Archive mutation | Single-volume uncompressed archives on named regular files, seekable RMT archives, or [local Linux tape](linux-tape.md). Concatenation preserves the input archives' end markers. Use `-i` to read past them. `--delete -f -` also supports a single uncompressed stream |
| Multiple volumes | Named GNU and POSIX/PAX volumes on regular files, local Linux tape devices, or RMT servers |
| Local Linux tape | [Record I/O for named devices](linux-tape.md), including single-volume mutation and verification and uncompressed multi-volume archives |
| ZIP, 7z, RAR | Use `xc` instead |

`xct` is a GNU tar 1.35 command-line compatibility preview. The
[compatibility inventory](xct-compatibility.md) describes option and
operation restrictions. The tar format does not in itself promise
matching behavior for a physical tape device, remote archive or
arbitrary metadata.

See the [shared archive interface](archive-engine.md) for the backend contracts and the [interoperability matrix](interoperability.md) for the independent programs and fixtures used to verify them.
