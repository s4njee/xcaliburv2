#!/bin/sh
# Restore a trusted v1 snapshot using stock Unix tools.
set -eu
export LC_ALL=C TZ=UTC0
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
warn() { printf 'warning: %s\n' "$*" >&2; }

repo=.
identity=
while [ "$#" -gt 1 ]; do
    case $1 in
        --repo) repo=$2 ;;
        --identity) identity=$2 ;;
        *) fail "Unknown option $1" ;;
    esac
    shift 2
done
[ "$#" -eq 1 ] && [ -n "$1" ] || fail 'Usage: restore.sh [--repo DIR] [--identity FILE] TARGET'
case $1 in /*) target=$1 ;; *) target=$PWD/$1 ;; esac
case $repo in /*) ;; *) repo=$PWD/$repo ;; esac

# Command substitution strips trailing newlines. Print a sentinel after the
# physical path and remove it after the substitution.
physical_dir() (
    CDPATH='' cd -P -- "$1" && printf '%s.' "$PWD"
)
case $0 in */*) kit_path=${0%/*} ;; *) kit_path=. ;; esac
kit=$(physical_dir "${kit_path:-/}")
kit=${kit%.}
repo=$(physical_dir "$repo")
repo=${repo%.}
while [ "$target" != / ] && [ "$target" != "${target%/}" ]; do
    target=${target%/}
done
parent_path=${target%/*}
parent=$(physical_dir "${parent_path:-/}")
parent=${parent%.}
target=${parent%/}/${target##*/}
case $target in "$repo"|"${repo%/}"/*) fail 'Target lies inside the repository' ;; esac
[ ! -e "$target" ] && [ ! -L "$target" ] || fail 'Target already exists'
snapshot=$repo/snapshots/@SNAPSHOT_ID@
suffix=
if [ -f "$snapshot/snapshot.json.age" ]; then
    [ -n "$identity" ] || fail 'An age identity is required'
    suffix=.age
fi
[ -f "$snapshot/snapshot.json$suffix" ] || fail 'Snapshot is incomplete'

for tool in tar od awk cmp b3sum mktemp mv mkdir rm cp cat ln stat chown chmod date touch mkfifo rmdir; do
    command -v "$tool" >/dev/null || fail "Missing tool $tool"
done
case $(tar --version) in
    *'GNU tar'*) gnu=yes ;;
    *bsdtar*) gnu=no ;;
    *) fail 'GNU tar or bsdtar is required' ;;
esac

scratch=$(mktemp -d "$parent/.xxbackup-XXXXXXXX")
trap 'chmod -R u+rwx "$scratch" 2>/dev/null || :; rm -rf "$scratch"' 0
trap 'exit 1' HUP INT TERM
tree=$scratch/tree
mkdir "$tree" "$scratch/parts" "$scratch/seen"
files=$scratch/files.b3
if [ -n "$suffix" ]; then
    command -v age >/dev/null || fail 'Missing tool age'
    age -d -i "$identity" -o "$files" "$snapshot/files.b3.age"
else
    cp "$snapshot/files.b3" "$files"
fi

safe_path() {
    case $1 in ''|/*|*/|*//*) fail 'Invalid relative path in kit' ;; esac
    case /$1/ in */./*|*/../*) fail 'Dot component in kit path' ;; esac
}

safe_parent() {
    rest=$2
    base=$1
    while [ "$rest" != "${rest#*/}" ]; do
        base=$base/${rest%%/*}
        [ ! -L "$base" ] || fail 'Symlink in path prefix'
        rest=${rest#*/}
    done
}

# Convert each NUL-terminated field into a line of printf %b byte escapes.
encode_list() {
    od -An -v -tu1 "$1" >"$scratch/decimal"
    awk -v escape="$2" '
        {
            for (i=1; i<=NF; i++) {
                n=$i+0
                if (n == 0) { print ""; pending=0; continue }
                if (escape && (n==42 || n==63 || n==91 || n==92)) printf "\\0134"
                printf "\\0%03o", n
                pending=1
            }
        }
        END { if (pending) exit 1 }
    ' "$scratch/decimal"
}
open_list() {
    encode_list "$1" "${2:-0}" >"$scratch/list" || fail "Invalid list $1"
    exec 3<"$scratch/list"
}
field() {
    IFS= read -r octal <&3 || return 1
    value=$(printf '%b.' "$octal")
    value=${value%.}
}
required() { field || fail 'Truncated restore record'; }
valid_id() {
    case $1 in ''|*[!0-9a-f]*) fail 'Invalid part or chunk ID' ;; esac
    [ "${#1}" -eq 64 ] || fail 'Invalid part or chunk ID'
}

: >"$scratch/expected"
while IFS= read -r part; do
    case $part in parts/*/*.tar|parts/*/*.tar.zst|parts/*/*.tar.age|parts/*/*.tar.zst.age) ;; *) fail 'Invalid part object' ;; esac
    name=${part##*/}
    shard=${part#parts/}
    shard=${shard%%/*}
    part_id=${name%%.*}
    valid_id "$part_id"
    [ "${#shard}" -eq 2 ] && [ "$part" = "parts/$shard/$name" ] || fail 'Invalid part path'
    case $part_id in "$shard"*) ;; *) fail 'Part shard mismatch' ;; esac
    case $part in *.age) [ -n "$suffix" ] || fail 'Unexpected age part' ;; esac
    printf '%s  %s\n' "$part_id" "$part" >>"$scratch/expected"
done <"$kit/parts.txt"
cmp "$scratch/expected" "$snapshot/parts.b3"
(cd "$repo" && b3sum --check "$snapshot/parts.b3")

while IFS= read -r part; do
    name=${part##*/}
    part_id=${name%%.*}
    directory=$scratch/parts/$part_id
    mkdir "$directory"
    list=$kit/members/$part_id.lst0
    open_list "$list"
    while field; do safe_path "$value"; done
    [ -s "$list" ] || continue
    archive=$repo/$part
    case $part in
        *.age) age -d -i "$identity" -o "$scratch/part.outer" "$archive"; archive=$scratch/part.outer ;;
    esac
    case $part in
        *.zst|*.zst.age)
            command -v zstd >/dev/null || fail 'Missing tool zstd'
            zstd -dq -o "$scratch/part.tar" "$archive"
            archive=$scratch/part.tar ;;
    esac
    if [ "$gnu" = yes ]; then
        tar --pax-option=delete=XXBACKUP.b3,delete=hdrcharset -xpf "$archive" \
            -C "$directory" --no-same-owner --delay-directory-restore \
            --no-wildcards --no-recursion --null -T "$list"
    else
        open_list "$list" 1
        : >"$scratch/bsd.lst0"
        while field; do printf '%s\0' "$value" >>"$scratch/bsd.lst0"; done
        tar -xpf "$archive" -C "$directory" --no-same-owner -n --null -T "$scratch/bsd.lst0"
    fi
    # Delay archive permissions until the restored tree has been verified.
    chmod -R u+rX "$directory"
    rm -f "$scratch/part.outer" "$scratch/part.tar"
done <"$kit/parts.txt"

path_mark() {
    printf '%s' "$1" >"$scratch/name"
    mark=$(b3sum --no-names <"$scratch/name")
}

reserve() {
    safe_path "$1"
    safe_parent "$tree" "$1"
    path_mark "$1"
    mkdir "$scratch/seen/$mark" || fail 'Duplicate output path'
    full_path=$tree/$1
    mkdir -p "${full_path%/*}"
}

open_list "$kit/copies.lst0"
: >"$scratch/symlinks.lst0"
while field; do
    part_id=$value; valid_id "$part_id"
    required; member=$value; safe_path "$member"
    required; destination=$value; reserve "$destination"
    safe_parent "$scratch/parts/$part_id" "$member"
    source=$scratch/parts/$part_id/$member
    output=$tree/$destination
    if [ -L "$source" ]; then
        printf '%s\0%s\0' "$source" "$output" >>"$scratch/symlinks.lst0"
    elif [ -d "$source" ]; then
        mkdir -p "$output"
        touch -r "$source" "$scratch/seen/$mark/time"
    elif [ -f "$source" ]; then
        [ ! -e "$output" ] || fail 'File path conflicts with a directory'
        cat "$source" >"$output"
        touch -r "$source" "$output"
    elif [ -p "$source" ]; then
        mkfifo "$output"
        touch -r "$source" "$output"
    elif [ -b "$source" ] || [ -c "$source" ]; then
        [ ! -e "$output" ] || fail 'Device path conflicts with a directory'
        cp -RpP "$source" "$output"
    else
        fail "Missing or unsupported member $member"
    fi
done

open_list "$kit/chunked.lst0"
while field; do
    destination=$value; reserve "$destination"
    output=$tree/$destination
    [ ! -e "$output" ] || fail 'Chunked file conflicts with another path'
    : >"$output"
    required
    [ -n "$value" ] || fail 'Chunked file has no chunks'
    while [ -n "$value" ]; do
        chunk=$value
        chunk_id=${chunk##*/}
        valid_id "$chunk_id"
        [ "$chunk" = ".xxb/c/$chunk_id" ] || fail 'Invalid chunk name'
        found=no
        while IFS= read -r part; do
            name=${part##*/}
            directory=$scratch/parts/${name%%.*}
            safe_parent "$directory" "$chunk"
            source=$directory/$chunk
            if [ -f "$source" ] && [ ! -L "$source" ]; then
                cat "$source" >>"$output"
                found=yes
                break
            fi
        done <"$kit/parts.txt"
        [ "$found" = yes ] || fail "Missing chunk $chunk_id"
        required
    done
done

open_list "$kit/links.lst0"
while field; do
    primary=$value; safe_path "$primary"; safe_parent "$tree" "$primary"
    required; destination=$value; reserve "$destination"
    [ -f "$tree/$primary" ] && [ ! -L "$tree/$primary" ] || fail 'Missing hard-link primary'
    [ ! -e "$tree/$destination" ] || fail 'Hard link conflicts with another path'
    ln "$tree/$primary" "$tree/$destination"
done

open_list "$kit/verify.lst0"
: >"$scratch/aliases.lst0"
alias_directory=
while field; do
    original=$value; safe_path "$original"; safe_parent "$tree" "$original"
    required; alias=$value; safe_path "$alias"
    case $alias in .xxb-verify-*/*) ;; *) fail 'Invalid verification alias' ;; esac
    [ -f "$tree/$original" ] && [ ! -L "$tree/$original" ] || fail 'Missing file for verification alias'
    if [ -z "$alias_directory" ]; then
        alias_directory=$tree/${alias%%/*}
        mkdir "$alias_directory"
    fi
    [ "$tree/${alias%/*}" = "$alias_directory" ] || fail 'Invalid alias directory'
    ln "$tree/$original" "$tree/$alias"
    printf '%s\0' "$alias" >>"$scratch/aliases.lst0"
done
(cd "$tree" && b3sum --check "$files")
open_list "$scratch/aliases.lst0"
while field; do rm -- "$tree/$value"; done
if [ -n "$alias_directory" ]; then rmdir -- "$alias_directory"; fi

open_list "$scratch/symlinks.lst0"
while field; do
    source=$value
    required; output=$value
    [ ! -e "$output" ] && [ ! -L "$output" ] || fail 'Symlink conflicts with another path'
    cp -pP "$source" "$output"
done

if stat -c %Y "$tree" >/dev/null 2>&1; then
    mtime() { stat -c %Y "$1"; }
    owner() { stat -c '%u:%g' "$1"; }
    stamp() { date -u -d "@$1" '+%Y%m%d%H%M.%S'; }
else
    mtime() { stat -f %m "$1"; }
    owner() { stat -f '%u:%g' "$1"; }
    stamp() { date -ur "$1" '+%Y%m%d%H%M.%S'; }
fi
open_list "$kit/fixups.lst0"
while field; do
    destination=$value; safe_path "$destination"; safe_parent "$tree" "$destination"
    output=$tree/$destination
    [ -e "$output" ] || [ -L "$output" ] || fail 'Missing metadata fixup target'
    required; mode=$value
    required; uid=$value
    required; gid=$value
    required; time=$value
    required; acl_access=$value
    required; acl_default=$value
    required; count=$value
    case $mode in [0-7][0-7][0-7][0-7]) ;; *) fail 'Invalid mode' ;; esac
    case $uid in ''|*[!0-9]*) fail 'Invalid uid' ;; esac
    case $gid in ''|*[!0-9]*) fail 'Invalid gid' ;; esac
    case $count in ''|*[!0-9]*|0[0-9]*) fail 'Invalid xattr count' ;; esac
    if [ "$(owner "$output")" != "$uid:$gid" ]; then
        chown -h "$uid:$gid" "$output" || warn "Could not set owner on $destination"
    fi
    if [ -L "$output" ]; then
        [ "$count" -eq 0 ] || warn "Symlink xattrs require xxbackup: $destination"
    else
        chmod "$mode" "$output"
        if [ -n "$acl_access$acl_default" ]; then
            if command -v setfacl >/dev/null; then
                if [ -n "$acl_access" ]; then
                    setfacl --set "$acl_access" "$output" || warn "Could not restore ACL on $destination"
                fi
                if [ -n "$acl_default" ]; then
                    setfacl -d --set "$acl_default" "$output" || warn "Could not restore default ACL on $destination"
                fi
            else
                warn "setfacl is unavailable: $destination"
            fi
        fi
    fi
    while [ "$count" -gt 0 ]; do
        required; attribute=$value
        required
        if [ ! -L "$output" ]; then
            if command -v setfattr >/dev/null; then
                setfattr -n "$attribute" -v "0s$value" "$output" || warn "Could not set xattr on $destination"
            else
                warn "setfattr is unavailable: $destination"
            fi
        fi
        count=$((count - 1))
    done
    if [ -d "$output" ] && [ ! -L "$output" ]; then
        path_mark "$destination"
        reference=$scratch/seen/$mark/time
        if [ -f "$reference" ] && [ "$(mtime "$reference")" = "$time" ]; then
            touch -m -r "$reference" "$output" || warn "Could not set mtime on $destination"
            continue
        fi
    fi
    if [ "$(mtime "$output")" != "$time" ]; then
        formatted=$(stamp "$time") || fail 'Invalid metadata timestamp'
        touch -h -m -t "$formatted" "$output" || warn "Could not set mtime on $destination"
    fi
done

[ ! -e "$target" ] && [ ! -L "$target" ] || fail 'Target already exists'
# Probe the local mv independently of which tar was used.
mkdir "$scratch/move-probe"
if mv -nT -- "$scratch/move-probe" "$scratch/moved-probe" 2>/dev/null; then
    mv -nT -- "$tree" "$target"
    [ ! -d "$tree" ] || fail 'Target already exists'
else
    mv -- "$tree" "$target"
fi
printf 'Restored %s\n' "$target"
