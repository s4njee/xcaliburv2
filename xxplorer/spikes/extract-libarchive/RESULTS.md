# Spike E0.1: reading every common archive through the system libarchive — results

plan-extract.md §11 E0. Run 2026-12-01 against libarchive 3.8.11 (Arch's package, which pacman
depends on), through the hand-written binding in `crates/xx-archive` (no new crates). Corpus:
`make-corpus.sh` (47 archives of one awkward tree: non-ASCII and newline names, a symlink, a
hard link, an empty folder, a 5 MB random file) plus three real RAR4 files from the owner's
array, read only. Raw table: `runs/probe.md`.

**Verdict: libarchive reads everything common, with two fixes in the binding and three gaps for
the fallback.**

## Reads correctly (every member, every byte)

| Family | Variants checked |
|---|---|
| zip | Deflate, stored, BZip2, LZMA (7-Zip and bsdtar writers); ZipCrypto and AES-256 with the password |
| 7z | LZMA2, PPMd, BZip2, BCJ2 |
| RAR | RAR4: three real archives (a `.cbr` of 71 pages, two `.rar`) |
| tar | plain, gzip, zstd, xz, bzip2, lz4, lzma, lzip, compress (`.Z`) |
| single file | `.gz`, `.zst`, `.xz`, `.bz2`, `.lz4`, `.lzma` (libarchive's raw format) |
| others | cpio, ISO 9660 + Rock Ridge, ar, `.deb`, xar |

## Fixed in the binding

1. **Names other than ASCII failed** ("a member has no name"): libarchive converts names
   through the thread's locale, and Rust programs run in "C". The reader now switches *its own
   thread* to a UTF-8 `LC_CTYPE` (`newlocale` + `uselocale`) around each header read; the
   process locale and the UI's threads are untouched.
2. **A gzipped text file was read as "mtree"**: `support_format_all` includes mtree, which
   accepts any text and produced 200,000 bogus entries. The reader now enables the named
   formats (7zip, ar, cab, cpio, iso9660, lha, rar, rar5, tar, xar, zip) plus raw, and accepts
   raw only when a compression filter decoded it (so `.7z.002` is no longer "raw").

## Gaps → the external fallback (E5)

| Case | libarchive says |
|---|---|
| 7z with encrypted contents | "The file content is encrypted, but currently not supported" |
| 7z with encrypted headers (`-mhe`) | "The archive header is encrypted, but currently not supported" |
| zip using Deflate64 (method 9; Windows Explorer writes it for big zips) | "Unsupported ZIP compression method (9: deflation-64-bit)" |

Encrypted RAR couldn't be tested (no free tool writes one); libarchive's documentation says it
doesn't decrypt RAR, so it goes to the fallback too. RAR5 had no real sample on the machine; E1's
tests generate stored RAR5 (and RAR4) archives in code.

**Split 7z** (`.7z.001…`) needs the volumes opened together (`Reader::open_volumes`, E4); the
first volume alone fails with "Seek error".

## Speed (decode only, no writing)

`/usr/share/icons` (505 MB, 85 k files) packed four ways; libarchive decode vs `7z t`:

| Archive | 7-Zip | libarchive |
|---|---|---|
| `.tar.zst` (63 MB) | 0.20 s | 0.22 s |
| `.tar.gz` (74 MB) | 0.73 s | 0.31 s |
| `.zip` (1.4 GB, links followed) | 16.3 s | 9.2 s |
| `.7z` (175 MB, links followed) | 2.0 s | 5.2 s |

libarchive is as fast or faster everywhere except 7z, where 7-Zip decodes LZMA2 on several
threads. Acceptable for v1; a very large `.7z` could go to the `7z` fallback by choice later
(plan-extract §12). The M6 Rust readers aren't compared here: E1 replaces them behind the same
safety code, and its end-to-end tests compare the two on the same archives before removing them.

## Decisions

- **Backend:** the system libarchive through `crates/xx-archive`'s own small binding
  (`#[link(name = "archive")]`, 40 declarations, one module of unsafe code). No
  `compress-tools` or `-sys` crate: neither is in the lockfile, and the per-entry control §6
  needs is exactly the raw API.
- **Reading moves to libarchive for every format;** the Rust codecs stay for Compress.

## Reproduce

```bash
spikes/extract-libarchive/make-corpus.sh /tmp/corpus
cargo run --release -p xx-archive --example archive-probe -- /tmp/corpus/a/*
cargo run --release -p xx-archive --example archive-probe -- --password correct-horse /tmp/corpus/a/*aes*
```
