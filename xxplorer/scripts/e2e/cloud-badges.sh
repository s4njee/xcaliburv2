#!/usr/bin/env bash
# Cloud badges and the Cloud status column (MAC-C2) on a private headless labwc and private bus,
# over a fixture ~/Cloud whose items pretend to be in every state (debug builds only; a real
# one needs a Mac and a cloud provider). Captures OUT_DIR/cloud-{list,icons,columns}.png for a
# look, sidebar.png of iCloud Drive opened by name (MAC-C4), and checks by OCR that the list sorts what needs attention first.
# Needs labwc, grim, magick, tesseract, qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   [BADGES=metal] [XXPLORER_THEME=shadcn-light] scripts/e2e/cloud-badges.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
view() { # MODE SORT
    printf '%s %s asc folders-first z2 l0 cols=cloud,size,kind widths= panes=219,249\t%s\n' \
        "$1" "$2" "$HOME/Cloud" > "$XDG_STATE_HOME/xxplorer/views"
}
if [[ "${1:-}" == --nested ]]; then
    out=$2
    fail() { echo "FAIL $1" >> "$W/report"; cp "$W/app.log" "$out/" 2>/dev/null; exit 1; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    for mode in list icons columns; do
        sort=name
        [[ $mode == list ]] && sort=cloud
        view $mode $sort
        "$cargo_target/debug/xxplorer" --select "$HOME/Cloud/a-problem.txt" >"$W/app.log" 2>&1 &
        app=$!
        sleep 5
        grim "$out/cloud-$mode.png"
        kill "$app"
        wait "$app" 2>/dev/null || :
        grep -q panicked "$W/app.log" && fail "the app panicked ($mode)"
    done
    printf 'columns name asc folders-first z2 l0 cols=size widths= panes=219,249\t%s\n' "$drive/Taxes" > "$XDG_STATE_HOME/xxplorer/views"
    "$cargo_target/debug/xxplorer" "$drive/Taxes" >"$W/app.log" 2>&1 &
    sleep 5
    grim "$out/sidebar.png"
    kill $!
    magick "$out/sidebar.png" -resize 200% -negate "$W/sidebar.png"
    tesseract "$W/sidebar.png" stdout --psm 11 2>/dev/null > "$W/words"
    for text in 'iCloud Drive' Dropbox; do
        grep -q "$text" "$W/words" || fail "the sidebar lists $text"
    done
    ! grep -q 'CloudDocs' "$W/words" || fail "iCloud Drive goes by its name"
    echo "PASS the sidebar lists the cloud folders by name" >> "$W/report"
    magick "$out/cloud-list.png" -resize 200% -negate "$W/list.png"
    tesseract "$W/list.png" stdout --psm 11 2>/dev/null > "$W/words"
    for text in Problem 'Waiting to upload' Uploading 'Online only' 'Not synced' Downloaded; do
        grep -q "$text" "$W/words" || fail "the column says $text"
        echo "PASS the column says $text" >> "$W/report"
    done
    order=$(grep -oE '^(Problem|Uploading|Online only|Downloaded)' "$W/words" | tr '\n' ,)
    [[ $order == "Online only,Problem,Uploading,Online only,Downloaded,"* ]] || fail "the order is $order"
    # The folder comes first, as folders do.
    echo "PASS what needs attention comes first" >> "$W/report"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$W/config" "$W/runtime" "$W/xdg/"{cache,state/xxplorer,data,config/xxplorer} "$h/Cloud/g-folder"
chmod 700 "$W/runtime"
pretend() { # STATE NAME
    [[ -d "$h/Cloud/$2" ]] || echo "some text" > "$h/Cloud/$2"
    printf '%s\t%s\n' "$1" "$h/Cloud/$2" >> "$W/pretend"
}
pretend Problem a-problem.txt
pretend 'Waiting to upload' b-new.md
pretend Uploading c-photo.jpg
pretend 'Waiting to download' d-asked.pdf
pretend Downloading e-film.mp4
pretend 'Online only' f-a-rather-long-name-that-has-to-be-cut-off-somewhere.txt
pretend 'Online only' g-folder
pretend 'Not synced' h-local.tmp
pretend Downloaded i-here.txt
drive="$h/Library/Mobile Documents/com~apple~CloudDocs"
mkdir -p "$drive/Taxes" "$drive/Photos" "$h/Library/CloudStorage/Dropbox"
echo x > "$drive/Taxes/2026.txt"
echo x > "$drive/notes.txt"
export drive
echo x > "$h/Cloud/j-outside.txt"
echo x > "$h/Cloud/k-locked.txt"
chmod 000 "$h/Cloud/k-locked.txt"
[[ -z "${BADGES:-}" ]] || printf '[appearance]\nbadges = "%s"\n' "$BADGES" > "$W/xdg/config/xxplorer/config.toml"
export XXPLORER_PRETEND_CLOUD="$W/pretend"
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME="${XXPLORER_THEME:-shadcn-dark}" XXPLORER_SCALE="${XXPLORER_SCALE:-100}"
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS cloud badges (captures in $out)"
