# Install xc and xct

The packaged target is **x86-64 GNU/Linux**. The bundle includes both
executables, section 1 man pages, and the archive format and GNU tar
compatibility guides. It links libarchive and the bundled codecs
statically and uses the operating system's C runtime. The macOS CI
workflow also checks the release build on Apple Silicon and Intel.

## Install from a bundle

Verify the checksum beside the archive before extracting. Use the
package version printed by the build in place of `VERSION`.

```sh
bundle=xc-VERSION-x86_64-unknown-linux-gnu
sha256sum -c "$bundle.tar.gz.sha256"
tar -xzf "$bundle.tar.gz"
prefix="$HOME/.local"
mkdir -p "$prefix"
cp -R "$bundle/bin" "$bundle/share" "$prefix/"
export PATH="$prefix/bin:$PATH"
xc --version
xct --version
man -M "$prefix/share/man" xc
man -M "$prefix/share/man" xct
```

This installs only under the chosen prefix. Choose an empty prefix if
you want to keep an older version separate. The installed documentation
is under `share/doc/xc`. The file `BUILD-INFO` there names the build OS,
Rust toolchain, direct ELF shared-library dependencies, and highest
glibc symbol version imported directly by each executable. That symbol
version is a lower bound, not an assurance that a bundle runs on a
different distribution. For a compatible bundle, build on the intended
distribution or an appropriately compatible older one and smoke-test
the result.

| Runtime dependency | What needs it |
| --- | --- |
| GNU libc and the system compiler runtime | Both executables |
| The OS UTF-8 locale, such as glibc’s `C.UTF-8` | ZIP, 7z and RAR filename conversion |
| RARLAB `rar` on PATH | Optional. Only for `xc` RAR creation |
| Legacy compression programs or a user command | Optional. Only for the external filter selected in `xct` |

Neither executable invokes GNU tar to perform its operations.
[Official RARLAB downloads](https://www.rarlab.com/download.htm).

## Build from source

For a system-library build, install the workspace Rust toolchain, a C
toolchain, pkg-config, and libarchive development files. On Debian or Ubuntu, the build packages include
`build-essential pkg-config libarchive-dev`.

```sh
cargo build --release --locked -p xc-cli --features system-libarchive
cargo install --path crates/xc-cli --locked --features system-libarchive
```

`cargo install` installs the binaries only. To install the man pages
and guides as well, use the bundle above.
[Cargo install reference](https://doc.rust-lang.org/cargo/commands/cargo-install.html).

### Build with pinned native libraries

Run these commands from the `xc` directory with CMake, make, curl,
pkg-config, tar, and a C toolchain available. Linux builds also use Perl.
The source manifest pins and verifies upstream releases for libarchive,
zlib, bzip2, XZ, Zstandard and LZ4, plus Expat for XAR and OpenSSL for
encrypted archives on Linux. The macOS build uses CommonCrypto.

```sh
export XC_STATIC_PREFIX="$PWD/target/xc-static"
scripts/build-static-deps.sh "$XC_STATIC_PREFIX"
export PKG_CONFIG_PATH="$XC_STATIC_PREFIX/lib/pkgconfig"
export LIBLZMA_STATIC=1
cargo build --release --locked -p xc-cli --features vendored-libarchive
```

Use the same feature and environment when building an application that
depends on `xc-core`. For a distribution build, select
`system-libarchive` from the consuming crate and use the distribution's
library and codec packages. This feature takes precedence when a build
enables both library features.

### Experimental bzip3

Install the [upstream bzip3 library](https://github.com/iczelia/bzip3) version
1.5.5 or newer with shared libraries and the `bzip3.pc` pkg-config file.
If it is installed under a custom prefix, make its `.pc` file visible via
`PKG_CONFIG_PATH` and its shared library visible to the runtime linker.

```sh
cargo install --path crates/xc-cli --locked --features experimental-bzip3
```

The build is opt-in and links libbzip3 dynamically. It does not need the
standalone `bzip3` command at runtime. The default bundle does not enable it.

## Build and verify a bundle

The bundle recipe also uses Python 3, GNU tar, gzip, binutils
(`readelf`), and coreutils. The smoke test uses groff to render both man
pages and runs the installed binaries from a temporary prefix.

```sh
archive=$(scripts/package-linux.sh)
scripts/smoke-linux-package.sh "$archive"
```

The default output directory is `target/dist`. Pass a directory as the
first argument to change it. The outer tar and gzip metadata are
normalized. Set `SOURCE_DATE_EPOCH` to a nonnegative Unix timestamp to
choose the archive timestamp. This does not promise that the Rust
compilation itself is bit-for-bit reproducible.

The Linux CI workflow builds and smoke-tests the bundle on Ubuntu
24.04. The smoke test checks archive operations with PATH restricted to
the installed binaries, renderable manuals, and RAR reads without a
helper. RAR creation is checked if the optional executable is
available. The runtime check reruns the archive operations in a fresh Ubuntu 24.04
container. The release linker check examines each executable’s shared
libraries.
