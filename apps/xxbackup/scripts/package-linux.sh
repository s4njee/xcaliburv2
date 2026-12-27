#!/bin/sh
# Build the packages for Linux (QA-5): a tar, a .deb and an .rpm of the static command line and service,
# and a .deb and an .rpm of the desktop app. Beside them goes a list of the libraries in each program, as a
# CycloneDX SBOM. The programs have a list in themselves too, which `cargo audit bin` reads.
#
#   scripts/package-linux.sh OUTPUT [core|desktop]
#
# It needs dpkg-deb, rpmbuild, musl-gcc, the Rust target ARCH-unknown-linux-musl, and the versions of
# cargo-auditable and cargo-cyclonedx in packaging/tools.txt. The app uses the system's libraries, so the computer that builds it decides which is the oldest distribution for it.
#
# The same source and the same tools give the same bytes, wherever the source and the target folder are
# (SEC-9). SOURCE_DATE_EPOCH is the time of all files in the packages, or else that of the last commit.
# scripts/test-reproducible.sh builds twice and compares.
set -eu
[ "$(uname -s)" = Linux ] || { echo "this packs for Linux, on Linux" >&2; exit 1; }
[ $# -ge 1 ] || { echo "usage: $0 OUTPUT [core|desktop]" >&2; exit 2; }
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
suite=$(CDPATH='' cd -- "$root/../.." && pwd)
mkdir -p "$1"
output=$(CDPATH='' cd -- "$1" && pwd)
parts=${2:-core desktop}
arch=$(uname -m)
case $arch in
x86_64) deb_arch=amd64 ;;
aarch64) deb_arch=arm64 ;;
*) echo "no packages for $arch" >&2; exit 1 ;;
esac
version=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/xxbackup/Cargo.toml" | head -n 1)}
target=${CARGO_TARGET_DIR:-$suite/target}
musl=$arch-unknown-linux-musl
export CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=symbols
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git -C "$suite" log -1 --format=%ct)}
export SOURCE_DATE_EPOCH LC_ALL=C TZ=UTC
umask 022

# No paths of this computer in the programs, neither from Rust nor from C.
cargo_home=${CARGO_HOME:-$HOME/.cargo}
flags="" c_flags=""
# The last that fits counts, so the target folder comes after the source that it can be in.
for pair in "$cargo_home=/cargo" "$suite=/source" "$target=/target"; do
    flags="$flags${flags:+$(printf '\037')}--remap-path-prefix=$pair"
    c_flags="$c_flags -ffile-prefix-map=$pair"
done
export CARGO_ENCODED_RUSTFLAGS="$flags" CFLAGS="${CFLAGS:-}$c_flags" CXXFLAGS="${CXXFLAGS:-}$c_flags"

# The keys that the crate const-random puts in a program while it is built, which are for the hash maps of
# the app's X11 input method. Everybody who has the program has them anyway.
export CONST_RANDOM_SEED=xxbackup

# Another version of these tools may write other bytes.
installed=$(cargo install --list)
while read -r tool wanted; do
    if ! echo "$installed" | grep -qx "cargo-$tool v$wanted:"; then
        echo "this needs cargo-$tool $wanted: cargo install --locked cargo-$tool@$wanted" >&2
        exit 1
    fi
done < "$root/packaging/tools.txt"

url=https://github.com/s4njee/xcaliburv2
work=$(mktemp -d)
# cargo-cyclonedx writes a file beside the Cargo.toml of every crate in the suite.
bom=xxbackup-sbom-$$
trap 'rm -rf "$work"; find "$suite" -name target -prune -o -name "$bom.json" -exec rm -f {} +' 0
trap 'exit 1' HUP INT TERM

after='if [ -d /run/systemd/system ]; then
    systemctl daemon-reload || true
    systemctl try-restart xxbackupd.service || true
fi'
before='if [ -d /run/systemd/system ]; then
    systemctl disable --now xxbackupd.service || true
fi'

# In KiB, from the lengths of the files, because what they take on the disk differs between file systems.
size() {
    find "$1" -type f -printf '%s\n' | awk '{ sum += int(($1 + 1023) / 1024) } END { print sum + 0 }'
}

sbom() { # TARGET PROGRAM...
    triple=$1
    shift
    for program in "$@"; do
        cargo cyclonedx -q --manifest-path "$root/crates/$program/Cargo.toml" --format json --spec-version 1.5 \
            --no-build-deps --target "$triple" --override-filename "$bom"
        # The folder of the source must not be in it.
        sed "s#$suite#/source#g" "$root/crates/$program/$bom.json" > "$output/$program-$version-linux-$arch.cdx.json"
    done
}

pack() { # NAME TEXT DEB-DEPENDS RPM-REQUIRES RECOMMENDS
    tree=$work/$1
    licenses=$tree/usr/share/doc/$1
    mkdir -p "$licenses"
    install -m 644 "$suite/LICENSE-APACHE" "$suite/LICENSE-MIT" "$licenses/"
    find "$tree" -type d -exec chmod 755 {} +

    # The list of files first, because the one of dpkg is added below.
    (cd "$tree" && find . \( -type f -o -type l \) | sort | sed 's/^\.//; s#^\(/usr/share/man/.*\.1\)$#\1*#') > "$work/files"
    {
        printf 'Name: %s\nVersion: %s\nRelease: 1\nSummary: %s\n' "$1" "$version" "$2"
        printf 'License: MIT OR Apache-2.0\nURL: %s\n' "$url"
        # What it needs is written here, and nothing is looked for in the programs.
        printf 'AutoReqProv: no\n'
        for need in $4; do printf 'Requires: %s\n' "$need"; done
        for wish in $5; do printf 'Recommends: %s\n' "$wish"; done
        printf '%%description\n%s\n' "$2"
        if [ "$1" = xxbackup ]; then
            printf '%%post\n%s\n%%preun\nif [ "$1" = 0 ]; then\n%s\nfi\n' "$after" "$before"
        fi
        printf '%%install\ncp -a "%s/." "%%{buildroot}/"\n%%files\n' "$tree"
        cat "$work/files"
    } > "$work/$1.spec"
    rpmbuild -bb --quiet --target "$arch" --define "_topdir $work/rpm" --define "_rpmdir $output" \
        --define '_build_id_links none' --define '_buildhost localhost' \
        --define 'use_source_date_epoch_as_buildtime 1' --define 'clamp_mtime_to_source_date_epoch 1' \
        --define 'build_mtime_policy clamp_to_source_date_epoch' \
        --define 'debug_package %{nil}' --define '__os_install_post %{nil}' \
        --define '_rpmfilename %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm' "$work/$1.spec"

    find "$tree/usr/share/man" -name '*.1' -exec gzip -9n {} + 2>/dev/null || true
    mkdir "$tree/DEBIAN"
    {
        printf 'Package: %s\nVersion: %s-1\nArchitecture: %s\n' "$1" "$version" "$deb_arch"
        printf 'Maintainer: xxbackup contributors <noreply@xxbackup.invalid>\nSection: admin\nPriority: optional\n'
        printf 'Installed-Size: %s\nHomepage: %s\n' "$(size "$tree/usr")" "$url"
        [ -z "$3" ] || printf 'Depends: %s\n' "$3"
        [ -z "$5" ] || printf 'Recommends: %s\n' "$(echo "$5" | sed 's/ /, /g')"
        printf 'Description: %s\n' "$2"
    } > "$tree/DEBIAN/control"
    if [ "$1" = xxbackup ]; then
        printf '#!/bin/sh\nset -e\nif [ "$1" = configure ]; then\n%s\nfi\n' "$after" > "$tree/DEBIAN/postinst"
        printf '#!/bin/sh\nset -e\nif [ "$1" = remove ]; then\n%s\nfi\n' "$before" > "$tree/DEBIAN/prerm"
        chmod 755 "$tree/DEBIAN/postinst" "$tree/DEBIAN/prerm"
    fi
    dpkg-deb --root-owner-group --build "$tree" "$output/${1}_$version-1_$deb_arch.deb" >/dev/null
}

for part in $parts; do
    case $part in
    core)
        (cd "$suite" && cargo auditable build --locked --release --target "$musl" --target-dir "$target" -p xxbackup -p xxbackupd >&2)
        programs=$target/$musl/release
        for program in xxbackup xxbackupd; do
            if readelf -l "$programs/$program" | grep -q INTERP; then
                echo "$program is not static" >&2
                exit 1
            fi
        done
        sbom "$musl" xxbackup xxbackupd
        "$root/scripts/install-system.sh" core "$programs" "$work/xxbackup"
        name=xxbackup-$version-linux-$arch
        mkdir "$work/tar"
        cp -a "$work/xxbackup" "$work/tar/$name"
        install -m 644 "$suite/LICENSE-APACHE" "$suite/LICENSE-MIT" "$work/tar/$name/"
        tar -C "$work/tar" --owner=0 --group=0 --sort=name --mtime="@$SOURCE_DATE_EPOCH" \
            -cf "$work/$name.tar" "$name"
        gzip -9n < "$work/$name.tar" > "$output/$name.tar.gz"
        pack xxbackup "Backups with snapshots, stored as tar files" "" "" ""
        ;;
    desktop)
        (cd "$suite" && cargo auditable build --locked --release --target-dir "$target" -p xxbackup-desktop -p xxbackup-tray >&2)
        sbom "$arch-unknown-linux-gnu" xxbackup-desktop xxbackup-tray
        "$root/scripts/install-system.sh" desktop "$target/release" "$work/xxbackup-desktop"
        # Wayland and Vulkan are opened while the app runs, so nothing links to them.
        libc=$(ldd --version | sed -n '1s/.* //p')
        pack xxbackup-desktop "Desktop app for xxbackup" \
            "xxbackup, libc6 (>= $libc), libgcc-s1, libfontconfig1, libfreetype6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1, hicolor-icon-theme" \
            "xxbackup glibc>=$libc libgcc fontconfig freetype libxcb libxkbcommon libxkbcommon-x11 libwayland-client vulkan-loader hicolor-icon-theme" \
            "mesa-vulkan-drivers"
        ;;
    *) echo "there is no part $part" >&2; exit 2 ;;
    esac
done
ls -l "$output" >&2
