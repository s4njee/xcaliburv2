# What the built-in archive reader is made of

The Mac app and the Windows app have libarchive and its codecs in the program itself
(`build.rs`). On Linux they are the system's, and none of this is in our packages.

| Library | Version, and where it is pinned | Mac | Windows | Licence |
|---|---|---|---|---|
| libarchive | 3.8.10, SHA-256 in `xxplorer/scripts/fetch-libarchive.sh` | built in | built in | BSD-2-Clause. Two files of the `compress` format also carry BSD-3-Clause (UC Regents). BLAKE2: CC0 or Apache-2.0 |
| Zstandard | 1.6.0, `zstd-sys` in `Cargo.lock` | built in | built in | BSD-3-Clause |
| liblzma (XZ Utils) | 5.2.5, `lzma-sys` in `Cargo.lock` | built in | built in | public domain |
| zlib | 1.4, `libz-sys` in `Cargo.lock` | the system's | built in | Zlib |
| bzip2 | 1.0.8 as `libbz2-rs-sys` 0.2.7 in `Cargo.lock` | the system's | built in | bzip2-1.0.6 |

`deny.toml` allows each of these. BSD and bzip2 ask that their notice comes with the program:
libarchive's is `COPYING` in the fetched source, Zstandard's and bzip2's are in their crates.
`scripts/third-party-notices.py` collects them, with those of every other crate that is built in. The
Windows installer (`scripts/package-windows.ps1`) puts the file beside the program, and
`scripts/bundle-macos.sh` puts it in the app's `Contents/Resources`.

7-Zip and unrar are never included. They are used only if the person has installed them.
