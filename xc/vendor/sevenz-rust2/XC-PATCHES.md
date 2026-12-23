XC uses the [sevenz-rust2 0.21.6](https://crates.io/crates/sevenz-rust2/0.21.6)
sources under Apache-2.0. The crates.io archive SHA-256 is
`b7e6633e9d494e3b8e69b6e806cd76fb19e5d60b7aedcf35ac051e78c4f0c27c`.

XC adds per-operation bounds for header and decoder allocation, checks
LZMA decoder memory, removes the process-wide cache of derived AES keys,
and clears password and cipher storage when it is dropped.
