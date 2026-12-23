#!/bin/sh
# Downloads one pinned file for a build, from the first source that has the right contents.
#
#   scripts/fetch.sh SHA256 OUTPUT URL [URL...]
#
# A source that is down, slow or sends something else is skipped for the next one. After the last,
# all are tried again, twice. OUTPUT appears only once its checksum matches.
set -eu

if [ "$#" -lt 3 ]; then
    printf 'Usage: %s sha256 output url [url ...]\n' "$0" >&2
    exit 2
fi
sha=$1
out=$2
shift 2
part=$(mktemp "$out.XXXXXX")
trap 'rm -f -- "$part"' EXIT
trap 'exit 1' HUP INT TERM

digest() {
    if command -v sha256sum > /dev/null; then sha256sum; else shasum -a 256; fi | cut -d ' ' -f 1
}

for pause in 0 "${FETCH_PAUSE:-10}" "${FETCH_PAUSE:-30}"; do
    sleep "$pause"
    for url do
        if ! curl -fsSL --connect-timeout 20 --max-time 300 --speed-limit 1000 --speed-time 30 \
            -o "$part" -- "$url"; then
            printf 'fetch: no download from %s\n' "$url" >&2
            continue
        fi
        got=$(digest < "$part")
        if [ "$got" = "$sha" ]; then
            chmod 644 "$part"
            mv -f -- "$part" "$out"
            printf 'fetch: %s from %s\n' "${out##*/}" "$url" >&2
            exit 0
        fi
        printf 'fetch: %s sent other contents (sha256 %s, %s bytes)\n' \
            "$url" "$got" "$(wc -c < "$part" | tr -d ' ')" >&2
    done
done
printf 'fetch: no source has %s with sha256 %s\n' "${out##*/}" "$sha" >&2
exit 1
