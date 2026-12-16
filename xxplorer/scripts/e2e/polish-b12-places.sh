#!/usr/bin/env bash
# Polish backlog B12 (Places sidebar polish) on a private headless labwc and private bus, with a
# fixture `user-places.xbel` in a private XDG_DATA_HOME:
#   1. a Places entry's context menu hides it (IsHidden in the file, as Dolphin writes it),
#   2. Show All Entries lists it again, dimmed, and Hide unchecked shows it for good,
#   3. Edit… renames an entry and points it at another folder,
#   4. Hide Section on a section header hides the section (GroupState-…-IsHidden),
#   5. Remove takes an entry out of the file,
#   6. Open in New Tab opens the place in a background tab,
#   7. a change written by another program (Dolphin) shows up without a restart.
# Captures OUT_DIR/b12-*.png. Needs labwc, grim, wayland-scanner, cc, qdbus6 and
# target/debug/{xxplorer,spike-set-scale}.
#   scripts/e2e/polish-b12-places.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    H="$W/home"
    X="$W/xdg/data/user-places.xbel"
    keys() { "$W/keyboard" "$@"; sleep 0.5; }
    ptr() { "$W/pointer" 1280 800 "$@"; sleep 0.6; }
    pass() { echo "PASS $1" >> "$W/report"; }
    fail() {
        echo "FAIL $1" >> "$W/report"
        grim "$out/b12-failed.png" || :
        cp "$W/app.log" "$X" "$out/" 2>/dev/null
        exit 1
    }
    location() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations \
            2>/dev/null | head -1 | cut -f1 || :
    }
    expect() {
        for _ in {1..30}; do [[ "$(location)" == "$1" ]] && return; sleep 0.1; done
        fail "$2 (location '$(location)', expected '$1')"
    }
    # The text of the bookmark titled $1.
    bookmark() {
        awk -v t="<title>$1</title>" '/<bookmark /{b=""; f=0} {b=b $0 "\n"} index($0,t){f=1}
            /<\/bookmark>/{if(f) printf "%s", b}' "$X"
    }
    # Wait until CMD... prints something matching PATTERN.
    expect_text() { # PATTERN WHAT CMD...
        local pattern=$1 what=$2
        shift 2
        for _ in {1..30}; do "$@" 2>/dev/null | grep -q -- "$pattern" && return; sleep 0.1; done
        fail "$what"
    }
    whole() { cat "$X"; }
    # Sidebar rows are 32 px apart; Places rows start at y 160, under My Computer and Gallery. A row's menu opens at the
    # pointer: Open in New Tab, Edit… | Hide, Hide Section[, Show All Entries] | Remove.
    row() { echo $((160 + 32 * $1)); }
    open_menu() { ptr move 77 "$1" right-click; sleep 0.3; }
    pick() { ptr move 140 "$1" click; } # an item at absolute y
    brightness() { # X Y W H: mean brightness of a region of the latest capture
        magick "$W/now.png" -crop "$3x$4+$1+$2" +repage -colorspace gray -format '%[fx:mean]' info:
    }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$H" >"$W/app.log" 2>&1 &
    sleep 3
    expect "$H" "the app opened the fixture"
    grim "$out/b12-sidebar.png"
    if "${B12_PROBE:-false}"; then
        open_menu "$(row 1)"
        grim "$out/b12-probe-menu.png"
        keys escape
        echo 0 > "$W/result"
        exit
    fi

    # 1. Hide Documents (row 1): written as IsHidden, and its row is gone.
    open_menu "$(row 1)"
    grim "$out/b12-menu.png"
    pick $(($(row 1) + 94))
    expect_text "<IsHidden>true</IsHidden>" "Hide writes IsHidden to Documents' bookmark" bookmark Documents
    sleep 0.3
    ptr move 77 "$(row 1)" click
    expect "$H/Downloads" "with Documents hidden, Downloads takes its row"
    pass "B12 Hide hides a place, written as Dolphin's IsHidden"

    # 2. Show All Entries (now in the menu) lists Documents again, dimmed; Hide unchecked shows it.
    open_menu "$(row 1)"
    pick $(($(row 1) + 158))
    sleep 0.5
    grim "$W/now.png"
    cp "$W/now.png" "$out/b12-show-all.png"
    docs=$(brightness 36 "$(($(row 1) - 8))" 120 16)
    downloads=$(brightness 36 "$(($(row 2) - 8))" 120 16)
    awk -v a="$docs" -v b="$downloads" 'BEGIN { exit !(a < b * 0.8) }' ||
        fail "Show All lists the hidden Documents dimmed ($docs vs $downloads)"
    ptr move 77 "$(row 1)" click
    expect "$H/Documents" "Show All lists Documents in its place"
    open_menu "$(row 1)"
    pick $(($(row 1) + 94))
    expect_text "<IsHidden>false</IsHidden>" "unchecking Hide writes IsHidden false" bookmark Documents
    pass "B12 Show All Entries lists hidden places dimmed; unchecking Hide shows them again"

    # 3. Edit… Pictures (row 3): label Photos, location ~/Inbox.
    open_menu "$(row 3)"
    pick $(($(row 3) + 53))
    sleep 0.5
    keys shift-p h o t o s
    keys tab
    keys ctrl-a
    keys shift-grave slash shift-i n b o x
    grim "$out/b12-edit.png"
    keys enter
    expect_text "href=\"file://$H/Inbox\"" "Edit points the entry at ~/Inbox" bookmark Photos
    sleep 0.3
    ptr move 77 "$(row 3)" click
    expect "$H/Inbox" "the edited entry opens its new folder"
    pass "B12 Edit… renames a place and changes its location"

    # 4. Remove Trash (row 4). Its menu also has Empty Trash; nothing is hidden, so no Show All.
    open_menu "$(row 4)"
    pick $(($(row 4) + 199))
    for _ in {1..30}; do grep -q 'href="trash:/"' "$X" || break; sleep 0.1; done
    ! grep -q 'href="trash:/"' "$X" || fail "Remove takes Trash out of the file"
    grep -q "<title>Photos</title>" "$X" || fail "Remove leaves the other places alone"
    pass "B12 Remove takes a place out of user-places.xbel"

    # 5. Open in New Tab on Downloads (row 2): a background tab, reached with Ctrl+Tab.
    open_menu "$(row 2)"
    pick $(($(row 2) + 20))
    sleep 0.5
    expect "$H/Inbox" "Open in New Tab leaves the current tab in front"
    keys ctrl-tab
    expect "$H/Downloads" "the new tab shows Downloads"
    grim "$out/b12-new-tab.png"
    keys ctrl-w
    expect "$H/Inbox" "closing the tab returns"
    pass "B12 Open in New Tab opens the place in a background tab"

    # 6. Another program (Dolphin) hides Downloads by replacing the file: the sidebar follows.
    sed '/<title>Downloads<\/title>/,/<\/bookmark>/ s|<isSystemItem>true</isSystemItem>|<isSystemItem>true</isSystemItem><IsHidden>true</IsHidden>|' \
        "$X" > "$X.new"
    mv "$X.new" "$X"
    sleep 1
    ptr move 77 "$(row 2)" click
    expect "$H/Inbox" "after the outside change, Photos takes Downloads' row"
    pass "B12 changes Dolphin writes to user-places.xbel show up live"

    # 7. Hide Section on the Devices header (below the Places rows left, then the Recent group:
    #    its heading and two rows).
    devices_y=$(($(row 2) + 145))
    ptr move 40 "$devices_y" right-click
    sleep 0.3
    grim "$out/b12-section-menu.png"
    pick $((devices_y + 20))
    expect_text "<GroupState-Devices-IsHidden>true" "Hide Section writes the Devices group" whole
    expect_text "<GroupState-RemovableDevices-IsHidden>true" "and the removable devices group" whole
    sleep 0.5
    grim "$out/b12-section-hidden.png"
    pass "B12 Hide Section hides a sidebar section, written as Dolphin's group state"
    cp "$X" "$out/b12-after.xbel"
    echo 0 > "$W/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
H="$W/home"
mkdir -p "$H/Documents" "$H/Downloads" "$H/Pictures" "$H/Inbox" "$W/xdg/data" "$W/config" \
    "$W/runtime" "$W/xdg/"{cache,state,config}
chmod 700 "$W/runtime"
bookmark() { # HREF TITLE ICON
    printf ' <bookmark href="%s">\n  <title>%s</title>\n  <info>\n   <metadata owner="http://freedesktop.org">\n    <bookmark:icon name="%s"/>\n   </metadata>\n   <metadata owner="http://www.kde.org">\n    <ID>%s</ID>\n    <isSystemItem>true</isSystemItem>\n   </metadata>\n  </info>\n </bookmark>\n' \
        "$1" "$2" "$3" "$RANDOM"
}
{
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE xbel>\n<xbel xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks">\n'
    printf ' <info>\n  <metadata owner="http://www.kde.org">\n   <kde_places_version>4</kde_places_version>\n   <GroupState-Places-IsHidden>false</GroupState-Places-IsHidden>\n   <GroupState-Remote-IsHidden>false</GroupState-Remote-IsHidden>\n  </metadata>\n </info>\n'
    bookmark "file://$H" Home user-home
    bookmark "file://$H/Documents" Documents folder-documents
    bookmark "file://$H/Downloads" Downloads folder-downloads
    bookmark "file://$H/Pictures" Pictures folder-pictures
    bookmark "trash:/" Trash user-trash
    bookmark "sftp://example.invalid/" Server folder-remote
    printf '</xbel>\n'
} > "$W/xdg/data/user-places.xbel"
cp "$W/xdg/data/user-places.xbel" "$out/b12-before.xbel"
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
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$H" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=high-contrast
# The design's own sizes (the default is 85 %, B13), which the coordinates below assume.
export XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q --nested %q' "$0" "$out"
timeout 120s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" >"$W/labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
[[ "$(cat "$W/result" 2>/dev/null)" == 0 ]] || { echo "FAIL (labwc log: $(tail -3 "$W/labwc.log"))" >&2; exit 1; }
echo "PASS B12 (captures in $out)"
