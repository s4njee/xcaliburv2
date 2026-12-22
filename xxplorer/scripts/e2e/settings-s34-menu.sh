#!/usr/bin/env bash
# Settings backlog S34 on a private headless labwc and a private bus, with a fixture service
# menu of three actions in the private data folder and a private kservicemenurc:
#   1. With [menu] hide, servicemenus_disabled and show_delete in config.toml, a file's menu
#      leaves out Duplicate here and Copy path, the action turned off here and the one turned
#      off in Dolphin's kservicemenurc, keeps the third, and has Delete permanently.
#   2. Settings ▸ Context menu lists the items and the service menus; ticking Duplicate here
#      takes it out of [menu] hide, and the menu has it again.
# Captures OUT_DIR/s34-*.png. Needs labwc, grim, magick, tesseract, wayland-scanner, cc,
# qdbus6 and target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/settings-s34-menu.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    h="$W/home"
    keys() { "$W/keyboard" "$@"; sleep 0.4; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.4; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/s34-failed.png" || :
        cp "$W"/app*.log "$out/" 2>/dev/null
        echo 1 > "$W/result"
        exit 1
    }
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null || :
    }
    shot() {
        grim "$out/s34-$1.png"
        magick "$out/s34-$1.png" -negate "$W/$1-neg.png"
        for img in "$out/s34-$1.png" "$W/$1-neg.png"; do
            tesseract "$img" stdout --psm 11 tsv 2>/dev/null |
                awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int($7 + $9 / 2) "\t" int($8 + $10 / 2) }'
        done > "$W/$1.words"
        # The middle, where sheets sit, at three times the size in black and white.
        magick "$out/s34-$1.png" -crop 640x560+320+100 +repage -resize 300% -colorspace Gray \
            -threshold 70% "$W/$1-mid.png"
        tesseract "$W/$1-mid.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'NR > 1 && $12 != "" { print $12 "\t" int(($7 + $9 / 2) / 3 + 320) "\t" int(($8 + $10 / 2) / 3 + 100) }' \
            >> "$W/$1.words"
    }
    at() {
        local r
        r=$(grep -m1 -E "^$2[|.,:;!]*"$'\t' "$W/$1.words" | cut -f2,3 | tr '\t' ' ')
        [[ -n "$r" ]] && echo "$r"
    }
    has() { grep -qiE "^$2" "$W/$1.words"; }
    # Type text with the keys the virtual keyboard knows.
    type_text() {
        local text=$1 i c args=()
        for ((i = 0; i < ${#text}; i++)); do
            c=${text:i:1}
            case $c in
                :) args+=(shift-semicolon) ;;
                /) args+=(slash) ;;
                .) args+=(dot) ;;
                -) args+=(minus) ;;
                @) args+=(shift-2) ;;
                *) args+=("$c") ;;
            esac
        done
        keys "${args[@]}"
    }
    words() { cut -f1 "$W/$1.words" | tr '\n' ' '; }
    conf="$XDG_CONFIG_HOME/xxplorer/config.toml"
    menu_on_file() { # SHOT
        read -r x y < <(at listing 'notes\.txt') || fail "the folder lists notes.txt ($(words listing))"
        ptr move "$x" "$y" right-click
        sleep 0.8
        shot "$1"
    }

    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$h" >"$W/app.log" 2>&1 &
    app=$!
    for _ in {1..150}; do [[ -n "$(locations)" ]] && break; sleep 0.1; done
    # Under load the first frames can be black: wait until the listing reads.
    for _ in {1..20}; do
        shot listing
        has listing notes && break
        sleep 1
    done

    # 1. The menu as config.toml and kservicemenurc have it.
    menu_on_file menu
    has menu Shown || fail "the service menu action left on shows ($(words menu))"
    has menu Mine && fail "the action turned off in [menu] servicemenus_disabled is left out"
    has menu Dolphin && fail "the action turned off in kservicemenurc is left out"
    has menu Duplicate && fail "Duplicate here is left out"
    has menu path && fail "Copy path is left out"
    has menu permanently || fail "Delete permanently is there ($(words menu))"
    has menu Rename || fail "Rename always stays"
    pass "S34 the menu leaves out what config.toml and Dolphin turned off, and has Delete permanently"
    keys escape
    sleep 0.5

    # 2. Settings ▸ Context menu, found through the pane's search.
    keys ctrl-shift-comma
    sleep 1.5
    type_text service
    sleep 1
    shot services
    has services Service || fail "Settings has Service menus ($(words services))"
    has services Shown && has services Mine && has services Dolphin ||
        fail "it lists the three service menu actions ($(words services))"
    keys ctrl-a
    type_text duplicate
    sleep 1
    shot settings
    read -r x y < <(at settings Duplicate) || fail "it lists Duplicate here ($(words settings))"
    ptr move "$x" "$y" click
    for _ in {1..30}; do grep -q duplicate-files "$conf" || break; sleep 0.1; done
    grep -q duplicate-files "$conf" && fail "ticked, Duplicate here leaves [menu] hide ($(tr '\n' '|' < "$conf"))"
    grep -q '"copy-path"' "$conf" || fail "and Copy path stays hidden"
    pass "S34 Settings lists the items and service menus, and ticking one writes [menu] hide"
    keys escape
    sleep 0.3
    keys escape
    sleep 1
    menu_on_file menu-again
    has menu-again Duplicate || fail "the menu has Duplicate here again ($(words menu-again))"
    pass "S34 the menu follows the change at once"
    keys escape

    kill "$app"
    grep -q panicked "$W/app.log" && fail "the app panicked"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d /tmp/xxs34.XXXXXX)
# set +e: a step that finds nothing to stop mustn't skip the rest (set -e holds in traps).
trap 'set +e; rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h" "$W/config" "$W/runtime" "$W/xdg/"{cache,state,data/kio/servicemenus,config/xxplorer}
chmod 700 "$W/runtime"
printf 'notes\n' > "$h/notes.txt"
cat > "$W/xdg/data/kio/servicemenus/fixture.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Service
MimeType=all/allfiles;
X-KDE-Priority=TopLevel
Actions=fixtureShown;fixtureMine;fixtureDolphin;

[Desktop Action fixtureShown]
Name=Fixture Shown
Exec=true %F

[Desktop Action fixtureMine]
Name=Fixture Mine
Exec=true %F

[Desktop Action fixtureDolphin]
Name=Fixture Dolphin
Exec=true %F
DESKTOP
# A user's service menu counts only when it may be run.
chmod +x "$W/xdg/data/kio/servicemenus/fixture.desktop"
printf '[Show]\nfixtureDolphin=false\n' > "$W/xdg/config/kservicemenurc"
cat > "$W/xdg/config/xxplorer/config.toml" <<'TOML'
[menu]
hide = ["duplicate-files", "copy-path"]
servicemenus_disabled = ["fixtureMine"]
show_delete = true
TOML
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() { # NAME SOURCE PROTOCOL HEADER LIBS...
    local name=$1 source=$2 xml header=$4
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$header.h"
    wayland-scanner private-code "$xml" "$W/$header.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$header.c" "${@:5}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml keyboard -lwayland-client -lxkbcommon
build pointer virtual-pointer.c wlr-virtual-pointer-unstable-v1.xml pointer -lwayland-client
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W USER="$(id -un)" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=light XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 240s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS S34 context menu choices (captures in $out)"
