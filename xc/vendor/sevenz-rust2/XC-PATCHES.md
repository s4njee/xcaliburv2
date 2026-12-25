XC uses the [sevenz-rust2 0.21.6](https://crates.io/crates/sevenz-rust2/0.21.6)
sources under Apache-2.0. The crates.io archive SHA-256 is
`b7e6633e9d494e3b8e69b6e806cd76fb19e5d60b7aedcf35ac051e78c4f0c27c`.

XC adds per-operation bounds for header and decoder allocation, checks
LZMA decoder memory, removes the process-wide cache of derived AES keys,
and clears password and cipher storage when it is dropped.

For writing encrypted archives, XC adds `ArchiveWriter::push_encoded`, which
takes a block that the caller compresses. The key derivation has 2^19 rounds,
as in 7-Zip, where upstream has 2^8, and the header gets an initialization
vector of its own. AES works on 64 KiB at a time instead of 16 bytes.

`BlockDecoder::for_each_entries` gave files the contents of their neighbors
when an empty file or a folder was listed between them.

The list of empty files was a byte short when the last ones were folders, and
a CRC of 0 was left out after being announced; other programs refused both.
