#!/usr/bin/env bash
# E0 corpus (plan-extract.md §10): a small, awkward source tree packed in every format the
# installed tools can write. Formats whose tool is missing are skipped with a note.
#   spikes/extract-libarchive/make-corpus.sh OUT_DIR
set -uo pipefail
out=$(mkdir -p "$1" && cd "$1" && pwd)
src="$out/src/tree"
rm -rf "$out/src" "$out/a"
mkdir -p "$src/sub/deeper" "$src/empty" "$out/a"
printf 'hello\n' > "$src/hello.txt"
printf 'unicode\n' > "$src/sub/ünïcödé — 日本語.txt"
printf 'newline\n' > "$src/sub/$(printf 'new\nline')"
head -c 5000000 /dev/urandom > "$src/sub/deeper/random.bin"
seq 1 200000 > "$src/sub/numbers.txt"
ln -s ../hello.txt "$src/sub/link-to-hello"
ln "$src/hello.txt" "$src/sub/hard-hello.txt"
PW=correct-horse

have() { command -v "$1" >/dev/null || { echo "skip: $1 not installed ($2)"; return 1; }; }
mk() { # NAME COMMAND...
    local name=$1; shift
    (cd "$out/src" && "$@") >/dev/null 2>"$out/a/$name.err" && rm -f "$out/a/$name.err" ||
        echo "failed: $name ($(head -1 "$out/a/$name.err"))"
}

# zip family
have zip zip && {
    mk tree.zip zip -qry "$out/a/tree.zip" tree
    mk tree-store.zip zip -qry0 "$out/a/tree-store.zip" tree
    mk tree-zipcrypto.zip zip -qry -P "$PW" "$out/a/tree-zipcrypto.zip" tree
    mk tree-split.zip zip -qry -s 2m "$out/a/tree-split.zip" tree
}
have 7z 7zip && {
    # No `zip` on the owner's machine: 7-Zip and bsdtar write the zip variants instead.
    [[ -f "$out/a/tree.zip" ]] || mk tree.zip 7z a -tzip "$out/a/tree.zip" tree
    [[ -f "$out/a/tree-store.zip" ]] || mk tree-store.zip 7z a -tzip -mx0 "$out/a/tree-store.zip" tree
    [[ -f "$out/a/tree-zipcrypto.zip" ]] ||
        mk tree-zipcrypto.zip 7z a -tzip -mem=ZipCrypto -p"$PW" "$out/a/tree-zipcrypto.zip" tree
    mk tree-deflate64.zip 7z a -tzip -mm=Deflate64 "$out/a/tree-deflate64.zip" tree
    mk tree-bzip2.zip 7z a -tzip -mm=BZip2 "$out/a/tree-bzip2.zip" tree
    mk tree-lzma.zip 7z a -tzip -mm=LZMA "$out/a/tree-lzma.zip" tree
    mk tree-aes.zip 7z a -tzip -mem=AES256 -p"$PW" "$out/a/tree-aes.zip" tree
    mk tree.7z 7z a -t7z "$out/a/tree.7z" tree
    mk tree-ppmd.7z 7z a -t7z -m0=PPMd "$out/a/tree-ppmd.7z" tree
    mk tree-bzip2.7z 7z a -t7z -m0=BZip2 "$out/a/tree-bzip2.7z" tree
    mk tree-bcj2.7z 7z a -t7z -mf=BCJ2 "$out/a/tree-bcj2.7z" tree
    mk tree-aes.7z 7z a -t7z -p"$PW" "$out/a/tree-aes.7z" tree
    mk tree-aes-headers.7z 7z a -t7z -p"$PW" -mhe=on "$out/a/tree-aes-headers.7z" tree
    mk tree-split.7z 7z a -t7z -v2m "$out/a/tree-split.7z" tree
}
# tar family (bsdtar writes them all)
have bsdtar libarchive && {
    for f in "tar:" "tar.gz:-z" "tar.zst:--zstd" "tar.xz:-J" "tar.bz2:-j" "tar.lz4:--lz4" \
        "tar.lzma:--lzma" "tar.lz:--lzip" "tar.Z:-Z"; do
        ext=${f%%:*} flag=${f#*:}
        mk "tree.$ext" bsdtar -cf "$out/a/tree.$ext" $flag tree
    done
    mk tree-bsdtar.zip bsdtar -cf "$out/a/tree-bsdtar.zip" --format zip tree
    mk tree.cpio bsdtar -cf "$out/a/tree.cpio" --format cpio tree
    mk tree.iso bsdtar -cf "$out/a/tree.iso" --format iso9660 tree
    mk tree.xar bsdtar -cf "$out/a/tree.xar" --format xar tree
}
# single compressed files
cp "$src/sub/numbers.txt" "$out/a/numbers.txt"
for c in "gz:gzip -kf" "zst:zstd -qkf" "xz:xz -kf" "bz2:bzip2 -kf" "lz4:lz4 -qf" "lzma:xz --format=lzma -kf"; do
    ext=${c%%:*} cmd=${c#*:}
    tool=${cmd%% *}
    have "$tool" "$tool" && (cd "$out/a" && $cmd numbers.txt $([[ $tool == lz4 ]] && echo numbers.txt.lz4)) >/dev/null 2>&1
done
rm -f "$out/a/numbers.txt"
# packages
have ar binutils && {
    d=$(mktemp -d)
    printf '2.0\n' > "$d/debian-binary"
    (cd "$out/src" && bsdtar -cf "$d/data.tar.zst" --zstd tree) && (cd "$d" && bsdtar -cf control.tar.zst --zstd debian-binary)
    (cd "$d" && ar rc "$out/a/tree.deb" debian-binary control.tar.zst data.tar.zst)
    (cd "$src" && ar rc "$out/a/tree.a" hello.txt sub/numbers.txt)
    rm -rf "$d"
}
# Hostile: a path that climbs out, an absolute path, and a symlink pointing out.
have bsdtar libarchive && {
    d=$(mktemp -d)
    mkdir -p "$d/x"
    printf 'evil\n' > "$d/x/evil.txt"
    ln -s /etc/passwd "$d/x/outside-link"
    (cd "$d/x" && bsdtar -cf "$out/a/hostile-dotdot.tar" -s ',^,../../,' evil.txt)
    (cd "$d/x" && bsdtar -cPf "$out/a/hostile-absolute.tar" -s ',^,/tmp/xx-evil-,' evil.txt)
    (cd "$d/x" && bsdtar -cf "$out/a/hostile-symlink.tar" outside-link)
    rm -rf "$d"
}
ls -1 "$out/a" | grep -v '\.err$' | wc -l | xargs echo "archives:"
