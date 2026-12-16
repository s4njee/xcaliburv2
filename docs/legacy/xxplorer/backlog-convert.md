# xxplorer Convert backlog: video and images

*Scope:* everything needed to ship the two Convert dialogs drawn on the "xxplorer in Blackbird"
design canvas (`ConvertVideo.dc.html`, "Convert ▸ video · HandBrake-style", and
`ConvertImage.dc.html`, "Convert ▸ images"). Both boards are under [design/xxplorer in Blackbird-project](../../../xxplorer/design/xxplorer%20in%20Blackbird-project/) and registered in the canvas.

The pre-Convert baseline was commit `c53afb2` plus the working tree on 2026-12-06.
Tool versions and the GPU were checked on the owner's machine. Effort figures are proposals.

## Implementation status

The first working cut is in `xx-convert` and `xx-ui/src/convert`. It opens the two dialogs
from the file context menu or Ctrl+Shift+E and submits conversions to Operations and Plasma.
Images support seven output formats, batch resize, collision checks, Number/Overwrite/Skip,
independent metadata/date options, and moving the captured originals to Trash as one undoable group. A
debounced split preview measures the whole encode at Fit and encodes only visible pixels at
100% and 200%. The size cards retain the whole-file measurement when you zoom and estimate the
other images in the batch by their planned output area.
Video supports ranges by time, frame or chapter, with a scrubbable filmstrip, software and
probed hardware encoders, rate and size limits, and MP4, MKV and WebM. The software picker
includes x264, x265 (8/10-bit), and SVT-AV1 (8/10-bit) when FFmpeg exposes them. The Video
tab has constant quality and average bitrate, with two-pass support for x264, x265, SVT-AV1
and VP9 and a faster analysis pass for x264, x265 and VP9. The Audio table maps each output row independently, including the
source track, codec, bitrate, mixdown, sample rate, gain and dynamics. Passthru copies a supported
source codec. Auto passthru uses a per-codec allowlist and falls back to the chosen encoder if
copying is unavailable or the row requests processing. Video filters include HDR-to-SDR
tone mapping, and text subtitles can be imported, muxed or burned in. Named presets and the last three presets
per kind are stored separately under the XDG configuration directory. For Overwrite, Convert records
the existing file's identity and its Trash path before the move, then publishes into the
vacant name using strict no-replace rename. A new arrival wins the name. Undo restores
previous files and retains converted versions in Trash. It groups overwritten destinations
and optionally trashed originals from the same conversion. Saved presets do not inherit
Overwrite or Move originals to Trash.

The video preset picker includes the General, Web and Matroska software presets, plus the
profiles each detected hardware device actually encoded. Recent presets retain their IDs, and
a hardware preset is never picked as a fresh default. Both dialogs show the planned name before
conflict suffixes. They validate `{name}`, `{n}`, `{date}`, `{w}` and `{h}` across the selection
before queueing and recheck the batch before writing. Dropped images extend the open batch, and
a dropped video replaces the source only after confirmation. Waiting conversions are saved in the
session and offered back after restart. Running and cancelled conversions are not replayed. The
main open items include mixed-batch estimate accuracy, HandBrake preset import, parallel image workers, and
physical KWin validation. The video tab shows a measured same-range source size and an
output estimate based on the selected rate mode. The per-story tables still describe the target.
See [the spike](../../../xxplorer/spikes/convert/RESULTS.md) for measured capabilities and gaps.

---

## 1. Summary

### 1.1 What existed at the baseline

- **Media probing.**
  - [crates/xx-meta/src/video.rs](../../../xxplorer/crates/xx-meta/src/video.rs) runs `ffprobe` through
    [crates/xx-meta/src/tool.rs](../../../xxplorer/crates/xx-meta/src/tool.rs), with a deadline and a PATH
    lookup. It reads dimensions, length, bit rate and creation time.
  - The preview pane shows streams (`shell/preview.rs`).
  - The Gallery reads HEIC EXIF dates.
- **Jobs.**
  - `xx-ui/src/operations.rs` shows job cards, which mirror into Plasma's job view (B5).
  - `xx-ops` has the no-replace publish, `Trash` and undo.
  - `xx_core::shares::refuse_writes` guards read-only shares.
- **Helper processes.**
  - Thumbnails run in `xxplorer-thumbnailer` under rlimits (plan §11, 2026-11-22).
  - Extract runs libarchive with a console (plan-extract.md).
  - The Disk Imager is the model for a long job with honest progress (plan-imager.md §5.2).
- **Nothing converts.**
  - research.md idea 20 (Quick actions) lists "resize, convert" and "convert with presets via
    `ffmpeg`" as an idea only.
  - backlogv2.md V6 leaves crop and trim to idea 20.
  - This backlog supersedes idea 20's convert lines. Idea 20 keeps contact sheets and
    one-click actions; those can later call this engine.

### 1.2 Tools on the owner's machine

| Tool | State | Use |
|---|---|---|
| `ffmpeg` / `ffprobe` n9.1 | Installed | Every video encode, decode and filter. |
| ffmpeg encoders | libx264, libx265, libsvtav1, libaom-av1, libvpx-vp9, prores_ks, libopus, h264/hevc/av1 `_vaapi`, h264/hevc/av1 `_nvenc` | `_nvenc` encoders are compiled in, but there is no NVIDIA GPU. A listed encoder is not a usable one. |
| GPU | AMD Radeon RX 9070 (Navi 48, RDNA4) plus the Raphael iGPU; `/dev/dri/renderD128`, `renderD129` | Hardware encoding is **VAAPI**, not NVENC. |
| `vips` 8.19 | Installed (it warns about the missing openslide module on every run) | Image decode, resize, ICC and most savers. |
| `heif-enc`, `avifenc`, `cjxl`, `magick` | Installed | HEIC, AVIF and JPEG XL encoders. `cjxl` does lossless JPEG recompression. |
| `HandBrakeCLI`, `cwebp`, `exiftool` | Not installed | — |

### 1.3 Corrections to the boards

1. **The hardware group is hard-coded to "RTX 3090 · NVENC".** Its encoder notes say "Your
   RTX 3090 can decode AV1 but not encode it". The owner's GPU is AMD. The group must be built
   from a probe (CV-103): here it should read "Radeon RX 9070 · VAAPI" and offer H.264, H.265
   and **AV1** in hardware.
2. **The video board says "HandBrake-style" and uses HandBrake's preset names and filters.**
   - Some of its items have no ffmpeg equivalent: Lapsharp, Chroma smooth as HandBrake does it,
     Foreign audio scan, and HandBrake's Decomb.
   - D2 decides whether to drive ffmpeg or HandBrakeCLI. Under the proposal (ffmpeg), those
     items are relabelled or dropped. Each is marked in the stories.
3. **The image board offers "JPEG (mozjpeg)".** Trellis quantisation and progressive scans with
   mozjpeg's tables are there only if libvips is linked to mozjpeg. The spike (CV-002) checks
   this. Otherwise the label is plain "JPEG".
4. **The estimate cards are placeholder maths in the boards' scripts.** Real estimates come from
   CV-108 (video) and from encoding the preview (image).

---

## 2. Architecture

- **`xx-convert`**: a new headless crate with no GPUI.
  - Settings model: `VideoJob` and `ImageJob`.
  - Presets (CV-1101…).
  - Tool and capability detection.
  - argv builders, progress parsers and the output-name rules.
  - Everything is unit-tested without running a tool. A small integration suite runs the real
    tools on fixtures when they are installed, and otherwise skips with a reason.
- **Execution.**
  - Each conversion is an external process (`ffmpeg`, `vips`, `heif-enc`, `avifenc`, `cjxl`),
    started with `Command::args` and never through a shell.
  - Every filename is passed as `OsStr`. Inputs are prefixed `file:` for ffmpeg and `./`-anchored
    when relative, so a name starting with `-` is never read as an option.
  - The process writes to a `.xxpart-*` file in the destination folder. On success it is
    published with `xx-ops`' no-replace rename, using the dialog's "If a file exists" rule.
- **UI.**
  - `xx-ui/src/convert/` holds `video.rs`, `image.rs`, `preview.rs` and `presets.rs`.
  - Dialogs use mkit components and theme tokens; no hard-coded colours. The boards' Blackbird
    components map to mkit's.
  - Jobs reuse the operations job cards and the Plasma job view.
- **Where it fits in the plan.** These are M8-or-later features: the backlog proposes a §11 row
  (CV-001) and no change to the current milestone.

---

## 3. Epics and stories

Priority: **P0** is the first usable cut (one video and a batch of images convert safely, with
presets). **P1** completes everything the boards draw. **P2** goes past the boards. **P3** is
follow-on.

Effort: S ≤ 3 days, M ≤ 2 weeks, L ≤ 4 weeks.

### E0 Governance, design and spike

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-001 | Add a plan.md §11 row for Convert. Link this backlog from plan §0 and M8. **Done 2026-12-06.** | P0 | S | — | §11 records the scope, the D1–D8 proposals and the link. |
| CV-002 | Spike `spikes/convert/RESULTS.md`. Cover: `ffmpeg -progress pipe:1` parsing; cancel latency; VAAPI encode on the RX 9070 (H.264, HEVC, AV1, 10-bit); which savers vips 8.19 has here (webp, heif/avif, jxl, mozjpeg options, tiff 16-bit); gain-map survival per tool; size-estimate error on 10 sample clips and 20 photos. | P0 | M | — | RESULTS gives a verdict per item and the measured estimate error. D1–D4 can be closed from it. |
| CV-003 | Copy both boards into [design/](../../../xxplorer/design/). Fix the hardware group's wording to "detected GPU · API". List both in `design/canvas.json`. | P0 | S | — | The boards open from `design/`. Nothing names a GPU the machine doesn't have. |
| CV-004 | Decide D1–D8 (§4) and record each in §11. | P0 | S | 002 | Each decision has a §11 row. |

### E1 Engine core (`xx-convert`)

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-101 | Create the crate, with the job model (`VideoJob`, `ImageJob`, `Output`) serialisable to TOML. No GPUI. | P0 | S | 004 | `cargo tree -i gpui-pre` is unchanged. The model round-trips in tests. |
| CV-102 | Tool detection: PATH lookup, version and build flags (`ffmpeg -encoders`, `-filters`, `vips --vips-config`), cached per run. | P0 | S | 101 | A missing tool names its package (`ffmpeg`, `libvips-tools`, `libheif`, `libjxl`) in the dialog. Tests use fake PATH dirs. |
| CV-103 | Hardware probe: list render nodes, then run a 1-frame test encode per hardware encoder (`-f lavfi -i testsrc … -frames:v 1 -f null -`), with a 5 s deadline, cached per boot. Name the GPU from `/sys/class/drm/*/device`. | P0 | M | 102 | On the owner's machine the group reads "Radeon RX 9070 · VAAPI" with H.264, H.265 and AV1. `_nvenc` never appears without a working NVIDIA device. |
| CV-104 | argv builders for ffmpeg, vips, heif-enc, avifenc and cjxl. Inputs are `file:` or `./`-anchored. Add `-nostdin` and `-protocol_whitelist file,pipe` (no network fetches from playlists). Set `VIPS_BLOCK_UNTRUSTED=1`. | P0 | M | 101 | Golden argv tests cover names with a leading `-`, newlines, `:` and non-UTF-8 bytes. Nothing is built with `to_str().unwrap()`. |
| CV-105 | Runner: spawn, parse progress (ffmpeg `out_time_us`, `progress=end`; vips by file count), lower priority (`nice` 10, `ioprio` idle class for batch), pause (SIGSTOP/SIGCONT), cancel (SIGTERM, then SIGKILL after 3 s). | P0 | M | 104 | Cancel removes the `.xxpart` file within 4 s. Progress is monotonic. A killed tool's stderr tail goes into the job's error text. |
| CV-106 | Output publishing: write to `.xxpart-*` next to the target, fsync, then no-replace publish using "If a file exists" (Add a number, Overwrite, Skip). Overwrite moves the old file to Trash first. Never write over a source. | P0 | M | 105 | Fault-injection tests (disk full, kill mid-encode, kill mid-publish) leave no partial file under a final name. Output path == input path is refused. |
| CV-107 | Preflight: check the destination is writable (`refuse_writes` on read-only shares, while sources there are fine) and that free space covers 1.2 × the estimate. Check that output names don't collide within a batch. | P0 | S | 106 | A GVfs NFS destination is refused with the share's note. A too-small disk is refused before the first byte. |
| CV-108 | Video size estimate: CRF/CQ from three 2-second samples at the chosen settings, scaled by duration. Short cuts encode once. A startup-heavy clip gets a bounded longer sample to correct the repeated keyframe cost. ABR uses bitrate math. Passthru uses the selected stream payload. **Implemented 2026-12-06.** | P1 | M | 105 | Within ±25 % on the ten generated spike clips. While sampling, the card shows “Estimating…”. |
| CV-109 | Inhibit sleep during encodes longer than 1 minute (logind `Inhibit`, "sleep", reason "Converting video"). Release the inhibitor on finish or cancel. **Implemented 2026-12-06.** | P1 | S | 105 | `systemd-inhibit --list` shows it only while a long job runs. |

### E2 Entry points

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-201 | Context menu "Convert ▸" on video files (Convert video…, plus the three last-used presets) and on images (Convert images…, plus the last-used presets). A mixed selection shows both entries, each counting its own kind. | P0 | S | 101 | The menu matches design/ContextMenu.dc.html style. A preset item queues directly, with a job card and no dialog. |
| CV-202 | The same entries in the Gallery's selection bar and in the preview pane's actions. | P1 | S | 201 | Converting from the Gallery keeps the selection afterwards. |
| CV-203 | Keyboard: Ctrl+Shift+E opens Convert for the selection's kind. Bind it in all keymap presets. Add it to the command palette. | P1 | S | 201 | Bound in the keymap editor. No conflict in the Dolphin, Finder or Windows presets. |
| CV-204 | Drop files onto an open Convert dialog to add sources (images), or to replace the source (video, after a prompt). **Implemented 2026-12-06.** | P2 | S | 801 | Drops from xxplorer and other apps update the current source list. Declining a replacement leaves the clip and its settings unchanged. Confirmation resets the clip's range and track mappings and reruns destination checks. |

### E3 Video dialog: frame, source and range

The range editor uses one source-relative timeline for Time, Frames and Chapters. Frames
uses an inclusive last frame in the UI and the next frame's presentation timestamp as the
exclusive encode boundary, so both fractional CFR and variable-rate clips can be trimmed
without guessing from average FPS. A cancellable frame worker provides the fourteen strip
tiles and an oriented scrub preview. The ranges still use input-side `-ss` and `-t`.

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-301 | Modal dialog frame as drawn: the header has a title, file name, Preset picker (grouped), Save preset… and Close. The footer has a one-line summary, Cancel, Add to queue and Convert. Esc closes, after asking if there are unsaved preset edits. | P0 | M | 101 | Matches the board in light and dark themes. Focus is trapped. The summary updates live. |
| CV-302 | Source strip: a thumbnail with its duration, name and folder; chips for size, fps, codec and profile, HDR kind (warn tone), audio, length, file size and bit rate; and a line for date taken, device and location (from ffprobe tags, including Apple's `com.apple.quicktime.*`). | P0 | S | 301 | Values match `ffprobe` for fixtures (HEVC HLG MOV, H.264 MP4, MKV with 2 audio tracks). A missing tag hides its chip. |
| CV-303 | Range by Time: Start and End fields (hh:mm:ss.mmm), a Duration readout, and Whole video. Bad input is refused inline. | P0 | S | 301 | Range maps to `-ss` before `-i` plus `-t`. Accurate to a frame when re-encoding; Passthru warns that cuts snap to keyframes. |
| CV-304 | Filmstrip: 14 frames sampled through the thumbnailer helper, draggable start and end handles, a playhead (click or drag to scrub, showing a frame preview), and I / O to set start and end at the playhead. | P1 | M | 303 | Handles and playhead are keyboard reachable (arrows step 1 s, Shift+arrows 1 frame). Their aria labels give the time. |
| CV-305 | Range by Frames and by Chapters (chapter list from ffprobe). Chapters is disabled when there are none. | P2 | S | 303 | Frame ranges are exact for CFR sources. VFR sources convert by timestamp. |

### E4 Video tab: encoder and quality

Constant quality shows the selected encoder's RF, CRF or CQ scale and a suggested starting
point. Average bitrate can run two full passes with x264, x265, SVT-AV1 and libvpx VP9.
Turbo is offered for x264, x265 and libvpx, while SVT-AV1 chooses its own analysis speed.
Software and NVENC show the actual selected preset name or speed setting. VAAPI still uses
its driver-selected effort because the tested device does not expose one portable speed
control across H.264, HEVC and AV1.

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-401 | Video codec list, grouped Software / "‹GPU› · ‹API›" / No re-encode. It holds only encoders that CV-102 and CV-103 found working. Each has its one-line note, with no hard-coded hardware. | P0 | S | 103 | No listed encoder fails on start. Notes for hardware encoders name the detected GPU. |
| CV-402 | Framerate (Same as source or a fixed rate) and mode (Variable, Constant, Peak). Constant sets `-fps_mode cfr` and `-r`. Peak caps the rate without duplicating slower frames. | P0 | S | 401 | FFprobe verifies a 36 fps source reaches 30 fps in Peak mode and that slower VFR timestamps survive unchanged. |
| CV-403 | Encoder preset slider (10 stops) mapped per family: x264/x265 names, SVT-AV1 12→2, VAAPI quality levels, libvpx deadline and cpu-used. Labels: Faster, larger ↔ Slower, smaller. | P0 | S | 401 | Each stop maps to a real option value, unit-tested per family. |
| CV-404 | Tune, Profile and Level per encoder. The configured 10-bit HEVC encoders force Main 10. Both 4:2:0 AV1 depths use Main. **Implemented 2026-12-06.** | P1 | S | 401 | Unsupported tune/profile pairs and levels below the selected dimensions, frame rate or target bitrate can't be picked. Native arguments and the resulting profiles were checked on real software and VAAPI encodes. |
| CV-405 | Extra options field (`key=value:key=value`) passed as `-x265-params`, `-x264-params`, `-svtav1-params` or per-video AVOptions. The field lists the supported numeric settings for the active encoder. A private one-frame dry run checks the combination before queuing. **Implemented 2026-12-06.** | P2 | S | 401 | Unknown keys get an inline message. The encoder's diagnostic appears under the field for rejected combinations. Nothing reaches a shell, and paths, pass files and FFmpeg's input/output controls cannot be specified here. |
| CV-406 | Rate control: Constant quality (slider 0–51, labelled RF, CRF or CQ per encoder, with the resolution guidance line and codec default) and Average bitrate (kb/s, Multi-pass, Turbo first pass, which maps to a fast first pass). | P0 | M | 401 | CQ maps to `-crf` or `-qp`/`-global_quality` (VAAPI). Two-pass uses a private passlog in the job's temp dir. |
| CV-407 | Estimated size card plus a "Source, same range" card. The CV-108 estimate replaces the placeholder maths. **Implemented 2026-12-06.** | P1 | S | 108 | The output card shows its basis and marks estimates with ≈. The source card shows the file size for the whole source or measured video and audio packet bytes for a cut. |
| CV-408 | Passthru (copy stream): disables quality, filters and dimensions with an explanation, and shows keyframe snapping on the range. | P0 | S | 401 | A copy of a range plays from its first frame in mpv and Dragon. |

### E5 Audio tab

The engine tests cover independent Opus, AAC passthru and 24-bit FLAC tracks in one real encode,
complete audio removal, and automatic fallback when DTS is not allowed. Disabled codec options
state their reason in their labels. The HE-AAC path is only offered when libfdk_aac is available.

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-501 | Track table: one row per output track, with source track, codec, bitrate, mixdown, sample rate, gain, DRC and Remove. Add track, Add all remaining, and a No audio toggle. | P0 | M | 301 | Maps to `-map` plus per-stream `-c:a:N`, `-b:a:N`, `-ac`/`-af pan`, `-ar` and `volume`. DRC maps to `acompressor` (D5). |
| CV-502 | Codecs offered: Opus, AAC (ffmpeg's native encoder), AC3, E-AC3, FLAC 16/24, MP3 and Vorbis, filtered by container (no Opus in MP4 before D3's rule; no FLAC in WebM), plus passthru options. HE-AAC appears only if `libfdk_aac` exists. | P1 | S | 501 | Invalid codec/container pairs can't be picked. The reason shows as a tooltip. |
| CV-503 | Auto passthru set (AAC, AC3, E-AC3, DTS, TrueHD, FLAC, Opus) with an "If passthru isn't possible, encode as" fallback. | P1 | S | 501 | A DTS source with DTS unticked is encoded as the fallback. |

### E6 Dimensions and Filters tabs

The Dimensions tab supports bounded resolution tiers, explicit sizes, square or anamorphic
pixels, clockwise rotation and horizontal flip (CV-601–602). The readout and encoder use
the same even-sized plan. Phone display matrices are applied before explicit transforms on
encode and retained on passthru. Cropping (CV-603) samples the selected range and shows the
proposed box on an oriented frame. Automatic follows the typical edges, Conservative keeps
the full picture from every usable sample, None preserves the source, and Custom takes four
pixel margins. The encoder rechecks automatic crops when a preset or queued job runs.

The Filters tab maps CV-604 directly to typed FFmpeg options. Interlace detection drives
interlaced-only deinterlacing when combined with either Yadif or Bwdif. The Filters tab
keeps the design's separate strength controls where they have an effect. Chroma blur uses
the chroma plane of Unsharp, and Decomb and Lapsharp are omitted. For CV-605, Automatic
tone-maps HLG or PQ to BT.709 when the chosen encoder can't keep 10-bit HDR. Overrides
are saved with presets, and untonemapped HDR retains its transfer tag.

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-601 | Resolution limit (2160p…480p, Custom), width × height with Keep aspect, Anamorphic (Off, Automatic, Custom), and an Output line (size, aspect, storage vs display). | P0 | S | 301 | Scale uses `scale` (or `scale_vaapi` on the hardware path) with even dimensions. Never enlarges unless Custom asks for it. |
| CV-602 | Rotate (0/90/180/270) and Flip horizontally. Keep the source's display-matrix rotation (phone video). | P1 | S | 601 | A portrait iPhone clip comes out upright in mpv and in the Gallery. |
| CV-603 | Cropping: Automatic (`cropdetect` on 10 sampled frames, as the board's note says), Conservative (largest common box), None, and Custom (Top, Left, Right, Bottom fields around a frame preview). | P1 | M | 601 | Letterboxed fixtures crop to within 2 px. The note reports what was found. |
| CV-604 | Filters mapped to ffmpeg: Detelecine → `fieldmatch,decimate`; Interlace detection → `idet`; Deinterlace → `yadif` or `bwdif`; Denoise → `nlmeans` or `hqdn3d` with strengths; Sharpen → `unsharp` (Lapsharp is dropped under D2); Deblock → `deblock`; Colorspace → `colorspace`/`zscale`. Chroma smooth becomes "Chroma blur" (`unsharp` on chroma), or is dropped (D2). Decomb is dropped. | P1 | M | 601 | Each filter's graph is unit-tested. Every row in the UI changes the argv. No row is a dead control. |
| CV-605 | Tone-map HDR to SDR (BT.709) through `zscale`+`tonemap` (or `libplacebo` when present), and Grayscale. Ticked by default when the codec or container can't carry HDR. | P1 | M | 604 | The HLG fixture to H.264 SDR looks right on an SDR screen (owner check). 10-bit HDR to x265-10 keeps HLG tags when unticked. |

### E7 Subtitles and Metadata tabs

The Subtitles tab (CV-701) lists embedded tracks and imports `.srt`, `.ass` and `.vtt`
through a file picker or drop. Keep muxes a selectable track and Default identifies the
initial selection. One text track can be burned in. Supported bitmap subtitles can be kept
in Matroska, but the FFmpeg/libass burn path is text only. Queued jobs prepare their own
subtitle inputs, clip text cues to the selected range and keep sidecar paths out of presets.

The source strip displays FFprobe technical facts, the recorded date, camera and location
when present (CV-302). Video metadata (CV-703) is allowlisted rather than copied wholesale.
Date, camera and location are independent, Title applies to this output, and mtime stays
optional. Source markers are clipped and rebased to the selected range, or generated at
regular minute intervals. Web presets leave location off. See the spike for round-trip tests.

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-701 | Subtitle tracks from the source, plus Import subtitles… (`.srt`, `.ass`, `.vtt`) and drop onto the dialog. Per track: Keep, Burn in, Default. The empty state matches the board. | P1 | M | 301 | Soft subs are muxed when the container allows (MKV: native Matroska subtitle formats; MP4: `mov_text`; WebM: WebVTT). Text burn-in uses `subtitles=` with a private ASCII alias so original filenames (including `'`, `:` and `,`) never enter the filter parser. |
| CV-702 | Foreign audio scan: HandBrake only. Hidden under D2's proposal. | P3 | — | D2 | Not shown unless D2 picks HandBrakeCLI. |
| CV-703 | Metadata: Add chapter markers (keep the source's, or one per N minutes); keep date taken, camera and location independently (allowlisted Apple QuickTime keys in MKV and MP4); give the new file the original's mtime; Title tag. | P0 | S | 106 | The Gallery places the output next to the original. GPS survives only when ticked. Location is unticked by default for Web presets. |

### E8 Image dialog: frame, sources and preview

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-801 | Modal dialog frame as drawn: the header has "Convert images", the count, Preset, Save preset… and Close. The footer has the summary, Cancel, Add to queue and "Convert N images". | P0 | M | 101 | Matches the board in both themes. The count and summary are live. |
| CV-802 | Source strip: thumbnails (selectable; picking one drives the preview); name and folder; chips for dimensions, kind and bit depth, colour profile, HDR gain map (warn tone) and size; totals by type and in all. | P0 | S | 801 | Values come from `vips header` / xx-meta and match the fixtures (HEIC 10-bit P3 with a gain map, JPEG sRGB, PNG with alpha). |
| CV-803 | Preview: a before/after split with a draggable divider and Fit / 100 % / 200 % zoom. "After" is a real encode of the visible region at the current settings, debounced 300 ms, off the UI thread. **Implemented 2026-12-06.** | P1 | M | 802, 901 | The divider is keyboard-movable. The preview never blocks typing. The badge shows format, quality and real bytes. |
| CV-804 | Estimate cards (This image, All N): the selected preview measures the current image. Small batches measure every image, and larger batches sample across input formats and compressed detail before extrapolating by output pixel count within each group. The cards show the original size, size change and whether the batch was sampled. **Implemented. Mixed-batch accuracy check deferred.** | P1 | S | 803 | Batch totals on the mixed fixture corpus are within ±20 %. |
| CV-805 | Save to: Next to originals, Subfolder (name field, default "converted") or Other folder…; File name pattern (`{name}`, `{n}`, `{date}`, `{w}x{h}`, extension auto); If a file exists (Add a number, Overwrite, Skip); Move originals to Trash afterwards. **Implemented 2026-12-06.** | P0 | M | 106 | The dialog shows the planned name and disables both queue actions for collisions. The runner rechecks all names before writing. Trashing originals is one undoable group, and happens only after every output is published. |

### E9 Image tabs

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-901 | Format tab: WebP, AVIF, JPEG XL, JPEG, HEIC, PNG and TIFF; a Lossy/Lossless switch (or a "Lossy only" / "Lossless only" chip); Quality 1–100; Effort / Method / Speed / Compression slider mapped per format; Chroma subsampling (lossy, not JXL); Bit depth per format; per-format options; the format's note. **Implemented 2026-12-06.** | P0 | M | 104 | Supported controls reach the encoder and are verified in the written files. A missing backend is listed but disabled with its install hint. Native HEIC depth maps and Photoshop layers in TIFF are shown unavailable rather than discarded under a Keep setting. |
| CV-902 | JPEG XL from JPEG sources uses `cjxl`'s lossless recompression when "Lossless JPEG recompression" is ticked and the job keeps the original geometry, colour, depth and metadata. Otherwise the same encoder takes prepared pixels. **Implemented 2026-12-06.** | P1 | S | 901 | `djxl --reconstruct_jpeg` reproduces the original JPEG byte for byte. Unticking the switch or changing geometry falls back to a non-reversible pixel encode. |
| CV-903 | Size & crop tab: Resize (Keep size, Longest edge, Fit in box with Fit / Fill and crop / Stretch, Percent); Resample kernel; Never enlarge; Sharpen after resize; Crop ratios plus Free (drawn on the preview, centred by default); Rotate left/right, Flip; Apply EXIF orientation. **Implemented 2026-12-06.** | P1 | M | 901, 803 | Output dimensions match the readout ("This image → W × H"). The crop box can be moved by mouse and by arrows. The same normalized selection applies to every image. |
| CV-904 | Colour tab: Colour profile (Convert to sRGB, Keep embedded, Convert to P3 / Adobe RGB / ProPhoto); Rendering intent; HDR gain map (Keep, Tone-map to SDR, Drop), defaulting by format; Flatten transparency onto a colour (only for formats without alpha); Grayscale; Auto levels. **Implemented 2026-12-06.** | P1 | M | 901 | The two Display P3 HEIC fixtures match independent sRGB reference renders within ΔE 2. Keep is available on compatible AVIF output for tested AVIF/Ultra HDR JPEG gain maps. Native HEIF gain maps and gain maps with unsupported ICC profiles are disabled with a reason. |
| CV-905 | Metadata tab: EXIF (date, camera, lens), GPS, XMP (tags, ratings, captions), embedded thumbnail, each kept or stripped; give new files the originals' dates. **Implemented 2026-12-06.** | P0 | S | 901 | Unticked fields are absent from the encoded files. GPS includes coordinates stored only in XMP. Native HEIF thumbnails re-embed as JPEG previews in EXIF. The XMP option also controls copying xxplorer's `user.xdg.tags`; file mtime is independent. Selective EXIF in TIFF uses Exiv2. |

### E10 Presets

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-1001 | Built-in video presets in groups (General, Web, Matroska, Hardware), with the hardware group generated from the probe. Built-in image presets: Web WebP q80 2048 px, Web AVIF q60 2048 px, Email JPEG q75 1600 px, Share JPEG q90 full size without location, Archive JPEG XL lossless, Print TIFF 16-bit Adobe RGB. **Implemented 2026-12-06.** | P0 | S | 101, 103 | All seven software video presets, eight presets for detected VAAPI profiles, and all six image presets converted their fixtures. Only probed hardware encoders are offered, and each entry records the device. |
| CV-1002 | Editing a preset's settings shows "Custom (from ‹preset›)". Save preset… names it and stores it in `$XDG_CONFIG_HOME/xxplorer/convert-presets.toml`. Rename and delete live in the picker. The last used preset is remembered per dialog. | P1 | S | 1001 | Saved presets survive restart and appear in the CV-201 quick list. A bad file is reported, never silently reset (as for config.toml). |
| CV-1003 | Import HandBrake JSON presets, for the fields that map; the rest are listed as skipped. **Implemented. Import fixture and GUI checks deferred.** | P2 | M | 1002, D2 | The HandBrake presets in the spike's fixtures import with a report of skipped fields. |

### E11 Queue and jobs

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-1101 | Convert and Add to queue both create jobs in the operations panel. Video encodes run one at a time by default. Image batches run up to `available_parallelism() / 2` workers (minimum one). **Implemented 2026-12-06.** | P0 | M | 105 | Job cards show item, progress, speed (fps or images/s) and time left, mirrored in Plasma's job view. |
| CV-1102 | Pause, resume and cancel from the card and from Plasma. Cancelling a batch keeps published outputs and removes all in-flight stages. The worker-group fault test and private Wayland Pause, Continue and Cancel checks pass. Direct Plasma control on KWin is still open. | P0 | S | 1101 | e2e: pause holds the CPU at ~0 for the encoder. Resume continues. Cancel leaves no `.xxpart`. |
| CV-1103 | A finished-job notification with Show in folder (Notice actions, as share P1 built). A failure notification shows the tool's last stderr lines and "Copy details". **Implemented 2026-12-06.** | P1 | S | 1101 | Clicking Show in folder opens the output with it selected. |
| CV-1104 | Queue survives a restart: queued (not running) jobs are stored in the session state and offered back at launch. **Implemented 2026-12-06.** | P3 | M | 1101 | After a kill, the next launch offers "2 conversions were waiting". Restore queues those two, and neither the cancelled job nor the interrupted encode is replayed. |

### E12 Safety, tests and e2e

| ID | Story | P | Eff | Deps | Acceptance |
|---|---|---|---|---|---|
| CV-1201 | Hostile input: malformed media must never hang or crash the UI. The tools run in their own process group with a wall-clock limit per image (60 s) and progress-stall detection per video (no progress for 120 s means kill and report). | P0 | S | 105 | A fuzzed-file corpus (truncated MP4, HEIC bomb, HLS playlist pointing at a URL) ends every job in an error, with no network access. |
| CV-1202 | `xx-convert` unit tests for argv, filter graphs, mappings, presets and names. Integration tests run the real tools on tiny fixtures (`tests/fixtures/convert/`, under 2 MB in total), skipping with a reason when a tool is missing. | P0 | M | 104 | `cargo test --workspace` passes with and without the tools on PATH. |
| CV-1203 | `scripts/e2e/convert-video.sh`: headless labwc, private bus. Open Convert on a fixture, pick a preset, set a range, convert, and check with ffprobe (codec, duration ±1 frame, mtime kept). | P1 | M | 301, 1101 | PASS lines for preset, range, cancel and read-only share refusal. |
| CV-1204 | `scripts/e2e/convert-image.sh`: four mixed images to WebP 2048 px in a subfolder. Check dimensions, stripped GPS, kept dates, and that Trash-originals undoes. **Verified 2026-12-06.** | P1 | M | 801, 805 | PASS lines for each check. Captures go to OUT_DIR. |
| CV-1205 | Owner run on KWin: a VAAPI encode on the RX 9070, an HDR clip, a 400-photo batch, and the dialogs at 100 % and 150 % scale. Logged in [docs/dogfood.md](../../../xxplorer/docs/dogfood.md). | P1 | S | 1203, 1204 | The dogfood entry lists what was run and the result. |

---

## 4. Decisions to make

| ID | Decision | Proposal | Gate |
|---|---|---|---|
| D1 | Image backend | `vips` CLI for decode, resize, ICC, WebP, AVIF/HEIC (via libheif) and TIFF. `cjxl` for JPEG XL (JPEG recompression). Use `heif-enc`/`avifenc` only where the spike shows vips loses gain maps or 10-bit. Not the libvips Rust bindings: keep native code out of process, like the thumbnailer. | CV-002 |
| D2 | Video backend | ffmpeg, which is installed and already used for probing. Drop or relabel the HandBrake-only items (Lapsharp, Decomb, Foreign audio scan; Chroma smooth becomes "Chroma blur"). HandBrakeCLI stays an option only if the owner wants exact HandBrake parity. | CV-002 |
| D3 | Containers and default codecs | MP4, MKV and WebM, as drawn. Default MKV with H.265 10-bit when the source is 10-bit, otherwise MP4 with H.264. Opus in MP4 is allowed (ffmpeg muxes it), with a compatibility note. | CV-004 |
| D4 | Hardware encoding | VAAPI on AMD and Intel and NVENC on NVIDIA, each only after the CV-103 probe. Never default to hardware: it is opt-in through a preset or the codec list. | CV-002 |
| D5 | DRC and gain mapping | Gain maps to `volume`. DRC maps to `acompressor` with ratios 1.5–3.0. Label it "Compress dynamics", since ffmpeg has no AC3-style DRC metadata. | CV-004 |
| D6 | Where Convert lives in the plan | M8 "later" items, after backlogv2 P1. Not in the current milestone. | CV-001 |
| D7 | Overwrite semantics | "Overwrite" sends the old file to Trash (undoable), never unlinks it. Matches xx-ops' conflict handling. | CV-004 |
| D8 | Location privacy defaults | GPS is kept for Archive and Print presets and stripped for Web, Email and Share presets, as the board's Share preset says. Custom keeps the last choice. | CV-004 |

---

## 5. Validation

- **Unit (`xx-convert`).** argv goldens, filter graphs, preset mappings, name patterns, estimate
  maths, progress parsing from recorded ffmpeg output.
- **Integration (real tools, skipped when absent).** One fixture per format pair, checked with
  `ffprobe` and `vips header`.
- **Fault injection (CV-106).** Disk full mid-encode, SIGKILL of the tool, SIGKILL of xxplorer
  mid-publish. The invariant: no partial file under a final name, and sources are never
  touched. Subprocess tests hit durable prepare, immediate post-move, synced Trash, and
  publication before its journal commit. Another fixture races a new destination into the gap
  after Trash and verifies both that it wins the name and that Undo refuses to touch it.
- **e2e (CV-1203, CV-1204).** Private headless labwc, private bus. Read state through
  `Locations` and the output files, never the owner's session.
- **Manual (CV-1205).** VAAPI, HDR, large batches and scale on KWin.

## 6. First slice (about 2 weeks)

1. **CV-002** spike, then **CV-004** decisions and the **CV-001** §11 row.
2. **CV-101–CV-107**: the engine, with tests and fault injection, and no UI.
3. **CV-201** with **CV-1001**'s presets: Convert ▸ ‹preset› works from the context menu as a
   job, before any dialog exists.
4. **CV-801, CV-802, CV-805, CV-901, CV-905**: the image dialog's P0 path.
5. **CV-301–CV-303, CV-401–CV-403, CV-406, CV-408, CV-501, CV-601, CV-703**: the video dialog's
   P0 path.

**Critical path:** CV-002 → CV-104 → CV-105 → CV-106 → CV-1101 → the dialogs.
