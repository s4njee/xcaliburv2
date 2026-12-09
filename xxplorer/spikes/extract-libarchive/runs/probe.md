libarchive libarchive 3.8.11
| file | format | filters | members | unpacked | time | encrypted | result |
|---|---|---|---|---|---|---|---|
| hostile-absolute.tar | POSIX ustar format (Tar) |  | 1 | 5 | 0 ms | None | ok |
| hostile-dotdot.tar | POSIX ustar format (Tar) |  | 1 | 5 | 0 ms | None | ok |
| hostile-symlink.tar | POSIX ustar format (Tar) |  | 1 | 0 | 0 ms | None | ok |
| numbers.txt.bz2 | raw (Raw) | bzip2 | 1 | 1288895 | 13 ms | None | ok |
| numbers.txt.gz | raw (Raw) | gzip | 1 | 1288895 | 2 ms | None | ok |
| numbers.txt.lz4 | raw (Raw) | lz4 | 1 | 1288895 | 1 ms | None | ok |
| numbers.txt.lzma | raw (Raw) | lzma | 1 | 1288895 | 7 ms | None | ok |
| numbers.txt.xz | raw (Raw) | xz | 1 | 1288895 | 7 ms | None | ok |
| numbers.txt.zst | raw (Raw) | zstd | 1 | 1288895 | 1 ms | None | ok |
| tree.7z | 7-Zip (SevenZip) |  | 11 | 6288929 | 11 ms | Some(false) | ok |
| tree.a | ar (GNU/SVR4) (Ar) |  | 2 | 1288901 | 1 ms | None | ok |
| tree-aes.7z | 7-Zip (SevenZip) |  | 5 | 0 | 0 ms | Some(true) | Not supported by libarchive: The file content is encrypted, but currently not supported |
| tree-aes-headers.7z | 7-Zip (SevenZip) |  | 0 | 0 | 0 ms | Some(true) | Not supported by libarchive: The archive header is encrypted, but currently not supported |
| tree-aes.zip | ZIP 5.1 (aes) (Zip) |  | 3 | 0 | 0 ms | Some(true) | This archive needs a password |
| tree-bcj2.7z | 7-Zip (SevenZip) |  | 11 | 6288929 | 15 ms | Some(false) | ok |
| tree-bsdtar.zip | ZIP 2.0 (deflation) (Zip) |  | 11 | 6288923 | 4 ms | Some(false) | ok |
| tree-bzip2.7z | 7-Zip (SevenZip) |  | 11 | 6288929 | 179 ms | Some(false) | ok |
| tree-bzip2.zip | ZIP 1.0 (uncompressed) (Zip) |  | 11 | 6288929 | 26 ms | Some(false) | ok |
| tree.cpio | POSIX octet-oriented cpio (Cpio) |  | 11 | 6288923 | 1 ms | None | ok |
| tree.deb | ar (GNU/SVR4) (Ar) |  | 3 | 5077643 | 1 ms | None | ok |
| tree-deflate64.zip | ZIP 2.1 (deflation-64-bit) (Zip) |  | 10 | 5000026 | 3 ms | Some(false) | Not supported by libarchive: Unsupported ZIP compression method (9: deflation-64-bit) |
| tree.iso | ISO9660 with Rockridge extensions (Iso) |  | 12 | 6288917 | 1 ms | None | ok |
| tree-lzma.zip | ZIP 1.0 (uncompressed) (Zip) |  | 11 | 6288929 | 10 ms | Some(false) | ok |
| tree-ppmd.7z | 7-Zip (SevenZip) |  | 11 | 6288929 | 1284 ms | Some(false) | ok |
| tree-split.7z.001 | 7-Zip (SevenZip) |  | 0 | 0 | 0 ms | Some(false) | Damaged archive: Seek error |
| tree-split.7z.002 | raw (Raw) |  | 0 | 0 | 0 ms | None | Not an archive: not an archive or a compressed file |
| tree-split.7z.003 | raw (Raw) |  | 0 | 0 | 0 ms | None | Not an archive: not an archive or a compressed file |
| tree-store.zip | ZIP 1.0 (uncompressed) (Zip) |  | 11 | 6288929 | 5 ms | Some(false) | ok |
| tree.tar | POSIX pax interchange format (Tar) |  | 11 | 6288917 | 1 ms | None | ok |
| tree.tar.bz2 | POSIX pax interchange format (Tar) | bzip2 | 11 | 6288917 | 182 ms | None | ok |
| tree.tar.gz | POSIX pax interchange format (Tar) | gzip | 11 | 6288917 | 2 ms | None | ok |
| tree.tar.lz | POSIX pax interchange format (Tar) | lzip | 11 | 6288917 | 81 ms | None | ok |
| tree.tar.lz4 | POSIX pax interchange format (Tar) | lz4 | 11 | 6288917 | 2 ms | None | ok |
| tree.tar.lzma | POSIX pax interchange format (Tar) | lzma | 11 | 6288917 | 81 ms | None | ok |
| tree.tar.xz | POSIX pax interchange format (Tar) | xz | 11 | 6288917 | 9 ms | None | ok |
| tree.tar.Z | POSIX pax interchange format (Tar) | compress (.Z) | 11 | 6288917 | 32 ms | None | ok |
| tree.tar.zst | POSIX pax interchange format (Tar) | zstd | 11 | 6288917 | 3 ms | None | ok |
| tree.xar | xar (Xar) |  | 11 | 6288917 | 10 ms | None | ok |
| tree.zip | ZIP 1.0 (uncompressed) (Zip) |  | 11 | 6288929 | 5 ms | Some(false) | ok |
| tree-zipcrypto.zip | ZIP 2.0 (uncompressed) (Zip) |  | 3 | 0 | 0 ms | Some(true) | This archive needs a password |
| Akira 08.cbr | RAR (Rar) |  | 71 | 6717747 | 29 ms | Some(false) | ok |
| PSX 1.3.rar | RAR (Rar) |  | 19 | 2900691 | 10 ms | Some(false) | ok |

## with --password
libarchive libarchive 3.8.11
| file | format | filters | members | unpacked | time | encrypted | result |
|---|---|---|---|---|---|---|---|
| tree-aes.7z | 7-Zip (SevenZip) |  | 5 | 0 | 0 ms | Some(true) | Not supported by libarchive: The file content is encrypted, but currently not supported |
| tree-aes-headers.7z | 7-Zip (SevenZip) |  | 0 | 0 | 0 ms | Some(true) | Not supported by libarchive: The archive header is encrypted, but currently not supported |
| tree-aes.zip | ZIP 5.1 (aes) (Zip) |  | 11 | 6288929 | 44 ms | Some(true) | ok |
| tree-zipcrypto.zip | ZIP 2.0 (uncompressed) (Zip) |  | 11 | 6288929 | 49 ms | Some(true) | ok |
