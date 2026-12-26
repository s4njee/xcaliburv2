#!/bin/sh
# Installs a pinned version of a program that tests need, from its official release.
#
#   scripts/install-tool.sh TOOL FOLDER
#
# CI and the development container (.devcontainer/xc) use the same versions through this. The programs
# go to FOLDER/bin and libraries to FOLDER/lib. Every download has to match its checksum here.
set -eu

if [ "$#" -ne 2 ]; then
    printf 'Usage: %s libarchive|gnutar|bzip3|7zip|age|rage|nextest|just folder\n' "$0" >&2
    exit 2
fi
tool=$1
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
mkdir -p -- "$2/bin"
prefix=$(CDPATH='' cd -- "$2" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM
cd -- "$work"

machine=$(uname -m)
# by_machine FOR_X86_64 FOR_ARM64
by_machine() {
    case $machine in
        x86_64) printf '%s' "$1" ;;
        aarch64 | arm64) printf '%s' "$2" ;;
        *)
            printf 'install-tool: %s has no pinned release for %s\n' "$tool" "$machine" >&2
            exit 1
            ;;
    esac
}

# fetch SHA256 URL... unpacks the archive here.
fetch() {
    "$here/fetch.sh" "$1" "$work/download" "$2" ${3+"$3"} ${4+"$4"}
    tar -xf download
}

build() {
    ./configure --prefix="$prefix" "$@"
    make -j"$(nproc)"
    make install
}

github=https://github.com
case $tool in
    libarchive)
        fetch a3dc0872b1b39da34dc18ef1b944f0f11ffd37425d70ae04be679279f1cf43d2 \
            "$github/libarchive/libarchive/releases/download/v3.8.11/libarchive-3.8.11.tar.xz"
        cd libarchive-3.8.11
        build --disable-static
        ;;
    gnutar)
        # Signed by its maintainer, key 325F650C4C2B6AD5 8807327A3602B07F55D0C732. ftp.gnu.org is slow
        # or down at times.
        fetch 4d62ff37342ec7aed748535323930c7cf94acf71c3591882b26a7ea50f3edc16 \
            https://ftp.gnu.org/gnu/tar/tar-1.35.tar.xz \
            https://mirrors.kernel.org/gnu/tar/tar-1.35.tar.xz \
            https://mirrors.ocf.berkeley.edu/gnu/tar/tar-1.35.tar.xz
        cd tar-1.35
        # configure refuses to run as root without this, which only a container's build does.
        if [ "$(id -u)" -eq 0 ]; then export FORCE_UNSAFE_CONFIGURE=1; fi
        build --disable-nls --with-posix-acls --without-selinux
        ;;
    bzip3)
        fetch dc3bd8237178e1a2b99d8dcf1f4aeb3593c723788a9863606e121b40784e596d \
            "$github/iczelia/bzip3/releases/download/1.5.5/bzip3-1.5.5.tar.gz"
        cd bzip3-1.5.5
        # By default it is built for this processor, and the next runner can have another.
        build --disable-static --disable-arch-native
        ;;
    7zip)
        sha=$(by_machine 2b539cf067b2ad48e1baa5093dbaa8818b73542d1222a0ffde9dc5f2922ea62e \
            edcc408aacce77da5223728f2eceb5e9f6dc713b8a9df934ad21e2a7f7560627)
        arch=$(by_machine x64 arm64)
        fetch "$sha" "$github/ip7z/7zip/releases/download/26.06/7z2606-linux-$arch.tar.xz"
        # The Linux archive has no module for self-extracting archives; the installer of the same release
        # does. 7zz finds the module beside it only when it is run by its full path.
        "$here/fetch.sh" 5e38f80c3752de43887e7a99ad10668c14bf64dcc929a636510b54616ea7dec7 setup.exe \
            "$github/ip7z/7zip/releases/download/26.06/7z2606.exe"
        ./7zz e -bso0 -bsp0 setup.exe 7zCon.sfx
        mkdir -p "$prefix/lib/7zip"
        install 7zz "$prefix/lib/7zip/7zz"
        install -m 644 7zCon.sfx "$prefix/lib/7zip/7zCon.sfx"
        for name in 7z 7zz; do
            printf '#!/bin/sh\nexec "%s" "$@"\n' "$prefix/lib/7zip/7zz" > "$prefix/bin/$name"
            chmod 755 "$prefix/bin/$name"
        done
        ;;
    age)
        sha=$(by_machine 63d2f666efd5456eff86c956449ecb322f2b6eb6c5a5af4714ebb318650867cd \
            2d6f8a8c3eb30f365103993601a71fce71e57eeccf6a4c43c42192f899eab436)
        arch=$(by_machine amd64 arm64)
        fetch "$sha" "$github/FiloSottile/age/releases/download/v1.4.0/age-v1.4.0-linux-$arch.tar.gz"
        install age/age* "$prefix/bin/"
        ;;
    rage)
        sha=$(by_machine b1b17f1be957953f92540527cbf1deca282a58cba780221d5762483580d4a7af \
            f48eac81b9cfd73955e5290626ced1880a7a1191151e67e63520b5a59b19f614)
        arch=$(by_machine x86_64 arm64)
        fetch "$sha" "$github/str4d/rage/releases/download/v0.13.0/rage-v0.13.0-$arch-linux.tar.gz"
        install rage/rage rage/rage-keygen "$prefix/bin/"
        ;;
    nextest)
        sha=$(by_machine 4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31 \
            991bd6d0abb41769429936b95e3ae3f925e61a6098cc205d73aca3b1bffabe80)
        arch=$(by_machine x86_64 aarch64)
        fetch "$sha" "$github/nextest-rs/nextest/releases/download/cargo-nextest-0.9.154/cargo-nextest-0.9.154-$arch-unknown-linux-gnu.tar.gz"
        install cargo-nextest "$prefix/bin/"
        ;;
    just)
        sha=$(by_machine c8f0c3c43a4ad4061857a491dce23427f2828f24cff2ebb6dd8d8024ba79a131 \
            0f87f3faa0b6de4316e75e599543d9011476299702015191ad085870466125ca)
        arch=$(by_machine x86_64 aarch64)
        fetch "$sha" "$github/casey/just/releases/download/1.60.0/just-1.60.0-$arch-unknown-linux-musl.tar.gz"
        install just "$prefix/bin/"
        ;;
    *)
        printf 'install-tool: no tool is called %s\n' "$tool" >&2
        exit 2
        ;;
esac
