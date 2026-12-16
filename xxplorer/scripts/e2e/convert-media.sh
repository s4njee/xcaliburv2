#!/usr/bin/env bash
# Smoke both real media dialogs on a private headless Wayland display and a private bus.
# Requires the debug xxplorer and spike-set-scale binaries, ffmpeg, vips and OCR/input tools.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
# Builds land in the suite workspace's target folder (or CARGO_TARGET_DIR).
cargo_target=$(realpath -m "${CARGO_TARGET_DIR:-$root/../target}")
request=${1:-}
case "$request" in
    image|video) mode=$request ;;
    overwrite|image-geometry|image-preview|image-metadata|image-colour|image-gain|image-format|image-naming|image-drop|notice) mode=image ;;
    metadata|dimensions|crop|crop-custom|filters|subtitles|range|chapter-range|bitrate|estimate|encoder|extra|presets|video-drop|queue|inhibit) mode=video ;;
    *) echo "usage: $0 image|video|overwrite|image-geometry|image-preview|image-metadata|image-colour|image-gain|image-format|image-naming|image-drop|notice|metadata|dimensions|crop|crop-custom|filters|subtitles|range|chapter-range|bitrate|estimate|encoder|extra|presets|video-drop|queue|inhibit OUT_DIR" >&2; exit 2 ;;
esac
if [[ ${2:-} == --nested ]]; then
    out=$3
    # labwc does not pass TMPDIR to its startup command.
    export TMPDIR="$W/tmp"
    if [[ $request == queue || $request == inhibit ]]; then export PATH="$W/queue-tools:$PATH"; fi
    if [[ $request == notice ]]; then export PATH="$W/notice-tools:$PATH"; fi
    fail() { echo "FAIL $*" >> "$W/report"; grim "$out/convert-$mode-failed.png" || :; exit 1; }
    "$cargo_target/debug/spike-set-scale" 1 1280 800 >/dev/null
    if [[ $request == notice ]]; then
        : > "$out/notices.log"
        "$cargo_target/debug/examples/fake_plasma" --invoke-notifications --log "$out/notices.log" \
            > "$out/notice-server.log" 2>&1 &
        fake=$!
        for _ in {1..50}; do
            rg -q '^ready' "$out/notice-server.log" && break
            sleep .1
        done
        rg -q '^ready' "$out/notice-server.log" || fail "private notification server did not start"
    fi
    if [[ $request == inhibit ]]; then
        # Keep both the app and systemd-inhibit on the private bus, never the host logind.
        export DBUS_SYSTEM_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:?}"
        "$cargo_target/debug/examples/fake_logind" >"$out/logind.log" 2>&1 &
        fake=$!
        for _ in {1..50}; do
            rg -q '^ready' "$out/logind.log" && break
            sleep .1
        done
        rg -q '^ready' "$out/logind.log" || fail "private logind did not start"
    fi
    "$cargo_target/debug/xxplorer" "$HOME/media" > "$out/convert-$mode-app.log" 2>&1 &
    app=$!
    drag_app=
    trap 'kill "$app" ${drag_app:+"$drag_app"} ${fake:+"$fake"} 2>/dev/null || :' EXIT
    locations() {
        qdbus6 dev.xxplorer.Xxplorer /dev/xxplorer/Xxplorer dev.xxplorer.Xxplorer1.Locations 2>/dev/null || :
    }
    for _ in {1..100}; do
        [[ $(locations) == "$HOME/media"$'\t'* ]] && break
        sleep .1
    done
    [[ $(locations) == "$HOME/media"$'\t'* ]] || fail "media folder did not open"
    sleep 3
    select_media_source() {
        local selected="$HOME/media/$1"
        "$cargo_target/debug/xxplorer" --select "$selected" >/dev/null 2>&1
        for _ in {1..35}; do
            [[ $(locations) == *"$selected"* ]] && return
            sleep .1
        done
        fail "$1 was not selected in Locations"
    }
    if [[ $request == queue || $request == inhibit ]]; then
        select_media_source active.mp4
    elif [[ $request == notice ]]; then
        select_media_source source.png
    else
        "$W/pointer" 1280 800 move 300 101 click
        sleep .2
        "$W/keyboard" ctrl-a
    fi
    sleep .25
    selection=$(locations)
    [[ $selection == *"$HOME/media/"* ]] || fail "media selection missing in Locations: $selection"
    "$W/keyboard" ctrl-shift-e
    point=
    convert_button() {
        # The rightmost footer button has a solid light fill in this test theme. OCR
        # often skips white buttons even though it reads the title correctly.
        python3 - "$1" "${2:-450}" <<'PYCOORD'
from PIL import Image
from sys import argv
im = Image.open(argv[1]).convert("RGB")
rows = [y for y in range(int(argv[2]), 765)
        if sum(min(im.getpixel((x, y))) > 200 for x in range(1080, 1130)) >= 44]
if len(rows) >= 12:
    print(1100, int((max(rows) + min(rows)) / 2))
PYCOORD
    }
    for _ in {1..16}; do
        sleep .3
        grim "$out/convert-$mode.png"
        if ! python3 - "$out/convert-$mode.png" <<'PYTITLE' | tesseract stdin stdout --psm 7 2>/dev/null | rg -iq "Convert $mode"; then
from PIL import Image
from sys import argv, stdout
title = Image.open(argv[1]).crop((138, 51, 311, 82))
title.resize((519, 93), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYTITLE
            continue
        fi
        point=$(convert_button "$out/convert-$mode.png")
        [[ -n $point ]] && break
    done
    [[ -n $point ]] || fail "Convert action not visible"
    if [[ $mode == image ]]; then
        sleep .7
        grim "$out/convert-image.png"
        point=$(convert_button "$out/convert-image.png")
        [[ -n $point ]] || fail "Convert action not visible with image preview"
    fi
    click() {
        local x y
        read -r x y <<< "$1"
        "$W/pointer" 1280 800 move "$x" "$y" wait 110 click
        sleep .25
    }
    ocr_point() {
        local screenshot=$1 word=$2 xmin=$3 xmax=$4 ymin=${5:-0} ymax=${6:-800}
        tesseract "$screenshot" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' -v word="$word" -v xmin="$xmin" -v xmax="$xmax" -v ymin="$ymin" -v ymax="$ymax" '
                { gsub(/^[[:space:][:punct:]]+|[[:space:][:punct:]]+$/, "", $12) }
                tolower($12) == tolower(word) && $7 >= xmin && $7 <= xmax &&
                    $8 >= ymin && $8 <= ymax && (!found || $8 < top) {
                    x = int($7 + $9/2); y = int($8 + $10/2); top = $8; found = 1
                }
                END { if (found) print x, y }'
    }
    wait_ocr() {
        local screenshot=$1 label=$2 xmin=$3 xmax=$4 ymin=${5:-0} ymax=${6:-800} found
        for _ in {1..12}; do
            sleep .2
            grim "$screenshot"
            found=$(ocr_point "$screenshot" "$label" "$xmin" "$xmax" "$ymin" "$ymax")
            if [[ -n $found ]]; then printf '%s\n' "$found"; return; fi
        done
    }
    wait_convert_button() {
        local screenshot=$1 found
        for _ in {1..15}; do
            sleep .2
            grim "$screenshot"
            found=$(convert_button "$screenshot")
            if [[ -n $found ]]; then printf '%s\n' "$found"; return; fi
        done
    }
    wait_frame_duration() {
        local screenshot=$1 expected=$2 found
        for _ in {1..12}; do
            sleep .2
            grim "$screenshot"
            # At 1×, sparse OCR can mistake the mono duration for part of the
            # filmstrip. Isolate and enlarge the readout before reading it.
            found=$(python3 - "$screenshot" "$request" <<'PYDURATION' | tesseract stdin stdout --psm 7 -c tessedit_char_whitelist=0123456789:. 2>/dev/null
from PIL import Image
from sys import argv, stdout
rect = (583, 286, 694, 309) if argv[2] == 'video-drop' else (543, 286, 653, 309)
im = Image.open(argv[1]).crop(rect)
im.resize((440, 92), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYDURATION
            )
            if [[ $found == "$expected" ]]; then return 0; fi
        done
        return 1
    }
    if [[ $request == inhibit ]]; then
        read_inhibitors() {
            LC_ALL=C systemd-inhibit --list --no-pager >"$out/inhibitors-live.txt" ||
                fail "systemd-inhibit could not reach the private logind"
        }
        has_video_lock() {
            rg -q '^xxplorer[[:space:]].*[[:space:]]sleep[[:space:]]+Converting video[[:space:]]+block[[:space:]]*$' "$out/inhibitors-live.txt"
        }
        wait_lock() {
            local expecting=$1
            for _ in {1..35}; do
                read_inhibitors
                if [[ $expecting == acquired ]]; then
                    has_video_lock && return 0
                elif ! has_video_lock; then
                    return 0
                fi
                sleep .1
            done
            fail "sleep lock did not become $expecting"
        }

        read_inhibitors
        ! has_video_lock || fail "sleep was inhibited before conversion started"
        click "$point"
        for _ in {1..60}; do [[ -s "$W/active-encoder" ]] && break; sleep .1; done
        [[ -s "$W/active-encoder" ]] || fail "publishing encoder did not start"
        encoder=$(<"$W/active-encoder")
        started=$SECONDS
        while ((SECONDS - started < 55)); do
            read_inhibitors
            ! has_video_lock || fail "an encoder under a minute inhibited sleep"
            kill -0 "$encoder" || fail "encoder exited before the long-job threshold"
            sleep 1
        done
        for _ in {1..50}; do
            read_inhibitors
            has_video_lock && break
            sleep .2
        done
        has_video_lock || fail "long video did not acquire a logind inhibitor"
        cp -- "$out/inhibitors-live.txt" "$out/inhibitors-encoding.txt"
        echo "PASS systemd-inhibit --list shows a sleep-only block for the long video" >> "$W/report"

        pause=$(wait_ocr "$out/long-video-running.png" Pause 800 1250 550 800)
        [[ -n $pause ]] || fail "Pause control not found"
        click "$pause"
        wait_lock released
        [[ $(ps -o state= -p "$encoder") == *T* ]] || fail "the encoder was not stopped"
        resume=$(wait_ocr "$out/long-video-paused.png" Continue 800 1250 550 800)
        [[ -n $resume ]] || fail "Continue control not found"
        click "$resume"
        wait_lock acquired
        [[ $(ps -o state= -p "$encoder") != *T* ]] || fail "the encoder was not resumed"
        echo "PASS pausing releases the sleep lock; continuing takes it again" >> "$W/report"

        cancel=$(wait_ocr "$out/long-video-resumed.png" Cancel 850 1280 550 800)
        [[ -n $cancel ]] || fail "Cancel control not found"
        click "$cancel"
        wait_lock released
        for _ in {1..40}; do
            kill -0 "$encoder" 2>/dev/null || break
            sleep .1
        done
        ! kill -0 "$encoder" 2>/dev/null || fail "Cancel did not stop the encoder"
        [[ ! -e "$HOME/media/active converted.mp4" ]] || fail "Cancel published a partial video"
        ! find "$HOME/media" -name '.xxpart-*' -print -quit | rg -q . ||
            fail "converting stages were not removed after cancellation"
        echo "PASS cancelling released the sleep lock and removed the partial stage" >> "$W/report"

        # Let a normal short video finish without ever holding a lock.
        touch "$W/release-encoder"
        select_media_source active.mp4
        "$W/keyboard" ctrl-shift-e
        point=$(wait_convert_button "$out/short-video-submit.png")
        [[ -n $point ]] || fail "Convert action not found for the short video"
        click "$point"
        for _ in {1..70}; do
            read_inhibitors
            ! has_video_lock || fail "a short job held the sleep lock"
            [[ -s "$HOME/media/active converted.mp4" ]] && break
            sleep .1
        done
        [[ -s "$HOME/media/active converted.mp4" ]] || fail "short video did not finish"
        ffprobe -v error -show_entries stream=codec_name -of csv=p=0 "$HOME/media/active converted.mp4" |
            rg -q '^h264$' || fail "short video output did not decode as H.264"
        cp -- "$out/inhibitors-live.txt" "$out/inhibitors-idle.txt"
        echo "PASS a short video published without requesting a sleep inhibitor" >> "$W/report"
        cp -- "$W/report" "$out/convert-video-report.txt"
        touch "$W/passed"
        exit 0
    fi
    if [[ $request == notice ]]; then
        click "$point"
        selected="$HOME/media/converted/source (2).webp"
        for _ in {1..70}; do
            [[ $(locations) == "$HOME/media/converted"$'\t'*"$selected"* ]] && break
            sleep .1
        done
        [[ -s "$selected" ]] || fail "the numbered output was not written"
        [[ $(locations) == "$HOME/media/converted"$'\t'*"$selected"* ]] ||
            fail "Show in folder did not navigate to the output and select it: $(locations)"
        rg -q 'actions 1 reveal-output \| Show in folder' "$out/notices.log" ||
            fail "the success notification did not offer Show in folder"
        grim "$out/reveal-output.png"
        echo "PASS Show in folder opened converted and selected the numbered WebP" >> "$W/report"

        select_media_source broken.png
        touch "$W/fail-notice"
        "$W/keyboard" ctrl-shift-e
        point=$(wait_convert_button "$out/error-submit.png")
        [[ -n $point ]] || fail "Convert action not found for the failure fixture"
        click "$point"
        for _ in {1..50}; do [[ -e "$W/encoder-waiting" ]] && break; sleep .1; done
        [[ -e "$W/encoder-waiting" ]] || fail "the failing encoder did not start"
        # Ensure Plasma receives a running job view and copy while xxplorer is unfocused.
        for _ in {1..50}; do rg -q '^requestView' "$out/notices.log" && break; sleep .1; done
        rg -q '^requestView' "$out/notices.log" || fail "the failing job did not reach the tray"
        "$W/toplevel" minimize dev.xxplorer.Xxplorer
        touch "$W/release-failed"
        for _ in {1..50}; do
            timeout .7s "$cargo_target/debug/examples/fake_plasma" --paste-text > "$out/copied-details.txt" 2>/dev/null || :
            rg -q 'cannot encode <private> & photos' "$out/copied-details.txt" && break
            sleep .1
        done
        rg -q 'actions 2 copy-details \| Copy details' "$out/notices.log" ||
            fail "the failure notification did not offer Copy details"
        rg -q '^notify Conversion failed \|' "$out/notices.log" ||
            fail "no actionable failure notice alongside the tray job"
        # The fake tracker also logs its full terminate error. Read only the notice body.
        python3 - "$out/notices.log" > "$out/notice-body.txt" <<'PYNOTICE'
from pathlib import Path
from sys import argv

entry = Path(argv[1]).read_text().split("notify Conversion failed | ", 1)[1]
print(entry.split(" | dialog-warning | xxplorer | ", 1)[0])
PYNOTICE
        rg -q 'cannot encode &lt;private&gt; &amp; photos' "$out/notice-body.txt" ||
            fail "failure notice did not show the last stderr line safely"
        ! rg -q 'fixture log begins' "$out/notice-body.txt" ||
            fail "failure notice did not shorten the log"
        rg -q 'fixture log begins' "$out/copied-details.txt" &&
            rg -q 'cannot encode <private> & photos' "$out/copied-details.txt" ||
            fail "Copy details did not put the full diagnostic on the Wayland clipboard"
        [[ ! -e "$HOME/media/converted/broken.webp" ]] || fail "failure published a partial file"
        ! find "$HOME/media" -name '.xxpart-*' -print -quit | rg -q . || fail "staged output left behind"
        echo "PASS failure notice showed the encoder tail alongside the tray job and copied full diagnostics while unfocused" >> "$W/report"
        cp -- "$W/report" "$out/convert-image-report.txt"
        touch "$W/passed"
        exit 0
    fi
    if [[ $request == queue ]]; then
        count_waiting() {
            python3 - "$XDG_STATE_HOME/xxplorer/state.sqlite" <<'PYQUEUED'
import sqlite3
from sys import argv
with sqlite3.connect(argv[1], timeout=1) as db:
    print(db.execute('select count(*) from session_conversion_waiting').fetchone()[0])
PYQUEUED
        }
        wait_count() {
            for _ in {1..45}; do
                [[ $(count_waiting) == "$1" ]] && return
                sleep .1
            done
            fail "expected $1 durable waiting conversions"
        }
        click "$point"
        for _ in {1..45}; do [[ -s "$W/active-encoder" ]] && break; sleep .15; done
        [[ -s "$W/active-encoder" ]] || fail "first encode did not enter the held fixture"
        wait_count 0
        for name in second third cancelled; do
            select_media_source "$name.mp4"
            "$W/keyboard" ctrl-shift-e
            add=$(wait_convert_button "$out/queue-add-$name.png")
            [[ -n $add ]] || fail "Add to queue was not shown for $name"
            # Choose the sheet's Add to queue button, not the adjacent Convert.
            read -r _ y <<< "$add"
            click "981 $y"
        done
        wait_count 3
        row=$(wait_ocr "$out/queue-before-crash.png" cancelled.mp4 220 600 570 799)
        [[ -n $row ]] || fail "queued cancellation fixture not shown"
        read -r _ y <<< "$row"
        click "1191 $y"
        wait_count 2
        echo "PASS queued work was durably recorded and one waiting conversion was cancelled before the crash" >> "$W/report"
        active_encoder=$(cat "$W/active-encoder")
        kill -KILL "$app"
        wait "$app" 2>/dev/null || :
        for _ in {1..30}; do
            child_state=$(ps -p "$active_encoder" -o stat= 2>/dev/null || :)
            [[ -z $child_state || $child_state == Z* ]] && break
            sleep .1
        done
        [[ -z $child_state || $child_state == Z* ]] || fail "the interrupted encode did not stop"
        "$cargo_target/debug/xxplorer" "$HOME/media" > "$out/queue-restart-app.log" 2>&1 &
        app=$!
        for _ in {1..60}; do [[ $(locations) == "$HOME/media"$'\t'* ]] && break; sleep .1; done
        [[ $(locations) == "$HOME/media"$'\t'* ]] || fail "restart did not open the original folder"
        offer=$(wait_ocr "$out/queue-offer.png" waiting 220 620 640 799)
        [[ -n $offer ]] || fail "restart did not offer the waiting queue"
        tesseract "$out/queue-offer.png" stdout --psm 11 2>/dev/null | rg -qi '2 conversions were waiting' || fail "the offer did not contain exactly two waiting conversions"
        touch "$W/release-encoder"
        sleep .8
        ! compgen -G "$HOME/media/* converted.mp4" >/dev/null || fail "a recovered conversion started without confirmation"
        # The compositor may finish maximizing after the first offer capture.
        offer=$(wait_ocr "$out/queue-offer.png" waiting 220 620 640 799)
        [[ -n $offer ]] || fail "the waiting offer vanished before it was accepted"
        read -r _ y <<< "$offer"
        click "1066 $y"
        for _ in {1..75}; do
            [[ -s "$HOME/media/second converted.mp4" && -s "$HOME/media/third converted.mp4" ]] && break
            sleep .15
        done
        for name in second third; do
            file="$HOME/media/$name converted.mp4"
            [[ -s $file ]] || fail "$name did not convert after restoring the queue"
            [[ $(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$file") == h264 ]] || fail "restored $name output is not H.264"
        done
        [[ ! -e "$HOME/media/active converted.mp4" && ! -e "$HOME/media/cancelled converted.mp4" ]] || fail "interrupted or cancelled work was replayed"
        wait_count 0
        echo "PASS after SIGKILL exactly two waiting jobs were offered, and only those jobs ran after Restore queue" >> "$W/report"
        grim "$out/queue-recovered.png"
        cp -- "$W/report" "$out/convert-$mode-report.txt"
        touch "$W/passed"
        exit 0
    elif [[ $request == metadata ]]; then
        metadata_tab=$(ocr_point "$out/convert-video.png" Metadata 820 1130)
        [[ -n $metadata_tab ]] || fail "Metadata tab not found"
        click "$metadata_tab"
        grim "$out/convert-metadata.png"
        markers=$(ocr_point "$out/convert-metadata.png" None 280 590)
        [[ -n $markers ]] || fail "Chapter marker picker not found"
        click "$markers"
        grim "$out/convert-metadata.png"
        keep_markers=$(ocr_point "$out/convert-metadata.png" source 335 500)
        [[ -n $keep_markers ]] || fail "Keep source markers option not found"
        click "$keep_markers"
        location=$(wait_ocr "$out/convert-metadata.png" location 370 865)
        [[ -n $location ]] || fail "Keep location option not found"
        click "$location"
        grim "$out/convert-metadata.png"
        title=$(ocr_point "$out/convert-metadata.png" Title 137 270)
        [[ -n $title ]] || fail "Title tag field not found"
        read -r _ title_y <<< "$title"
        click "410 $title_y"
        "$W/keyboard" n e w space t i t l e
        sleep .25
        grim "$out/convert-metadata.png"
        point=$(convert_button "$out/convert-metadata.png")
        [[ -n $point ]] || fail "Convert action not visible with Metadata tab open"
    elif [[ $request == bitrate ]]; then
        mode_choice=$(ocr_point "$out/convert-video.png" Average 940 1080)
        [[ -n $mode_choice ]] || fail "Average bitrate mode not found"
        click "$mode_choice"
        value=$(wait_ocr "$out/convert-bitrate.png" Average 640 825)
        [[ -n $value ]] || fail "Average bitrate input not shown"
        read -r x y <<< "$value"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a 5 5 0
        multi=$(wait_ocr "$out/convert-bitrate.png" Multi-pass 655 920)
        [[ -n $multi ]] || fail "Multi-pass checkbox not found"
        click "$multi"
        turbo=$(wait_ocr "$out/convert-bitrate.png" Turbo 750 1100)
        [[ -n $turbo ]] || fail "Turbo first pass checkbox not found"
        read -r x y <<< "$turbo"
        turbo_x=$((x - 33))
        click "$turbo_x $y"
        turbo_checked() {
            python3 - "$out/convert-bitrate.png" "$turbo_x" "$y" <<'PYTURBO'
from PIL import Image
from sys import argv
im = Image.open(argv[1]).convert('RGB')
x, y = map(int, argv[2:])
assert sum(min(im.getpixel((i, j))) > 190 for i in range(x-4, x+5) for j in range(y-4, y+5)) > 38
PYTURBO
        }
        for _ in {1..6}; do
            sleep .2
            grim "$out/convert-bitrate.png"
            turbo_checked 2>/dev/null && break
        done
        turbo_checked 2>/dev/null || fail "Turbo first pass did not stay checked"
        point=$(convert_button "$out/convert-bitrate.png")
        [[ -n $point ]] || fail "Convert action not visible with bitrate controls open"
    elif [[ $request == extra ]]; then
        "$W/pointer" 1280 800 move 603 643 wait 150 scroll 60 wait 95 scroll 60 wait 95 scroll 60 wait 95 scroll 60
        extra=$(wait_ocr "$out/convert-extra.png" Extra 140 450)
        [[ -n $extra ]] || fail "Extra options field not found"
        read -r _ y <<< "$extra"
        click "382 $((y+24))"
        "$W/keyboard" b f r a m e s equal 1 6 shift-semicolon r c minus l o o k a h e a d equal 1
        diagnostic=$(wait_ocr "$out/convert-extra-invalid.png" Lookahead 140 620)
        [[ -n $diagnostic ]] || fail "x265 did not report the incompatible lookahead and B-frame counts"
        [[ -z $(convert_button "$out/convert-extra-invalid.png") ]] || fail "Convert was enabled with rejected options"
        click "382 $((y+24))"
        "$W/keyboard" ctrl-a backspace k e y i n t equal 4
        for _ in {1..16}; do
            sleep .25
            grim "$out/convert-extra.png"
            point=$(convert_button "$out/convert-extra.png")
            [[ -z $point ]] || break
        done
        [[ -n $point ]] || fail "Convert was disabled after a successful encoder test"
    elif [[ $request == encoder ]]; then
        # The new row is just below the fold at this test viewport.
        "$W/pointer" 1280 800 move 593 639 wait 120 scroll 60 wait 100 scroll 60
        tune=$(wait_ocr "$out/convert-encoder.png" Tune 140 299)
        [[ -n $tune ]] || fail "Tune picker not found"
        read -r _ y <<< "$tune"
        click "210 $((y+23))"
        "$W/keyboard" home down down enter
        animation=$(wait_ocr "$out/convert-encoder.png" Animation 140 299)
        [[ -n $animation ]] || fail "x264 Animation tune was not selected"
        profile=$(ocr_point "$out/convert-encoder.png" Profile 302 467)
        [[ -n $profile ]] || fail "Profile picker not found"
        read -r _ y <<< "$profile"
        click "370 $((y+23))"
        "$W/keyboard" home down enter
        baseline=$(wait_ocr "$out/convert-encoder.png" Baseline 302 467)
        [[ -n $baseline ]] || fail "x264 Baseline profile was not selected"
        level=$(ocr_point "$out/convert-encoder.png" Level 465 629)
        [[ -n $level ]] || fail "Level picker not found"
        read -r _ y <<< "$level"
        click "548 $((y+23))"
        # 1080p30 disallows the 3.x entries. The keyboard skips them,
        # leaving Auto → 4.0 → 4.1. Check the exact level in the output
        # bitstream below, since sparse OCR often drops the short number.
        "$W/keyboard" home down down enter
        sleep .25
        grim "$out/convert-encoder.png"
        point=$(convert_button "$out/convert-encoder.png")
        [[ -n $point ]] || fail "Convert action not visible with encoder options"
    elif [[ $request == estimate ]]; then
        scroll_size_cards() {
            local amount=$1
            "$W/pointer" 1280 800 move 1035 650 wait 120 scroll "$amount" wait 90 scroll "$amount" wait 90 scroll "$amount" wait 90 scroll "$amount"
        }
        scroll_size_cards 60
        samples=$(wait_ocr "$out/convert-estimate.png" samples 646 894)
        [[ -n $samples ]] || fail "Constant quality did not show a sampled estimate"
        whole=$(ocr_point "$out/convert-estimate.png" file 890 1110)
        [[ -n $whole ]] || fail "Source card did not show the whole file"
        scroll_size_cards -60
        frames=$(wait_ocr "$out/convert-estimate-top.png" Frames 147 325)
        [[ -n $frames ]] || fail "Frames mode not found"
        click "$frames"
        end=$(wait_ocr "$out/convert-estimate-top.png" End 355 595)
        [[ -n $end ]] || fail "End frame field not found"
        read -r x y <<< "$end"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a backspace 4 8
        wait_frame_duration "$out/convert-estimate-top.png" 00:00:02.000 ||
            fail "Expected a two-second clip"
        scroll_size_cards 60
        encoded=$(wait_ocr "$out/convert-estimate-trim.png" Encoded 646 894)
        [[ -n $encoded ]] || fail "Estimate did not update to the short cut"
        packets=$(wait_ocr "$out/convert-estimate-trim.png" packets 890 1125)
        [[ -n $packets ]] || fail "Source card did not update to measured packet bytes"
        expected=$(ffprobe -v error -select_streams v:0 -show_entries packet=pts_time,size -of csv=p=0 "$HOME/media/clip.mp4" |
            awk -F , '$1 >= 0 && $1 < 2 { bytes += $2 } END { printf "%.1f", bytes / 1000 }')
        visible=$(python3 - "$out/convert-estimate-trim.png" <<'PYCARD' | tesseract stdin stdout --psm 11 2>/dev/null
from PIL import Image
from sys import argv, stdout
im = Image.open(argv[1]).crop((899, 470, 1137, 600))
im.resize((714, 390), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYCARD
        )
        [[ ${visible// /} == *"${expected}KB"* ]] || fail "Source size should be $expected KB, read $visible"
        point=$(convert_button "$out/convert-estimate-trim.png")
        [[ -n $point ]] || fail "Convert action not visible with the size cards"
    elif [[ $request == chapter-range ]]; then
        chapters=$(ocr_point "$out/convert-video.png" Chapters 150 350)
        [[ -n $chapters ]] || fail "Chapters mode not found"
        click "$chapters"
        first=$(wait_ocr "$out/convert-chapter-range.png" First 335 477)
        [[ -n $first ]] || fail "First chapter picker not shown"
        read -r x y <<< "$first"
        click "$((x + 20)) $((y + 26))"
        second=$(wait_ocr "$out/convert-chapter-range.png" Second 352 508)
        [[ -n $second ]] || fail "Second scene not offered in the chapter picker"
        click "$second"
        duration=$(wait_ocr "$out/convert-chapter-range.png" 00:00:01.000 600 880)
        [[ -n $duration ]] || fail "Chapter selection did not leave one second"
        point=$(convert_button "$out/convert-chapter-range.png")
        [[ -n $point ]] || fail "Convert action not visible after selecting the second chapter"
    elif [[ $request == range ]]; then
        chapters=$(ocr_point "$out/convert-video.png" Chapters 150 350)
        [[ -n $chapters ]] || fail "Chapters mode not found"
        click "$chapters"
        first=$(wait_ocr "$out/convert-range.png" First 290 645)
        [[ -n $first ]] || fail "Chapter range fields not shown"
        frames=$(ocr_point "$out/convert-range.png" Frames 147 325)
        [[ -n $frames ]] || fail "Frames mode not found"
        click "$frames"
        start=$(wait_ocr "$out/convert-range.png" Start 295 535)
        [[ -n $start ]] || fail "Start frame field not found"
        finish=$(ocr_point "$out/convert-range.png" End 355 625)
        [[ -n $finish ]] || fail "End frame field not found"
        read -r x y <<< "$start"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a backspace 7
        read -r x y <<< "$finish"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a backspace 2 0
        if ! wait_frame_duration "$out/convert-range.png" 00:00:00.584; then
            click "$x $((y + 24))"
            "$W/keyboard" ctrl-a backspace 2 0
            wait_frame_duration "$out/convert-range.png" 00:00:00.584 ||
                fail "The dialog did not take frames 7–20"
        fi
        # The end of frame 20 lies at 20/48 of the strip. Focus its end handle
        # and step back twice by a single source frame, leaving frames 7–18.
        film_y=$((y + 74))
        click "557 $film_y"
        "$W/keyboard" shift-left shift-left
        wait_frame_duration "$out/convert-range.png" 00:00:00.500 ||
            fail "End handle did not move back two frames"
        cp "$out/convert-range.png" "$out/convert-range-keyboard.png"
        # Drag the playhead, then use O and I on the focused strip to keep just that frame.
        "$W/pointer" 1280 800 move 715 "$film_y" wait 110 down wait 120 move 905 "$film_y" wait 220 up
        "$W/keyboard" o i
        wait_frame_duration "$out/convert-range-scrub.png" 00:00:00.042 ||
            fail "I and O did not set a one-frame range at the playhead"
        python3 - "$out/convert-range-keyboard.png" "$out/convert-range-scrub.png" <<'PYSCRUB' || fail "Scrubbing did not update the source frame preview"
from PIL import Image, ImageChops
from sys import argv
rect = (151, 152, 286, 212)
a, b = [Image.open(p).convert('RGB').crop(rect) for p in argv[1:]]
assert sum(value > 20 for value in ImageChops.difference(a, b).tobytes()) > 90
PYSCRUB
        read -r x y <<< "$start"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a backspace 7
        read -r x y <<< "$finish"
        click "$x $((y + 24))"
        "$W/keyboard" ctrl-a backspace 1 8
        wait_frame_duration "$out/convert-range.png" 00:00:00.500 ||
            fail "The dialog did not restore frames 7–18"
        point=$(convert_button "$out/convert-range.png")
        [[ -n $point ]] || fail "Convert action not visible after changing the clip range"
    elif [[ $request == video-drop ]]; then
        rate=$(ocr_point "$out/convert-video.png" Framerate 135 255 537 583)
        [[ -n $rate ]] || fail "Framerate field not shown"
        read -r _ y <<< "$rate"
        click "349 $y"
        "$W/keyboard" ctrl-a backspace 1 2
        start=$(ocr_point "$out/convert-video.png" Start 342 397 251 280)
        [[ -n $start ]] || fail "Start field not shown"
        read -r x y <<< "$start"
        click "$((x + 28)) $((y + 23))"
        "$W/keyboard" ctrl-a backspace 0 0 shift-semicolon 0 0 shift-semicolon 0 0 dot 5 0 0
        wait_frame_duration "$out/convert-drop-video-trimmed.png" 00:00:01.500 || fail "Initial clip was not trimmed"
        start_video_drag() {
            local producer=false screenshot="$out/convert-drop-video-producer-$1.png"
            GDK_BACKEND=wayland XX_DRAG_FIXTURE_LABEL=Files "$W/subtitle-drag" \
                "$HOME/incoming/alternate.mkv" "$HOME/incoming/caption.srt" > "$out/video-drag-$1.log" 2>&1 &
            drag_app=$!
            for _ in {1..12}; do
                sleep .2
                grim "$screenshot"
                if python3 - "$screenshot" <<'PYPRODUCER' | tesseract stdin stdout --psm 7 2>/dev/null | rg -iq '^Files$'; then
from PIL import Image
from sys import argv, stdout
Image.open(argv[1]).crop((15, 370, 103, 413)).resize((352, 172), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYPRODUCER
                    producer=true
                    break
                fi
            done
            [[ $producer == true ]] || fail "External video drag source not visible"
        }
        drag_video() {
            "$W/pointer" 1280 800 move 55 393 down wait 150 move 79 393 wait 180 move 443 186 wait 500 up
        }
        start_video_drag first
        drag_video
        keep=$(wait_ocr "$out/convert-drop-video-confirm.png" current 840 1040 590 700)
        [[ -n $keep ]] || fail "Video replacement did not ask for confirmation"
        [[ -z $(convert_button "$out/convert-drop-video-confirm.png" 700) ]] || fail "Convert stayed enabled under the replacement prompt"
        click "$keep"
        wait_frame_duration "$out/convert-drop-video-kept.png" 00:00:01.500 || fail "Declining the replacement changed the old clip range"
        # GPUI activates the receiver on drop, raising it over the fixture.
        kill "$drag_app"
        wait "$drag_app" || :
        start_video_drag second
        drag_video
        replace=$(wait_ocr "$out/convert-drop-video-approve.png" alternate.mkv 330 590 590 700)
        [[ -n $replace ]] || fail "Replacement prompt did not return after the second drop"
        read -r _ y <<< "$replace"
        # Sparse OCR skips the light primary button. The prompt and its two
        # actions share a row, with Replace video on the far right.
        click "1072 $((y + 10))"
        current=$(wait_ocr "$out/convert-drop-video-replaced.png" alternate.mkv 300 640 142 222)
        [[ -n $current ]] || fail "New source was not shown"
        runtime=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$HOME/incoming/alternate.mkv")
        expected_duration=$(awk -v t="$runtime" 'BEGIN { printf "00:00:%06.3f", t }')
        wait_frame_duration "$out/convert-drop-video-replaced.png" "$expected_duration" || fail "Replacement did not reset to the new whole clip"
        point=$(wait_convert_button "$out/convert-drop-video-replaced.png")
        [[ -n $point ]] || fail "Convert action not visible for replacement clip"
    elif [[ $request == subtitles ]]; then
        tab=$(ocr_point "$out/convert-video.png" Subtitles 790 975)
        [[ -n $tab ]] || fail "Subtitles tab not found"
        click "$tab"
        GDK_BACKEND=wayland "$W/subtitle-drag" "$HOME/sidecar:'beach,day.srt" > "$out/subtitle-drag.log" 2>&1 &
        drag_app=$!
        for _ in {1..12}; do
            sleep .2
            grim "$out/convert-subtitles.png"
            tesseract "$out/convert-subtitles.png" stdout --psm 11 2>/dev/null | rg -iq 'Drag subtitle' && break
        done
        drag=$(ocr_point "$out/convert-subtitles.png" Drag 0 104)
        [[ -n $drag ]] || fail "External subtitle drag source not visible"
        read -r x y <<< "$drag"
        "$W/pointer" 1280 800 move "$x" "$y" down wait 150 move "$((x+18))" "$y" wait 200 move 460 510 wait 450 up
        imported=$(wait_ocr "$out/convert-subtitles.png" Imported 145 410)
        [[ -n $imported ]] || fail "Dropped subtitle not listed"
        keep=$(ocr_point "$out/convert-subtitles.png" Keep 740 950)
        [[ -n $keep ]] || fail "Keep track control not found"
        click "$keep"
        # The Keep and Burn in checkboxes are adjacent on the same embedded row.
        # Sparse OCR can read the short Burn label as "Bum".
        read -r x y <<< "$keep"
        click "$((x+44)) $y"
        grim "$out/convert-subtitles.png"
        point=$(convert_button "$out/convert-subtitles.png")
        [[ -n $point ]] || fail "Convert action not visible with subtitle controls"
    elif [[ $request == presets ]]; then
        fast=$(wait_ocr "$out/convert-presets.png" Fast 650 970 100 184)
        [[ -n $fast ]] || fail "Fast 1080p30 was not the initial software preset"
        click "$fast"
        general=$(wait_ocr "$out/convert-presets-general.png" General 635 990 125 445)
        [[ -n $general ]] || fail "General group not shown"
        [[ -n $(ocr_point "$out/convert-presets-general.png" Web 635 990 150 490) ]] || fail "Web group not shown"
        "$W/keyboard" home down down down down down down
        group=$(wait_ocr "$out/convert-presets-matroska.png" Matroska 635 990 125 490)
        [[ -n $group ]] || fail "Matroska group not shown"
        if [[ ${XX_E2E_EXPECT_VAAPI:-0} == 1 ]]; then
            "$W/keyboard" end
            vaapi=$(wait_ocr "$out/convert-presets-hardware.png" VAAPI 635 990 125 490)
            [[ -n $vaapi ]] || fail "Tested VAAPI device group not shown"
            "$W/keyboard" home down down down down down down
        fi
        "$W/keyboard" enter
        # At 1x OCR sometimes reads the numeral in AV1 as an I. The format
        # and audio encoders are checked in the published file below.
        chosen=$(wait_ocr "$out/convert-presets-selected.png" MKV 650 970 100 184)
        [[ -n $chosen ]] || fail "AV1 MKV preset not selected"
        point=$(convert_button "$out/convert-presets-selected.png")
        [[ -n $point ]] || fail "Convert action not visible with the AV1 MKV preset"
    elif [[ $request == filters ]]; then
        preset=$(ocr_point "$out/convert-video.png" Preset 560 650 80 145)
        [[ -n $preset ]] || preset=$(ocr_point "$out/convert-video.png" from 560 650 80 145)
        [[ -n $preset ]] || fail "Video preset picker not found"
        read -r _ y <<< "$preset"
        click "815 $y"
        fast=$(wait_ocr "$out/convert-filters-preset.png" Fast 650 925 130 410)
        [[ -n $fast ]] || fail "8-bit H.264 preset not offered"
        click "$fast"
        tab=$(wait_ocr "$out/convert-filters.png" Filters 325 475)
        [[ -n $tab ]] || fail "Filters tab not found"
        [[ -n $(ocr_point "$out/convert-filters.png" Fast 650 925 100 150) ]] || fail "8-bit H.264 preset not selected"
        click "$tab"
        grim "$out/convert-filters.png"
        gray=$(ocr_point "$out/convert-filters.png" Grayscale 300 880)
        [[ -n $gray ]] || fail "Grayscale checkbox not found"
        click "$gray"
        grim "$out/convert-filters.png"
        point=$(convert_button "$out/convert-filters.png")
        [[ -n $point ]] || fail "Convert action not visible with Filters tab open"
    elif [[ $request == crop || $request == crop-custom ]]; then
        dimensions_tab=$(ocr_point "$out/convert-video.png" Dimensions 155 295)
        [[ -n $dimensions_tab ]] || fail "Dimensions tab not found"
        click "$dimensions_tab"
        grim "$out/convert-crop.png"
        if [[ $request == crop ]]; then
            crop_mode=$(wait_ocr "$out/convert-crop.png" Automatic 610 1100)
            [[ -n $crop_mode ]] || fail "Automatic crop mode not found"
            click "$crop_mode"
            # Scroll the settings area to the analysis note. The expanded filmstrip
            # leaves the bottom of the crop card just below the fold at 800px.
            "$W/pointer" 1280 800 move 780 615 scroll 86
            for _ in {1..20}; do
                sleep .2
                grim "$out/convert-crop.png"
                tesseract "$out/convert-crop.png" stdout --psm 11 2>/dev/null | rg -iq '10 frames sampled' && break
            done
            tesseract "$out/convert-crop.png" stdout --psm 11 2>/dev/null | rg -iq '10 frames sampled' || fail "Crop analysis results not shown"
        else
            crop_mode=$(wait_ocr "$out/convert-crop.png" Custom 850 1140)
            [[ -n $crop_mode ]] || fail "Custom crop mode not found"
            click "$crop_mode"
            grim "$out/convert-crop.png"
            for edge in Top Bottom; do
                grim "$out/convert-crop.png"
                edge_point=$(ocr_point "$out/convert-crop.png" "$edge" 610 1120)
                if [[ -z $edge_point ]]; then
                    "$W/pointer" 1280 800 move 780 615 scroll 90
                    edge_point=$(wait_ocr "$out/convert-crop.png" "$edge" 610 1120)
                fi
                [[ -n $edge_point ]] || fail "$edge margin not found"
                read -r x y <<< "$edge_point"
                click "$x $((y + 23))"
                "$W/keyboard" ctrl-a 2 0
            done
            grim "$out/convert-crop.png"
        fi
        point=$(convert_button "$out/convert-crop.png")
        [[ -n $point ]] || fail "Convert action not visible with Cropping controls"
    elif [[ $request == dimensions ]]; then
        dimensions_tab=$(ocr_point "$out/convert-video.png" Dimensions 155 295)
        [[ -n $dimensions_tab ]] || fail "Dimensions tab not found"
        click "$dimensions_tab"
        limit=$(wait_ocr "$out/convert-dimensions.png" 1080p 275 700)
        [[ -n $limit ]] || fail "Resolution limit picker not found"
        click "$limit"
        "$W/keyboard" end enter
        for _ in {1..10}; do
            sleep .2
            grim "$out/convert-dimensions.png"
            [[ -n $(ocr_point "$out/convert-dimensions.png" Width 265 550) ]] && break
        done
        for field in Width Height; do
            field_point=$(ocr_point "$out/convert-dimensions.png" "$field" 265 550)
            [[ -n $field_point ]] || fail "$field field not found"
            read -r x y <<< "$field_point"
            click "$x $((y + 23))"
            if [[ $field == Width ]]; then digits=(3 0 3); else digits=(4 9 9); fi
            "$W/keyboard" ctrl-a "${digits[@]}"
        done
        # The focus ring and the checked box combine into one word in sparse OCR.
        # The checkbox follows the Height field, centred on its input line.
        click "$((x + 83)) $((y + 38))"
        grim "$out/convert-dimensions.png"
        rotate=$(ocr_point "$out/convert-dimensions.png" Rotate 137 275)
        [[ -n $rotate ]] || fail "Rotate picker not found"
        read -r _ y <<< "$rotate"
        click "325 $y"
        "$W/keyboard" home down enter
        sleep .25
        grim "$out/convert-dimensions.png"
        point=$(convert_button "$out/convert-dimensions.png")
        [[ -n $point ]] || fail "Convert action not visible with Dimensions tab open"
    elif [[ $mode == video ]]; then
        audio_tab=$(ocr_point "$out/convert-video.png" Audio 650 800)
        [[ -n $audio_tab ]] || fail "Audio tab not found"
        click "$audio_tab"
        grim "$out/convert-audio.png"
        codec=$(ocr_point "$out/convert-audio.png" Automatic 290 480)
        [[ -n $codec ]] || fail "first output audio codec picker not found"
        click "$codec"
        "$W/keyboard" home down down enter
        sleep .25
        grim "$out/convert-audio-opus.png"
        point=$(convert_button "$out/convert-audio-opus.png")
        [[ -n $point ]] || fail "Convert action not visible with Audio tab open"
    elif [[ $request == image-drop ]]; then
        # A second window from the same xxplorer instance provides actual file drag data.
        "$cargo_target/debug/xxplorer" --new-window "$HOME/incoming" > "$out/convert-drop-image-producer.log" 2>&1
        for _ in {1..80}; do
            [[ $(locations) == *"$HOME/incoming"$'\t'* ]] && break
            sleep .1
        done
        [[ $(locations) == *"$HOME/incoming"$'\t'* ]] || fail "Source xxplorer window did not open"
        found=false
        for _ in {1..12}; do
            sleep .25
            grim "$out/convert-drop-image-producer.png"
            if python3 - "$out/convert-drop-image-producer.png" <<'PYDRAGSOURCE' | tesseract stdin stdout --psm 7 2>/dev/null | rg -iq second; then
from PIL import Image
from sys import argv, stdout
Image.open(argv[1]).crop((243, 88, 349, 116)).resize((424, 112), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYDRAGSOURCE
                found=true
                break
            fi
        done
        [[ $found == true ]] || fail "File row in the source window not found"
        click "300 101"
        "$W/pointer" 1280 800 move 300 101 down wait 140 move 312 101 wait 100 move 351 108 wait 150 \
            move 480 144 wait 130 move 650 174 wait 240 move 802 178 wait 800 up &
        dragging=$!
        sleep 1.1
        grim "$out/convert-drop-image-dragging.png"
        wait "$dragging"
        added=$(wait_ocr "$out/convert-drop-image-batch.png" Added 140 430 627 700)
        [[ -n $added ]] || fail "Dragging from xxplorer did not add the image"
        point=$(wait_convert_button "$out/convert-drop-image-batch.png")
        [[ -n $point ]] || fail "Convert action not visible after a source drop"
    elif [[ $request == image-naming ]]; then
        "$W/pointer" 1280 800 move 776 655 wait 80 scroll 150 wait 80 scroll 150 wait 80 scroll 150
        file_label=$(wait_ocr "$out/convert-image-naming.png" File 450 565 450 690)
        [[ -n $file_label ]] || fail "File name pattern field not shown"
        read -r x y <<< "$file_label"
        click "$((x + 40)) $((y + 24))"
        "$W/keyboard" ctrl-a shift-leftbracket w shift-rightbracket x shift-leftbracket h shift-rightbracket
        error=$(wait_ocr "$out/convert-image-naming-collision.png" adding 140 910 700 760)
        [[ -n $error ]] || fail "Pattern collision was not shown"
        [[ -z $(convert_button "$out/convert-image-naming-collision.png") ]] || fail "Collision left Convert enabled"
        [[ ! -d "$HOME/media/converted" ]] || fail "Name preflight wrote to the destination"
        "$W/keyboard" end minus shift-leftbracket d a t e shift-rightbracket minus shift-leftbracket n shift-rightbracket
        point=
        for _ in {1..15}; do
            sleep .3
            grim "$out/convert-image-naming-ready.png"
            point=$(convert_button "$out/convert-image-naming-ready.png")
            [[ -z $point ]] || break
        done
        [[ -n $point ]] || fail "Adding a sequence number did not enable Convert"
        echo "PASS colliding image names disabled Convert without writing to the destination" >> "$W/report"
    elif [[ $request == image-format ]]; then
        format=$(ocr_point "$out/convert-image.png" WebP 290 650)
        [[ -n $format ]] || fail "Image format picker not found"
        read -r _ y <<< "$format"
        click "353 $y"
        png=$(wait_ocr "$out/image-format-options.png" PNG 290 650 320 700)
        [[ -n $png ]] || fail "PNG format option not found"
        click "$png"
        depth=$(wait_ocr "$out/image-format-options.png" Bit 139 185)
        [[ -n $depth ]] || fail "PNG bit depth setting not found"
        read -r _ y <<< "$depth"
        click "411 $y"
        sixteen=$(wait_ocr "$out/image-format-options.png" 16-bit 290 620)
        [[ -n $sixteen ]] || fail "16-bit PNG option not found"
        click "$sixteen"
        interlaced=$(wait_ocr "$out/image-format-options.png" Interlaced 305 720)
        [[ -n $interlaced ]] || fail "PNG interlacing checkbox not found"
        click "$interlaced"
        alpha=$(wait_ocr "$out/image-format-options.png" transparency 305 660)
        [[ -n $alpha ]] || fail "PNG transparency checkbox not found"
        click "$alpha"
        grim "$out/image-format-chosen.png"
        point=$(convert_button "$out/image-format-chosen.png")
        [[ -n $point ]] || fail "Convert action not visible with PNG options selected"
    elif [[ $request == image-gain ]]; then
        format=$(ocr_point "$out/convert-image.png" WebP 290 650)
        [[ -n $format ]] || fail "Image format picker not found"
        read -r _ y <<< "$format"
        click "353 $y"
        "$W/keyboard" home down enter
        colour=$(wait_ocr "$out/image-gain-controls.png" Colour 690 805)
        [[ -n $colour ]] || fail "Colour tab not found"
        click "$colour"
        profile=$(wait_ocr "$out/image-gain-controls.png" profile 165 270)
        [[ -n $profile ]] || fail "Colour profile picker not found"
        read -r _ y <<< "$profile"
        click "410 $y"
        "$W/keyboard" home down enter
        gain=$(wait_ocr "$out/image-gain-controls.png" HDR 139 166)
        [[ -n $gain ]] || fail "HDR gain map picker not found"
        read -r _ y <<< "$gain"
        click "410 $y"
        "$W/keyboard" home down enter
        sleep .35
        grim "$out/image-gain-chosen.png"
        keep=$(ocr_point "$out/image-gain-chosen.png" Keep 290 620 "$((y - 20))" "$((y + 10))")
        [[ -n $keep ]] || fail "Keep gain map was not selected"
        point=$(convert_button "$out/image-gain-chosen.png")
        [[ -n $point ]] || fail "Convert action not visible with Keep gain map selected"
    elif [[ $request == image-colour ]]; then
        format=$(ocr_point "$out/convert-image.png" WebP 290 650)
        [[ -n $format ]] || fail "Image format picker not found"
        read -r _ y <<< "$format"
        click "353 $y"
        "$W/keyboard" home down down down enter
        colour=$(wait_ocr "$out/image-colour-controls.png" Colour 690 805)
        [[ -n $colour ]] || fail "Colour tab not found"
        click "$colour"
        profile=$(wait_ocr "$out/image-colour-controls.png" profile 165 270)
        [[ -n $profile ]] || fail "Colour profile picker not found"
        read -r _ y <<< "$profile"
        click "410 $y"
        "$W/keyboard" home down down enter
        intent=$(wait_ocr "$out/image-colour-controls.png" Rendering 140 245)
        [[ -n $intent ]] || fail "Rendering intent picker not found"
        read -r _ y <<< "$intent"
        click "410 $y"
        "$W/keyboard" home down down enter
        flatten=$(wait_ocr "$out/image-colour-controls.png" Flatten 140 245)
        [[ -n $flatten ]] || fail "JPEG flatten colour field not found"
        read -r _ y <<< "$flatten"
        click "410 $y"
        "$W/keyboard" ctrl-a shift-3 2 a 7 5 b c
        gray=$(wait_ocr "$out/image-colour-controls.png" Grayscale 290 590)
        [[ -n $gray ]] || fail "Grayscale option not found"
        click "$gray"
        grim "$out/image-colour-chosen.png"
        point=$(convert_button "$out/image-colour-chosen.png")
        [[ -n $point ]] || fail "Convert action not visible with Colour tab open"
    elif [[ $request == image-metadata ]]; then
        metadata_tab=$(ocr_point "$out/convert-image.png" Metadata 890 1115)
        [[ -n $metadata_tab ]] || fail "Image Metadata tab not found"
        click "$metadata_tab"
        for label in Date Location Tags Embedded Give; do
            checkbox=$(wait_ocr "$out/image-metadata-controls.png" "$label" 155 310)
            [[ -n $checkbox ]] || fail "Image metadata option not found: $label"
            click "$checkbox"
        done
        grim "$out/image-metadata-chosen.png"
        point=$(convert_button "$out/image-metadata-chosen.png")
        [[ -n $point ]] || fail "Convert action not visible with image Metadata tab open"
    elif [[ $request == image-preview ]]; then
        measured=$(wait_ocr "$out/compare-fit.png" measured 840 1136)
        [[ -n $measured ]] || fail "Fit did not measure a whole image"
        read -r _ estimate_y <<< "$measured"
        total_card=$(python3 - "$out/compare-fit.png" "$estimate_y" <<'PYBATCHCARD' | tesseract stdin stdout --psm 6 2>/dev/null
from PIL import Image
from sys import argv, stdout
y = int(argv[2])
tile = Image.open(argv[1]).crop((989, y-96, 1138, y-12))
tile.resize((596, 336), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYBATCHCARD
        )
        [[ ${total_card// /} == *"All2"* && $total_card == *"KB"* ]] ||
            fail "Batch estimate card not visible: $total_card"
        actual=$(ocr_point "$out/compare-fit.png" 100 1000 1100)
        [[ -n $actual ]] || fail "100% preview control not found"
        click "$actual"
        sampled=$(wait_ocr "$out/compare-actual.png" sample 843 1136)
        [[ -n $sampled ]] || fail "100% did not report a regional encode"
        zoom=$(ocr_point "$out/compare-fit.png" 200 1000 1136)
        [[ -n $zoom ]] || fail "200% preview control not found"
        click "$zoom"
        sampled=$(wait_ocr "$out/compare-zoom.png" sample 843 1136)
        [[ -n $sampled ]] || fail "200% did not report a regional encode"
        drawn_viewport() {
            python3 - "$out/compare-zoom.png" <<'PYVIEWPORT'
from collections import Counter
from PIL import Image
from sys import argv
im = Image.open(argv[1]).convert('RGB')
cols, rows = Counter(), Counter()
for y in range(150, 660):
    for x in range(839, 1138):
        r, g, b = im.getpixel((x, y))
        if b - g > 60 and b - r > 25:
            cols[x] += 1
            rows[y] += 1
xs = [x for x in cols if cols[x] > 100]
ys = [y for y in rows if rows[y] > 220]
if xs and ys:
    print(min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)
PYVIEWPORT
        }
        # The encode badge can paint before GPUI has decoded its PNG proxies.
        view=
        for _ in {1..16}; do
            view=$(drawn_viewport)
            [[ -z $view ]] || break
            sleep .15
            grim "$out/compare-zoom.png"
        done
        read -r left top width height <<< "$view"
        [[ -n $height && $width -ge 290 && $height -ge 205 ]] || fail "The zoom viewport was not drawn"
        middle_y=$((top + height / 2))
        start_x=$((left + 45))
        "$W/pointer" 1280 800 move "$start_x" "$middle_y" wait 100 down wait 110 move "$((start_x + 160))" "$middle_y" wait 130 up
        for _ in {1..16}; do
            sleep .3
            grim "$out/compare-panned.png"
            if python3 - "$out/compare-zoom.png" "$out/compare-panned.png" "$start_x" "$middle_y" <<'PYPAN'
from PIL import Image
from sys import argv
x, y = map(int, argv[3:])
a, b = [Image.open(p).convert('RGB').getpixel((x, y)) for p in argv[1:3]]
assert a[0] - b[0] >= 7
PYPAN
            then
                panned=yes
                break
            fi
        done
        [[ ${panned:-} == yes ]] || fail "Panning did not update the visible source pixels"
        middle_x=$((left + width / 2))
        destination_x=$((middle_x + 52))
        "$W/pointer" 1280 800 move "$middle_x" "$middle_y" wait 140 down wait 100 move "$destination_x" "$middle_y" wait 140 up
        grim "$out/compare-divider.png"
        "$W/keyboard" left
        sleep .25
        grim "$out/compare-divider-key.png"
        python3 - "$out/compare-divider.png" "$out/compare-divider-key.png" "$middle_x" "$destination_x" "$middle_y" <<'PYDIVIDER' ||
from PIL import Image
from statistics import median
from sys import argv
original, target, y = map(int, argv[3:])
def line(path):
    im = Image.open(path).convert('RGB')
    return median(x for x in range(original - 10, target + 15)
                  if sum(min(im.getpixel((x, row))) > 190 for row in range(y - 65, y + 65)) > 117)
a, b = [line(p) for p in argv[1:3]]
assert a - original >= 43 and 1 <= a - b <= 5, (original, target, a, b)
PYDIVIDER
            fail "Split divider did not follow the pointer and Left key"
        [[ ! -d "$HOME/media/converted" ]] || fail "Image preview wrote to the destination"
        point=$(convert_button "$out/compare-divider-key.png")
        [[ -n $point ]] || fail "Convert action not visible with the zoom open"
    elif [[ $request == image-geometry ]]; then
        format=$(ocr_point "$out/convert-image.png" WebP 290 650)
        [[ -n $format ]] || fail "Image format picker not found"
        read -r _ y <<< "$format"
        click "353 $y"
        "$W/keyboard" home down down down down down enter
        png=$(wait_ocr "$out/convert-image-geometry.png" PNG 290 600)
        [[ -n $png ]] || fail "PNG was not selected"
        tab=$(wait_ocr "$out/convert-image-geometry.png" crop 400 625)
        [[ -n $tab ]] || fail "Size and crop tab not found"
        click "$tab"
        crop=$(wait_ocr "$out/convert-image-geometry.png" None 278 527)
        [[ -n $crop ]] || fail "Image crop picker not found"
        click "$crop"
        free=$(wait_ocr "$out/convert-image-geometry.png" Free 290 620)
        [[ -n $free ]] || fail "Free crop option not found"
        click "$free"
        preview=$(wait_ocr "$out/convert-image-geometry.png" preview 905 1115)
        [[ -n $preview ]] || fail "Crop preview not shown"
        get_crop_bounds() {
            python3 - "$out/convert-image-geometry.png" <<'PYCROPSOURCE'
from PIL import Image
from sys import argv
from collections import Counter
im = Image.open(argv[1]).convert("RGB")
xs, ys = Counter(), Counter()
for y in range(180, 686):
    for x in range(870, 1137):
        r, g, b = im.getpixel((x, y))
        if b - g > 11 and b - r > 7:
            xs[x] += 1
            ys[y] += 1
xs = [x for x in xs if xs[x] > 60]
ys = [y for y in ys if ys[y] > 160]
if xs and ys:
    l, t = min(xs), min(ys)
    w, h = max(xs) + 1 - l, max(ys) + 1 - t
    if 242 <= w <= 247 and 145 <= h <= 150:
        print(l, t, w, h)
PYCROPSOURCE
        }
        area=
        for _ in {1..14}; do
            sleep .25
            grim "$out/convert-image-geometry.png"
            area=$(get_crop_bounds)
            [[ -z $area ]] || break
        done
        [[ -n $area ]] || fail "The image crop preview did not render"
        read -r l t w h <<< "$area"
        x1=$((l + w * 8 / 100))
        y1=$((t + h * 20 / 100))
        x2=$((l + w * 60 / 100))
        y2=$((t + h * 70 / 100))
        "$W/pointer" 1280 800 move "$x1" "$y1" wait 120 down wait 170 move "$x2" "$y2" wait 190 up
        "$W/keyboard" shift-right
        sleep .25
        grim "$out/convert-image-crop-edited.png"
        point=$(convert_button "$out/convert-image-crop-edited.png")
        [[ -n $point ]] || fail "Convert action not visible after drawing the crop"
    elif [[ $request == image ]]; then
        "$W/pointer" 1280 800 move 778 654 wait 120 scroll 90 wait 95 scroll 90 wait 95 scroll 90
        move_originals=$(wait_ocr "$out/convert-image-trash.png" Move 820 865 595 684)
        [[ -n $move_originals ]] || fail "Move originals to Trash control not found"
        read -r x y <<< "$move_originals"
        # Target the box left of the first word, not the copy in the hint or
        # a neighboring destination control after the form scrolls.
        click "$((x - 33)) $y"
        grim "$out/convert-image-trash.png"
        python3 - "$out/convert-image-trash.png" "$((x - 33))" "$y" <<'PYCHECKED' || fail "Move originals checkbox did not turn on"
from PIL import Image
from sys import argv
x, y = map(int, argv[2:])
im = Image.open(argv[1]).convert('RGB')
assert sum(min(p) > 185 for p in im.crop((x - 5, y - 5, x + 6, y + 6)).getdata()) >= 18
PYCHECKED
        point=$(convert_button "$out/convert-image-trash.png")
        [[ -n $point ]] || fail "Convert action not visible with Trash originals selected"
    elif [[ $request == overwrite ]]; then
        "$W/pointer" 1280 800 move 776 655 wait 80 scroll 150 wait 80 scroll 150 wait 80 scroll 150
        picker=$(wait_ocr "$out/convert-overwrite.png" number 650 800 602 660)
        [[ -n $picker ]] || fail "Output conflict picker not found"
        click "$picker"
        "$W/keyboard" home down enter
        sleep .3
        grim "$out/convert-overwrite.png"
        [[ -n $(ocr_point "$out/convert-overwrite.png" Overwrite 630 820) ]] || fail "Overwrite was not selected"
        point=$(convert_button "$out/convert-overwrite.png")
        [[ -n $point ]] || fail "Convert action not visible with Overwrite selected"
    fi
    click "$point"
    if [[ $request == range ]]; then
        # Retry only when the sheet is still open after the virtual pointer click.
        # Closing it synchronously enqueues the job, so a closed sheet is never clicked again.
        grim "$out/range-submit.png"
        if tesseract "$out/range-submit.png" stdout --psm 11 2>/dev/null | rg -iq 'Convert video'; then
            point=$(convert_button "$out/range-submit.png")
            [[ -z $point ]] || click "$point"
        fi
    fi
    if [[ $mode == image ]]; then
        if [[ $request == image-geometry ]]; then
            target="$HOME/media/converted/frame.png"
        elif [[ $request == image-metadata ]]; then
            target="$HOME/media/converted/source.webp"
        elif [[ $request == image-colour ]]; then
            target="$HOME/media/converted/colours.jpg"
        elif [[ $request == image-gain ]]; then
            target="$HOME/media/converted/gain.avif"
        elif [[ $request == image-drop ]]; then
            target="$HOME/media/converted/first.webp"
        elif [[ $request == image-naming ]]; then
            target="$HOME/media/converted/2048x1109-2000-01-01-1.webp"
        elif [[ $request == image-format ]]; then
            target="$HOME/media/converted/pixels.png"
        elif [[ $request == image-preview ]]; then
            target="$HOME/media/converted/first.webp"
        else
            target="$HOME/media/converted/a.webp"
        fi
    elif [[ $request == video-drop ]]; then
        target="$HOME/incoming/alternate converted.mp4"
    elif [[ $request == extra || $request == presets ]]; then
        target="$HOME/media/clip converted.mkv"
    else
        target="$HOME/media/clip converted.mp4"
    fi
    if [[ $request == overwrite ]]; then
        for _ in {1..100}; do
            [[ $(vipsheader -f width "$target" 2>/dev/null || :) == 2048 ]] && break
            sleep .15
        done
    else
        for _ in {1..100}; do [[ -s $target ]] && break; sleep .15; done
    fi
    [[ -s $target ]] || fail "converted file not published"
    if [[ $request == image-drop ]]; then
        incoming="$HOME/incoming/converted/second.webp"
        for _ in {1..50}; do [[ -s $incoming ]] && break; sleep .15; done
        [[ -s $incoming ]] || fail "The queued batch did not include the dropped image"
        [[ $(vipsheader -f width "$incoming" 2>/dev/null) == 290 ]] || fail "Unexpected dropped output geometry"
        [[ -s "$HOME/media/first.png" && -s "$HOME/incoming/second.png" ]] || fail "The source images were moved"
        echo "PASS an xxplorer file drag expanded the open batch and both sources converted in their own folders" >> "$W/report"
    elif [[ $request == image-naming ]]; then
        second="$HOME/media/converted/2048x1109-2000-01-01-2.webp"
        for _ in {1..45}; do [[ -s "$second" ]] && break; sleep .2; done
        [[ -s $second ]] || fail "Second numbered image was not published"
        for output in "$target" "$second"; do
            width=$(vipsheader -f width "$output" 2>/dev/null)
            height=$(vipsheader -f height "$output" 2>/dev/null)
            [[ $width == 2048 && $height == 1109 ]] || fail "Named dimensions differ from the file"
        done
        echo "PASS adding {n} published both names, with the dates and encoded pixel dimensions" >> "$W/report"
    elif [[ $request == image-format ]]; then
        python3 - "$target" <<'PYFORMATCHECK' ||
from pathlib import Path
from PIL import Image
from sys import argv
path = Path(argv[1])
ihdr = path.read_bytes()[:29]
assert ihdr[12:16] == b"IHDR"
assert (ihdr[24], ihdr[25], ihdr[28]) == (16, 2, 1), (ihdr[24], ihdr[25], ihdr[28])
assert min(Image.open(path).getpixel((3, 3))) >= 254
PYFORMATCHECK
            fail "PNG was not 16-bit, RGB without transparency, and interlaced"
        echo "PASS Format controls published a 16-bit interlaced PNG and flattened its transparency" >> "$W/report"
    elif [[ $request == image-gain ]]; then
        avifgainmaputil printmetadata "$target" > "$W/encoded-gain.log" 2>&1 || fail "The published AVIF had no readable gain map"
        awk '/Alternate headroom:/ { if ($4 > 1) good=1 } END { exit !good }' "$W/encoded-gain.log" ||
            fail "The published AVIF did not retain HDR headroom"
        echo "PASS the Colour tab enabled Keep for compatible AVIF and exported a file with an active HDR gain map" >> "$W/report"
    elif [[ $request == image-colour ]]; then
        vipsheader -f icc-profile-data "$target" 2>/dev/null | base64 -d > "$W/colour.icc"
        python3 - "$target" "$W/colour.icc" <<'PYCOLOURCHECK' ||
from PIL import Image
from pathlib import Path
from sys import argv
im = Image.open(argv[1]).convert("RGB")
matte = im.getpixel((20, 25))
gray = im.getpixel((165, 95))
assert "Display P3".encode("utf-16-be") in Path(argv[2]).read_bytes()
assert all(abs(v - wanted) <= 7 for v, wanted in zip(matte, (42, 117, 188))), matte
assert max(gray) - min(gray) <= 4, gray
PYCOLOURCHECK
            fail "JPEG did not have the selected profile, background and neutral opaque pixels"
        echo "PASS the Colour tab wrote Display P3, changed transparent pixels to the requested JPEG matte, and removed chroma from opaque pixels" >> "$W/report"
    elif [[ $request == image-metadata ]]; then
        vipsheader -a "$target" > "$W/metadata-header" 2>/dev/null
        rg -q 'exif-ifd3-GPSLatitude' "$W/metadata-header" || fail "Opted-in GPS not published"
        rg -q 'jpeg-thumbnail-data' "$W/metadata-header" || fail "Opted-in thumbnail not published"
        ! rg -q 'DateTimeOriginal|LensModel|xmp-data' "$W/metadata-header" || fail "Disabled EXIF or XMP remained"
        python3 - "$target" "$HOME/media/source.jpg" <<'PYMETADATACHECK' ||
import os, sys
target, source = sys.argv[1:]
assert 'user.xdg.tags' not in os.listxattr(target)
assert os.getxattr(source, 'user.xdg.tags') == b'fixture'
assert os.stat(target).st_mtime != os.stat(source).st_mtime
PYMETADATACHECK
            fail "Disabled mtime or file tags were kept, or the source tags changed"
        sha256sum --status -c "$W/metadata-source.sha256" || fail "The source image was modified"
        echo "PASS image Metadata controls independently kept GPS and thumbnail, stripped camera, date taken and XMP/tags, and left the new mtime" >> "$W/report"
    elif [[ $request == image-preview ]]; then
        for _ in {1..50}; do [[ -s "$HOME/media/converted/second.webp" ]] && break; sleep .15; done
        [[ -s "$HOME/media/converted/second.webp" ]] || fail "comparison batch did not publish both images"
        measured_bytes=$(stat -c %s "$target")
        expected_size=$(awk -v n="$measured_bytes" 'BEGIN { if (n < 1000) printf "%dB", n; else printf "%.1fKB", n/1000 }')
        card_size() {
            local screenshot=$1 label lx ly
            label=$(ocr_point "$screenshot" This 840 980)
            read -r lx ly <<< "$label"
            [[ -n $ly ]] || return 1
            python3 - "$screenshot" "$ly" <<'PYCARD' | tesseract stdin stdout --psm 7 -c tessedit_char_whitelist=0123456789.KB 2>/dev/null | tr -d '[:space:]'
from PIL import Image
from sys import argv, stdout
im = Image.open(argv[1])
y = int(argv[2])
tile = im.crop((846, y + 12, 907, y + 35)).convert('L')
tile.resize((tile.width * 8, tile.height * 8), Image.Resampling.LANCZOS).save(stdout.buffer, 'PNG')
PYCARD
        }
        fit_size=$(card_size "$out/compare-fit.png")
        zoom_size=$(card_size "$out/compare-divider-key.png")
        [[ $fit_size == "$expected_size" && $zoom_size == "$expected_size" ]] ||
            fail "preview size did not match published bytes: Fit $fit_size, zoom $zoom_size, expected $expected_size"
        echo "PASS Fit measured the published size, 200% encoded a pannable region, divider responded to mouse and keyboard, and zoom kept the whole-image size" >> "$W/report"
    elif [[ $request == image-geometry ]]; then
        read -r final_w final_h pixel_r pixel_g pixel_b < <(
            python3 - "$target" <<'PYEXPORTEDCROP'
from PIL import Image
from sys import argv
im = Image.open(argv[1]).convert("RGB")
print(*im.size, *im.getpixel((0, 0)))
PYEXPORTEDCROP
        )
        [[ $final_w -ge 204 && $final_w -le 212 && $final_h -ge 116 && $final_h -le 124 ]] ||
            fail "drawn crop exported at unexpected dimensions $final_w × $final_h"
        [[ $pixel_r -ge 53 && $pixel_r -le 55 && $pixel_g -ge 51 && $pixel_g -le 53 && $pixel_b == 225 ]] ||
            fail "first pixel does not reflect the keyboard nudge: $pixel_r $pixel_g $pixel_b"
        readout=$(tesseract "$out/convert-image-crop-edited.png" stdout --psm 11 2>/dev/null |
            sed -En 's/^[Tt]his image[^0-9]*([0-9]+)[[:space:]]*[x×][[:space:]]*([0-9]+).*$/\1 \2/p')
        [[ $readout == "$final_w $final_h" ]] ||
            fail "size readout ($readout) did not match the exported crop ($final_w $final_h)"
        echo "PASS drew a free crop with the pointer, moved it ten source pixels with Shift+Right and verified exported dimensions and pixels" >> "$W/report"
    elif [[ $mode == image ]]; then
        [[ $(vipsheader -f width "$target" 2>/dev/null) == 2048 ]] || fail "not resized to 2048 pixels"
        for name in b c d; do [[ -s "$HOME/media/converted/$name.webp" ]] || {
            for _ in {1..40}; do [[ -s "$HOME/media/converted/$name.webp" ]] && break; sleep .15; done
        }; [[ -s "$HOME/media/converted/$name.webp" ]] || fail "$name not converted"; done
        if [[ $request == image ]]; then
            for path in "$HOME/media/converted/"{a,b,c,d}.webp; do
                [[ $(stat -c %Y "$path") == "$(cat "$W/image-mtime")" ]] || fail "image date changed on ${path##*/}"
                [[ $(vipsheader -f width "$path" 2>/dev/null) == 2048 ]] || fail "image width changed on ${path##*/}"
            done
        else
            [[ $(stat -c %Y "$target") == "$(stat -c %Y "$HOME/media/a.png")" ]] || fail "image date changed"
        fi
        echo "PASS four mixed images converted to WebP, resized, mtime kept" >> "$W/report"
        if [[ $request == image ]]; then
            vipsheader -a "$HOME/media/converted/b.webp" > "$W/batch-header" 2>/dev/null
            rg -q 'DateTimeOriginal.*2020:08:03 01:02:03' "$W/batch-header" || fail "capture date not kept"
            ! rg -q 'GPSLatitude' "$W/batch-header" || fail "default Web preset retained GPS"
            echo "PASS default Web preset preserved capture date and stripped GPS" >> "$W/report"
            for _ in {1..60}; do
                [[ ! -e "$HOME/media/a.png" && ! -e "$HOME/media/b.jpg" &&
                   ! -e "$HOME/media/c.webp" && ! -e "$HOME/media/d.tiff" ]] && break
                sleep .15
            done
            [[ ! -e "$HOME/media/a.png" && ! -e "$HOME/media/b.jpg" &&
               ! -e "$HOME/media/c.webp" && ! -e "$HOME/media/d.tiff" ]] || fail "Batch originals were not moved to Trash"
            "$W/keyboard" ctrl-z
            for _ in {1..60}; do sha256sum --status -c "$W/batch-originals.sha256" && break; sleep .15; done
            sha256sum --status -c "$W/batch-originals.sha256" || fail "One Undo did not restore the four source files"
            for name in a b c d; do [[ -s "$HOME/media/converted/$name.webp" ]] || fail "Undo removed an output"; done
            echo "PASS one Undo restored all four originals byte for byte and kept their outputs" >> "$W/report"
        elif [[ $request == overwrite ]]; then
            compgen -G "$XDG_DATA_HOME/Trash/info/*.trashinfo" >/dev/null || fail "Previous output not in Trash"
            "$W/keyboard" ctrl-z
            for _ in {1..50}; do cmp -s "$W/previous.webp" "$target" && break; sleep .15; done
            cmp -s "$W/previous.webp" "$target" || fail "Undo did not restore original output bytes"
            [[ -s "$HOME/media/converted/b.webp" ]] || fail "Undo removed a non-overwritten output"
            echo "PASS Overwrite moved the previous output to Trash; Undo restored its bytes" >> "$W/report"
        fi
    else
        expected_codec=h264
        [[ $request != extra ]] || expected_codec=hevc
        [[ $request != presets ]] || expected_codec=av1
        [[ $(ffprobe -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$target") == "$expected_codec" ]] ||
            fail "video does not use $expected_codec"
        original="$HOME/media/clip.mp4"
        [[ $request != video-drop ]] || original="$HOME/incoming/alternate.mkv"
        [[ $(stat -c %Y "$target") == "$(stat -c %Y "$original")" ]] || fail "video date changed"
        if [[ $request == video-drop ]]; then
            [[ ! -e "$HOME/media/clip converted.mp4" ]] || fail "The old clip was converted after a replacement"
            dimensions=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$target")
            [[ $dimensions == '320,240' ]] || fail "The old video was encoded instead of the replacement"
            duration=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$target")
            awk -v t="$duration" 'BEGIN { exit !(t >= 1.21 && t <= 1.30) }' || fail "The old trim affected the replacement: $duration"
            frames=$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$target")
            [[ $frames -ge 14 && $frames -le 16 ]] || fail "The existing 12 fps setting was lost on replacement: $frames frames"
            tracks=$(ffprobe -v error -select_streams a -show_entries stream=channels -of csv=p=0 "$target")
            [[ $tracks == 1 ]] || fail "The new clip did not get its own audio track selection"
            [[ $(ffprobe -v error -select_streams s -show_entries stream=codec_name -of csv=p=0 "$target") == mov_text ]] || fail "The dropped sidecar was not paired with the replacement"
            echo "PASS a video drop asked before replacement, kept the old trim on decline, and encoded only the new clip with its own audio and dropped subtitle" >> "$W/report"
        elif [[ $request == presets ]]; then
            audio_codecs=$(ffprobe -v error -select_streams a -show_entries stream=codec_name -of csv=p=0 "$target")
            [[ $audio_codecs == $'opus\nopus' ]] || fail "expected both tracks in libopus, got: $audio_codecs"
            for _ in {1..12}; do
                rg -q 'builtin:3' "$XDG_CONFIG_HOME/xxplorer/convert-presets.toml" 2>/dev/null && break
                sleep .1
            done
            rg -q 'builtin:3' "$XDG_CONFIG_HOME/xxplorer/convert-presets.toml" || fail "chosen preset was not remembered"
            echo "PASS General, Web and Matroska preset groups, keyboard selection and AV1 MKV with two Opus tracks" >> "$W/report"
            if [[ ${XX_E2E_EXPECT_VAAPI:-0} == 1 ]]; then
                echo "PASS Hardware group was labelled with the detected VAAPI adapter" >> "$W/report"
            fi
            kill "$app"
            wait "$app" || :
            "$cargo_target/debug/xxplorer" --select "$HOME/media/clip.mp4" > "$out/convert-video-restart.log" 2>&1 &
            app=$!
            for _ in {1..80}; do
                [[ $(locations) == *"$HOME/media/clip.mp4"* ]] && break
                sleep .1
            done
            [[ $(locations) == *"$HOME/media/clip.mp4"* ]] || fail "the restarted app did not select the original"
            "$W/keyboard" ctrl-shift-e
            recent=$(wait_ocr "$out/convert-presets-restarted.png" MKV 650 970 100 184)
            [[ -n $recent ]] || fail "the last preset was not selected after restart"
            echo "PASS the last video preset was restored after restart" >> "$W/report"
        elif [[ $request == metadata ]]; then
            metadata=$(ffprobe -v error -show_entries 'format_tags:chapter_tags=title' -of json "$target")
            [[ "$metadata" == *'"title": "new title"'* ]] || fail "Title tag was not written"
            [[ "$metadata" == *'"title": "Opening"'* && "$metadata" == *'"title": "Closing"'* ]] || fail "Source chapter names not kept"
            [[ "$metadata" == *'+49.1500-125.9000'* ]] || fail "Opted-in location not kept"
            [[ "$metadata" == *'"com.apple.quicktime.model": "iPhone"'* ]] || fail "Camera tag not kept"
            [[ "$metadata" == *'2025-01-02T09:00:00'* ]] || fail "Capture date not kept"
            echo "PASS Metadata tab kept selected QuickTime tags and named chapter markers, set title and preserved mtime" >> "$W/report"
        elif [[ $request == extra ]]; then
            keys=$(ffprobe -v error -select_streams v:0 -show_entries packet=flags -of csv=p=0 "$target" |
                awk '/^K/{n++} END {print n+0}')
            [[ $keys -ge 10 ]] || fail "the validated keyint option did not reach the encoder"
            echo "PASS one-frame encoder rejection blocked Convert, and the corrected GOP option changed the final HEVC stream" >> "$W/report"
        elif [[ $request == encoder ]]; then
            info=$(ffprobe -v error -select_streams v:0 -show_entries stream=profile,level -of compact=p=0 "$target")
            [[ $info == 'profile=Constrained Baseline|level=41' ]] || fail "expected Baseline level 4.1, got $info"
            echo "PASS Video tab selected Animation and Baseline, skipped incompatible decoder levels and encoded level 4.1" >> "$W/report"
        elif [[ $request == estimate ]]; then
            duration=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$target")
            awk -v d="$duration" 'BEGIN {exit !(d >= 1.95 && d <= 2.05)}' || fail "expected the two-second estimated cut, got $duration"
            echo "PASS sampled output and source size cards refreshed after trimming, then converted the cut" >> "$W/report"
        elif [[ $request == bitrate ]]; then
            duration=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$target")
            awk -v d="$duration" 'BEGIN {exit !(d >= 1.95 && d <= 2.05)}' || fail "expected full two-second two-pass output, got $duration"
            size=$(ffprobe -v error -select_streams v:0 -show_entries stream=bit_rate -of csv=p=0 "$target")
            [[ $size =~ ^[0-9]+$ && $size -gt 250000 && $size -lt 950000 ]] || fail "video did not encode near the selected bitrate: $size"
            echo "PASS Video tab enabled two-pass average bitrate and Turbo, encoded the clip and kept mtime" >> "$W/report"
        elif [[ $request == chapter-range ]]; then
            count=$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$target")
            [[ $count == 24 ]] || fail "wanted the second chapter's 24 frames, got $count"
            echo "PASS chapter selection converted the second scene's 24 frames" >> "$W/report"
        elif [[ $request == range ]]; then
            count=$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$target")
            [[ $count == 12 ]] || fail "wanted twelve frames after the keyboard trim, got $count"
            duration=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$target")
            awk -v d="$duration" 'BEGIN {exit !(d >= 0.458 && d <= 0.542)}' || fail "wanted a half-second clip, got $duration"
            echo "PASS chapter and frame controls, drag preview, I/O and Shift+arrow editing, and a twelve-frame H.264 clip" >> "$W/report"
        elif [[ $request == subtitles ]]; then
            tracks=$(ffprobe -v error -select_streams s -show_entries stream=codec_name:stream_disposition=default -of csv=p=0 "$target")
            [[ $tracks == $'mov_text,1\nmov_text,0' ]] || fail "expected kept embedded/default and imported subtitle tracks, got $tracks"
            text=$(ffmpeg -v error -i "$target" -map 0:s:1 -c:s srt -f srt -)
            [[ $text == *'Imported subtitle cue'* ]] || fail "Dropped subtitle text was not muxed"
            ffmpeg -v error -ss 0.9 -i "$target" -frames:v 1 -pix_fmt gray -f rawvideo "$W/sub-frame.gray"
            python3 - "$W/sub-frame.gray" <<'PYBURN' || fail "Embedded subtitle was not burned into the black video"
from pathlib import Path
from sys import argv
assert sum(v > 150 for v in Path(argv[1]).read_bytes()) > 30
PYBURN
            echo "PASS dropped external subtitle text, kept two MP4 tracks and burned the embedded track into the picture" >> "$W/report"
        elif [[ $request == filters ]]; then
            color=$(ffprobe -v error -select_streams v:0 -show_entries stream=pix_fmt,color_space,color_transfer,color_primaries -of csv=p=0 "$target")
            [[ $color == yuv420p,bt709,bt709,bt709 ]] || fail "expected 8-bit BT.709 SDR, got $color"
            ffmpeg -hide_banner -v error -i "$target" -frames:v 1 -pix_fmt yuv420p -f rawvideo "$W/frame.yuv"
            python3 - "$W/frame.yuv" <<'PYGRAY' || fail "Grayscale left non-neutral chroma"
from pathlib import Path
from sys import argv
data = Path(argv[1]).read_bytes()
assert len(data) == 160 * 96 * 3 // 2
assert all(abs(value - 128) <= 1 for value in data[160 * 96:])
PYGRAY
            echo "PASS H.264 defaulted to HDR tone mapping, and the Filters tab produced neutral chroma" >> "$W/report"
        elif [[ $request == crop || $request == crop-custom ]]; then
            dimensions=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$target")
            expected='320,180'
            if [[ $request == crop-custom ]]; then expected='320,200'; fi
            [[ $dimensions == "$expected" ]] || fail "expected crop $expected, got $dimensions"
            echo "PASS $request mode produced $expected from the letterboxed 320,240 input" >> "$W/report"
        elif [[ $request == dimensions ]]; then
            dimensions=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height,sample_aspect_ratio -of csv=p=0 "$target")
            [[ $dimensions == '302,498,1:1' ]] || fail "expected even custom dimensions and square pixels, got: $dimensions"
            ffmpeg -hide_banner -loglevel info -i "$HOME/media/clip.mp4" -i "$target" \
                -filter_complex '[0:v]transpose=clock,scale=302:498,setsar=1[expected];[expected][1:v]ssim' \
                -an -f null - > "$W/ssim" 2>&1 || fail "could not compare the rotated pixels"
            awk -F 'All:' '/SSIM.*All:/ { if ($2 + 0 > 0.93) good=1 } END { exit !good }' "$W/ssim" || fail "output pixels do not match a clockwise rotation"
            echo "PASS Dimensions tab rotated the pixels and rounded the custom portrait size to 302 × 498, with square pixels" >> "$W/report"
        else
            audio_codecs=$(ffprobe -v error -select_streams a -show_entries stream=codec_name -of csv=p=0 "$target")
            [[ $audio_codecs == $'opus\naac' ]] || fail "expected separate Opus and AAC tracks, got: $audio_codecs"
            echo "PASS video dialog converted to H.264, with separate Opus and AAC tracks, mtime kept" >> "$W/report"
        fi
    fi
    ! find "$HOME/media" -name '.xxpart-*' -print -quit | rg -q . || fail "staged output left behind"
    ! rg -q 'panicked at' "$out/convert-$mode-app.log" || fail "the app panicked"
    grim "$out/convert-$mode-finished.png"
    if [[ -f "$W/report" ]]; then cp -- "$W/report" "$out/convert-$mode-report.txt"; fi
    touch "$W/passed"
    exit 0
fi
out=$(mkdir -p "$2" && cd "$2" && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
h="$W/home"
mkdir -p "$h/media" "$W/config" "$W/runtime" "$W/tmp" "$W/xdg/"{cache,state,data,config}
chmod 700 "$W/runtime"
if [[ $request == notice ]]; then
    mkdir -p "$W/notice-tools" "$h/media/converted"
    command -v vips > "$W/real-vips"
    cat > "$W/notice-tools/vips" <<'NOTICEENCODER'
#!/usr/bin/env bash
set -euo pipefail
if [[ -e "$W/fail-notice" ]]; then
    for arg in "$@"; do
        if [[ $arg == ./encoded.webp* ]]; then
            printf partial > encoded.webp
            touch "$W/encoder-waiting"
            for _ in {1..100}; do [[ -e "$W/release-failed" ]] && break; sleep .1; done
            printf '%s\n' 'fixture log begins' 'reading input' 'writing container' 'warning 1' 'warning 2' 'cannot encode <private> & photos' >&2
            exit 1
        fi
    done
fi
exec "$(cat "$W/real-vips")" "$@"
NOTICEENCODER
    chmod +x "$W/notice-tools/vips"
    vips black "$h/media/source.png" 180 100 --bands 3 2>"$W/vips.log"
    vips black "$h/media/broken.png" 120 80 --bands 3 2>>"$W/vips.log"
    vips black "$h/media/converted/source.webp" 32 32 --bands 3 2>>"$W/vips.log"
elif [[ $request == queue || $request == inhibit ]]; then
    mkdir -p "$W/queue-tools"
    if [[ $request == inhibit ]]; then touch "$W/inhibit-fixture"; fi
    command -v ffmpeg > "$W/real-ffmpeg"
    cat > "$W/queue-tools/ffmpeg" <<'QUEUEENCODER'
#!/usr/bin/env bash
set -euo pipefail
if [[ ${!#} == encoded.mp4 && ! -e "$W/release-encoder" ]]; then
    if [[ -e "$W/inhibit-fixture" ]]; then printf partial > encoded.mp4; fi
    printf '%s\n' "$$" > "$W/active-encoder"
    while [[ ! -e "$W/release-encoder" ]]; do sleep .1; done
fi
exec "$(cat "$W/real-ffmpeg")" "$@"
QUEUEENCODER
    chmod +x "$W/queue-tools/ffmpeg"
    ffmpeg -hide_banner -v error -f lavfi -i testsrc2=s=320x180:r=24:d=1 \
        -c:v libx264 -preset ultrafast "$h/media/active.mp4"
    if [[ $request == queue ]]; then
        for name in second third cancelled; do cp "$h/media/active.mp4" "$h/media/$name.mp4"; done
    fi
elif [[ $request == image-drop ]]; then
    mkdir -p "$h/incoming"
    vips black "$h/media/first.png" 180 100 --bands 3 2>"$W/vips.log"
    vips black "$h/incoming/second.png" 290 175 --bands 3 2>>"$W/vips.log"
elif [[ $request == image-naming ]]; then
    vips black "$h/media/first.png" 2400 1300 --bands 3 2>"$W/vips.log"
    cp "$h/media/first.png" "$h/media/second.png"
    touch -m -d '2000-01-01 UTC' "$h/media/"{first,second}.png
elif [[ $request == image-format ]]; then
    python3 - "$h/media/pixels.png" <<'PYFORMATFIXTURE'
from PIL import Image, ImageDraw
from sys import argv
im = Image.new("RGBA", (128, 96), (0, 0, 0, 0))
ImageDraw.Draw(im).rectangle((20, 16, 100, 70), fill=(81, 172, 213, 255))
im.save(argv[1])
PYFORMATFIXTURE
elif [[ $request == image-gain ]]; then
    python3 - "$W" <<'PYGAINFIXTURE'
from pathlib import Path
from PIL import Image
from sys import argv
for name, base in [('sdr', 35), ('hdr', 125)]:
    im = Image.new('RGB', (128, 96))
    im.putdata([(base + x // 2, base + 13 + x // 3, base + 15 + y // 2)
                for y in range(im.height) for x in range(im.width)])
    im.save(Path(argv[1]) / (name + '.png'))
PYGAINFIXTURE
    avifgainmaputil combine "$W/sdr.png" "$W/hdr.png" "$h/media/gain.avif" \
        --cicp-base 1/13/6 --cicp-alternate 9/16/9 -q 100 -j 1 -s 9 > "$W/gain.log" 2>&1
elif [[ $request == image-colour ]]; then
    python3 - "$h/media/colours.png" <<'PYCOLOURFIXTURE'
from PIL import Image, ImageDraw
from sys import argv
im = Image.new("RGBA", (320, 240), (0, 0, 0, 0))
ImageDraw.Draw(im).rectangle((100, 50, 280, 210), fill=(210, 70, 42, 255))
im.save(argv[1])
PYCOLOURFIXTURE
elif [[ $request == image-metadata ]]; then
    vips black "$h/media/source.jpg" 320 240 --bands=3 2>"$W/vips.log"
    vips black "$h/media/source-thumb.jpg" 40 30 --bands=3 2>>"$W/vips.log"
    exiv2 -M'set Exif.Image.Make Ascii XXCam' -M'set Exif.Photo.LensModel Ascii TestLens' \
        -M'set Exif.Photo.DateTimeOriginal Ascii 2020:08:03 01:02:03' \
        -M'set Exif.GPSInfo.GPSLatitudeRef Ascii N' -M'set Exif.GPSInfo.GPSLatitude Rational 12/1 13/1 14/1' \
        -M'set Xmp.dc.description LangAlt Test caption' mo "$h/media/source.jpg"
    exiv2 -it in "$h/media/source.jpg"
    rm -- "$h/media/source-thumb.jpg"
    touch -m -d '2000-01-01 UTC' "$h/media/source.jpg"
    python3 -c 'import os, sys; os.setxattr(sys.argv[1], "user.xdg.tags", b"fixture")' "$h/media/source.jpg"
    sha256sum "$h/media/source.jpg" > "$W/metadata-source.sha256"
elif [[ $request == image-preview ]]; then
    python3 - "$h/media" <<'PYPREVIEWFIXTURE'
from pathlib import Path
from PIL import Image
from sys import argv
for name, w, h in [('first', 1200, 800), ('second', 1100, 700)]:
    im = Image.new('RGB', (w, h))
    im.putdata([(37 + 163 * x // w, 36 + 69 * y // h, 223) for y in range(h) for x in range(w)])
    im.save(Path(argv[1]) / (name + '.png'))
PYPREVIEWFIXTURE
elif [[ $request == image-geometry ]]; then
    python3 - "$h/media/frame.png" <<'PYFIXTURECROP'
from PIL import Image
from sys import argv
im = Image.new("RGB", (400, 240))
im.putdata([(40 + x // 3, 40 + y // 4, 225) for y in range(240) for x in range(400)])
im.save(argv[1])
PYFIXTURECROP
elif [[ $mode == image ]]; then
    for f in a.png b.jpg c.webp d.tiff; do
        vips black "$h/media/$f" 2400 1300 --bands 3 2> "$W/vips.log"
    done
    if [[ $request == image ]]; then
        exiv2 -M'set Exif.Photo.DateTimeOriginal Ascii 2020:08:03 01:02:03' \
            -M'set Exif.GPSInfo.GPSLatitudeRef Ascii N' -M'set Exif.GPSInfo.GPSLatitude Rational 12/1 13/1 14/1' \
            mo "$h/media/b.jpg"
        touch -m -d '2000-01-01 UTC' "$h/media/"{a.png,b.jpg,c.webp,d.tiff}
        stat -c %Y "$h/media/a.png" > "$W/image-mtime"
        sha256sum "$h/media/"{a.png,b.jpg,c.webp,d.tiff} > "$W/batch-originals.sha256"
    elif [[ $request == overwrite ]]; then
        mkdir -p "$h/media/converted"
        vips black "$W/previous.webp" 32 32 2> "$W/vips.log"
        cp "$W/previous.webp" "$h/media/converted/a.webp"
    fi
elif [[ $request == extra ]]; then
    ffmpeg -v error -f lavfi -i 'testsrc2=s=320x180:r=24:d=2,format=yuv420p10le' \
        -c:v libx265 -pix_fmt yuv420p10le -tag:v hvc1 \
        -x265-params 'pools=none:frame-threads=1:log-level=error' "$h/media/clip.mp4"
elif [[ $request == encoder ]]; then
    ffmpeg -v error -f lavfi -i 'testsrc2=s=1920x1080:r=30:d=2' \
        -c:v libx264 -preset ultrafast "$h/media/clip.mp4"
elif [[ $request == estimate ]]; then
    ffmpeg -v error -f lavfi -i 'testsrc2=s=320x180:r=24:d=9' \
        -c:v libx264 "$h/media/clip.mp4"
elif [[ $request == metadata ]]; then
    cat > "$W/source.ffmeta" <<'FFMETA'
;FFMETADATA1
[CHAPTER]
TIMEBASE=1/1000
START=0
END=1000
title=Opening
[CHAPTER]
TIMEBASE=1/1000
START=1000
END=2000
title=Closing
FFMETA
    ffmpeg -hide_banner -v error -f lavfi -i testsrc2=s=640x360:r=24 -f ffmetadata -i "$W/source.ffmeta" \
        -map 0:v -map_chapters 1 -t 2 -c:v libx264 -movflags use_metadata_tags \
        -metadata creation_time=2025-01-02T09:00:00Z -metadata com.apple.quicktime.model=iPhone \
        -metadata com.apple.quicktime.location.ISO6709=+49.1500-125.9000/ "$h/media/clip.mp4"
elif [[ $request == range || $request == chapter-range ]]; then
    cat > "$W/range.ffmeta" <<'FFMETA'
;FFMETADATA1
[CHAPTER]
TIMEBASE=1/1000
START=0
END=1000
title=First scene
[CHAPTER]
TIMEBASE=1/1000
START=1000
END=2000
title=Second scene
FFMETA
    ffmpeg -v error -f lavfi -i 'testsrc2=s=320x180:r=24:d=2' -f ffmetadata -i "$W/range.ffmeta" \
        -map 0:v -map_chapters 1 -c:v libx264 "$h/media/clip.mp4"
elif [[ $request == video-drop ]]; then
    mkdir -p "$h/incoming"
    ffmpeg -hide_banner -v error -f lavfi -i testsrc2=s=640x360:r=24:d=2 \
        -c:v libx264 -preset ultrafast "$h/media/clip.mp4"
    ffmpeg -hide_banner -v error -f lavfi -i testsrc2=s=320x240:r=24:d=1.25 \
        -f lavfi -i sine=f=330:r=48000:d=1.25 -c:v libx264 -preset ultrafast -c:a aac "$h/incoming/alternate.mkv"
    printf '1\n00:00:00,100 --> 00:00:01,000\nPaired subtitle\n' > "$h/incoming/caption.srt"
    touch -m -d '2001-01-01 UTC' "$h/incoming/alternate.mkv"
    cc "$root/spikes/dnd/subtitle-drag.c" -o "$W/subtitle-drag" $(pkg-config --cflags --libs gtk+-3.0)
elif [[ $request == subtitles ]]; then
    printf '1\n00:00:00,500 --> 00:00:01,500\nEmbedded subtitle cue\n' > "$W/embedded.srt"
    printf '1\n00:00:00,800 --> 00:00:01,800\nImported subtitle cue\n' > "$h/sidecar:'beach,day.srt"
    ffmpeg -v error -f lavfi -i 'color=c=black:s=320x240:r=20:d=2' -i "$W/embedded.srt" \
        -map 0:v -map 1:s -c:v libx264 -c:s mov_text -disposition:s:0 default -metadata:s:s:0 language=eng "$h/media/clip.mp4"
    cc "$root/spikes/dnd/subtitle-drag.c" -o "$W/subtitle-drag" $(pkg-config --cflags --libs gtk+-3.0)
elif [[ $request == filters ]]; then
    ffmpeg -hide_banner -v error -f lavfi -i 'testsrc2=s=160x96:r=12:d=2,format=yuv420p10le' \
        -c:v libx265 -pix_fmt yuv420p10le -tag:v hvc1 \
        -x265-params 'pools=none:frame-threads=1:log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc' \
        -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc -movflags +write_colr "$h/media/clip.mp4"
elif [[ $request == crop || $request == crop-custom ]]; then
    ffmpeg -hide_banner -v error -f lavfi -i 'testsrc2=s=320x180:r=12:d=2,pad=320:240:0:30:black' \
        -c:v libx264 "$h/media/clip.mp4"
else
    ffmpeg -hide_banner -v error -f lavfi -i testsrc2=s=640x360:r=24 \
        -f lavfi -i sine=f=660 -f lavfi -i sine=f=880 -map 0:v -map 1:a -map 2:a \
        -t 2 -c:v libx264 -c:a aac "$h/media/clip.mp4"
fi
reg="${CARGO_HOME:-$HOME/.cargo}/registry/src"
build() {
    local name=$1 source=$2 xml
    xml=$(find "$reg" -name "$3" -print -quit)
    wayland-scanner client-header "$xml" "$W/$name.h"
    wayland-scanner private-code "$xml" "$W/$name.c"
    cc -I "$W" "$root/spikes/dnd/$source" "$W/$name.c" "${@:4}" -o "$W/$name"
}
build keyboard virtual-keyboard.c virtual-keyboard-unstable-v1.xml -lwayland-client -lxkbcommon
build pointer virtual-pointer.c wlr-virtual-pointer-unstable-v1.xml -lwayland-client
if [[ $request == notice ]]; then
    build toplevel toplevel-titles.c wlr-foreign-toplevel-management-unstable-v1.xml -lwayland-client
fi
cat > "$W/config/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
    <windowRules>
        <windowRule identifier="dev.xxplorer.Xxplorer" title="media — xxplorer"><action name="Maximize"/></windowRule>
        <windowRule identifier="dev.xxplorer.Xxplorer" title="incoming — xxplorer">
            <action name="ResizeTo" width="520" height="290"/><action name="MoveTo" x="0" y="0"/>
        </windowRule>
        <windowRule title="Subtitle fixture drop">
            <action name="ResizeTo" width="112" height="72"/><action name="MoveTo" x="2" y="330"/>
        </windowRule>
    </windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$W/runtime" XDG_CACHE_HOME="$W/xdg/cache" XDG_STATE_HOME="$W/xdg/state" \
    XDG_DATA_HOME="$W/xdg/data" XDG_CONFIG_HOME="$W/xdg/config" HOME="$h" W \
    WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman XDG_CURRENT_DESKTOP=labwc \
    XXPLORER_THEME=high-contrast XXPLORER_SCALE=100
unset WAYLAND_DISPLAY DISPLAY XXPLORER_FILEMANAGER1 XXPLORER_MULTI_INSTANCE
printf -v startup '%q %q --nested %q' "$0" "$request" "$out"
limit=65s
if [[ $request == inhibit ]]; then limit=105s; fi
timeout "$limit" dbus-run-session --config-file="$root/scripts/e2e/session.conf" -- \
    labwc -C "$W/config" -S "$startup" > "$out/convert-$mode-labwc.log" 2>&1 || :
cat "$W/report" 2>/dev/null || :
test -f "$W/passed"
