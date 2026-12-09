#!/usr/bin/env bash
# The header's search field in a folder with a very long name, on a private headless labwc:
# its "Search ‹folder›" placeholder is clipped inside the field (mkit TextField overflow), and
# nothing of it is drawn over the window buttons at the top right.
# Captures OUT_DIR/search-long-name.png. Needs labwc, grim, magick, tesseract and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/search-long-name.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
long="smb-share:port=37039,server=127.0.0.1,share=media-with-a-much-longer-name-than-fits"
if [[ "${1:-}" == --nested ]]; then
    out=$2
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        cp "$W"/app.log "$out/" 2>/dev/null
        exit 1
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$W/home/$long" >"$W/app.log" 2>&1 &
    app=$!
    sleep 3
    grim "$out/search-long-name.png"
    # Between the search field (which ends near x 1122) and the window buttons (from x 1185)
    # are only the ⋯ menu and a divider: OCR that strip, scaled up so small text reads.
    # Placeholder text spilling out of the field ("…7039;server") shows up there as letters.
    # (The buttons themselves are left out: OCR reads their icons as letters.)
    magick "$out/search-long-name.png" -crop 55x48+1126+0 -resize 400% "$W/right.png"
    words=$(tesseract "$W/right.png" stdout --psm 11 2>/dev/null | tr -s ' \n' ' ')
    [[ "$words" =~ [a-zA-Z0-9]{3} ]] && fail "text right of the search field: $words"
    # Inside the field: the placeholder starts it and the Ctrl+F hint reads cleanly, not
    # overdrawn by placeholder text.
    magick "$out/search-long-name.png" -crop 260x48+880+0 -resize 300% "$W/field.png"
    field=$(tesseract "$W/field.png" stdout --psm 7 2>/dev/null)
    [[ "$field" == *Search* ]] || fail "the field shows its placeholder ($field)"
    [[ "$field" == *"Ctrl+F"* ]] || fail "the Ctrl+F hint reads cleanly ($field)"
    pass "a long folder name's search placeholder stays inside the field"
    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
mkdir -p "$W/home/$long" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$W/home" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS search placeholder (captures in $out)"
