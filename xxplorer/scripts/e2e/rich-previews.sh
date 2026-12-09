#!/usr/bin/env bash
# Richer previews (docs/research.md idea 21) on a private headless labwc, keyboard only (nothing on
# the owner's desktop is touched). Captures 1280×800 PNGs of Quick Look on an SQLite database, a
# JSON tree, a CSV table, a systemd service and a .desktop file explained, a 3D model, a font
# waterfall, a YAML tree and a hex dump, and the F11 inspector on a database, a JSON file, a model
# and a zip. Needs labwc, grim, python3, wayland-scanner, cc, and
# target/debug/{xxplorer,xxplorer-thumbnailer,spike-set-scale}.
#   scripts/e2e/rich-previews.sh OUT_DIR
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
if [[ "${1:-}" == --nested ]]; then
    out=$2
    keys() { "$TOUR_WORK/input" "$@"; sleep 0.6; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    "$cargo_target/debug/xxplorer" "$TOUR_WORK/media" >"$TOUR_WORK/app.log" 2>&1 &
    sleep 3
    # Quick Look on each: type its first letter, wait out the type-ahead, Space, capture, Escape.
    look() {
        keys "$1"
        sleep 1.2
        keys space
        sleep "${3:-2}"
        grim "$out/rich-quicklook-$2.png"
        keys escape
    }
    look a sqlite 3
    look b json
    look c csv
    look d service
    look e model 4
    look f font 3
    look g hex
    look i yaml
    look j desktop
    # The inspector beside the list.
    keys f11
    for pair in a:sqlite b:json e:model h:zip; do
        keys "${pair%%:*}"
        sleep 3
        grim "$out/rich-inspector-${pair#*:}.png"
    done
    echo 0 > "$TOUR_WORK/result"
    exit
fi
out=$(mkdir -p "$1" && cd "$1" && pwd)
work=$(mktemp -d)
media="$work/media"
mkdir -p "$media" "$work/config" "$work/runtime" "$work/xdg/cache" "$work/xdg/state" "$work/xdg/data" "$work/xdg/config"
chmod 700 "$work/runtime"
# Fixtures: one per kind, each with its own first letter for type-ahead.
python3 -I - "$media" <<'PY'
import json, math, os, sqlite3, sys, zipfile
m = sys.argv[1]
db = sqlite3.connect(os.path.join(m, "alpha.sqlite"))
db.executescript("""
CREATE TABLE artists (id INTEGER PRIMARY KEY, name TEXT, country TEXT, formed INTEGER);
CREATE TABLE albums (id INTEGER PRIMARY KEY, artist INTEGER, title TEXT, year INTEGER, cover BLOB);
CREATE VIEW recent AS SELECT title, year FROM albums WHERE year > 2000;
""")
db.executemany("INSERT INTO artists (name, country, formed) VALUES (?, ?, ?)",
               [(f"Artist {i}", ["UK", "US", "SE", "JP"][i % 4], 1960 + i) for i in range(1, 60)])
db.executemany("INSERT INTO albums (artist, title, year, cover) VALUES (?, ?, ?, ?)",
               [(i % 59 + 1, f"Album number {i}", 1970 + i % 50, b"\x89PNG" if i % 3 else None)
                for i in range(1, 400)])
db.commit()
db.close()
json.dump({"name": "xxplorer", "version": "0.5.0", "private": True,
           "scripts": {"build": "cargo build", "test": "cargo test --workspace"},
           "keywords": ["file manager", "gpui", "kde"], "engines": {"rust": ">=1.92"},
           "contributors": [{"name": "A", "email": None}], "size": 12.5},
          open(os.path.join(m, "build.json"), "w"), indent=2)
with open(os.path.join(m, "cities.csv"), "w") as f:
    f.write("city,country,population,area km²\n")
    for i, (c, n) in enumerate([("Tokyo", "Japan"), ("Delhi", "India"), ("Shanghai", "China"),
                                ("São Paulo", "Brazil"), ("Mexico City", "Mexico"), ("Cairo", "Egypt")] * 8):
        f.write(f"\"{c}\",{n},{37_000_000 - i * 400_000},{2000 + i * 37}\n")
with open(os.path.join(m, "docker.service"), "w") as f:
    f.write("""[Unit]
Description=Docker Application Container Engine
After=network-online.target docker.socket firewalld.service
Wants=network-online.target
Requires=docker.socket

[Service]
Type=notify
ExecStart=/usr/bin/dockerd -H fd://
ExecReload=/bin/kill -s HUP $MAINPID
Restart=always
RestartSec=2
NoNewPrivileges=yes
LimitNOFILE=infinity

[Install]
WantedBy=multi-user.target
""")
# A torus.
R, r, nu, nv = 1.0, 0.38, 48, 24
with open(os.path.join(m, "egg.obj"), "w") as f:
    for i in range(nu):
        for j in range(nv):
            u, v = 2 * math.pi * i / nu, 2 * math.pi * j / nv
            f.write(f"v {(R + r * math.cos(v)) * math.cos(u):.4f} {r * math.sin(v):.4f} {(R + r * math.cos(v)) * math.sin(u):.4f}\n")
    for i in range(nu):
        for j in range(nv):
            a = i * nv + j + 1
            b = ((i + 1) % nu) * nv + j + 1
            c = ((i + 1) % nu) * nv + (j + 1) % nv + 1
            d = i * nv + (j + 1) % nv + 1
            f.write(f"f {a} {b} {c} {d}\n")
open(os.path.join(m, "garbage.bin"), "wb").write(bytes(range(256)) * 40)
with zipfile.ZipFile(os.path.join(m, "hello.zip"), "w") as z:
    for n in ["README.md", "src/main.rs", "src/lib.rs", "assets/logo.svg", "Cargo.toml"]:
        z.writestr(n, "x" * 2000)
open(os.path.join(m, "items.yaml"), "w").write("""defaults: &d
  retries: 3
  timeout: 30s
services:
  web:
    image: nginx:1.27
    ports: ["80:80", "443:443"]
    settings: *d
  db:
    image: postgres:17
    enabled: true
    replicas: ~
""")
open(os.path.join(m, "joplin.desktop"), "w").write("""[Desktop Entry]
Name=Joplin
GenericName=Note taking
Comment=Notes and to-do lists, synchronised
Exec=/opt/joplin/joplin %U
Icon=joplin
Type=Application
Categories=Office;Utility;
MimeType=x-scheme-handler/joplin;text/markdown;
Actions=new-note;
[Desktop Action new-note]
Name=New Note
Exec=/opt/joplin/joplin --new-note
""")
PY
font=$(find /usr/share/fonts -name '*.ttf' -print -quit)
[[ -n "$font" ]] && cp "$font" "$media/font.ttf"
cargo_dir="${CARGO_HOME:-$HOME/.cargo}"
proto=$(find "$cargo_dir/registry/src" -name virtual-keyboard-unstable-v1.xml -print -quit)
wayland-scanner client-header "$proto" "$work/keyboard.h"
wayland-scanner private-code "$proto" "$work/keyboard.c"
cc -I "$work" "$root/spikes/dnd/virtual-keyboard.c" "$work/keyboard.c" \
    -lwayland-client -lxkbcommon -o "$work/input"
cat > "$work/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="dev.xxplorer.Xxplorer"><action name="Maximize"/></windowRule>
  </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$work/runtime" XDG_CACHE_HOME="$work/xdg/cache" XDG_STATE_HOME="$work/xdg/state" \
    XDG_DATA_HOME="$work/xdg/data" XDG_CONFIG_HOME="$work/xdg/config" TOUR_WORK="$work" \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=shadcn-dark XXPLORER_MULTI_INSTANCE=1
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1
printf -v startup '%q --nested %q' "$root/scripts/e2e/rich-previews.sh" "$out"
timeout 150s dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$work/config" -S "$startup" >"$work/labwc.log" 2>&1 || :
[[ "$(cat "$work/result" 2>/dev/null)" == 0 ]] || { echo "tour failed: $work" >&2; exit 1; }
echo "PASS tour captured in $out (fixture $work)"
