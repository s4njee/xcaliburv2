# Spikes 1–3: drag out, clipboard, drop in — results

Plan §9 M0, risks R1/R2 in §10. Run 2026-11-22 on the owner's host: CachyOS, KWin 6.8.2
(Wayland), one 2560×1440@144 output at scale 1, gpui-pre 0.3.5, release build.

Everything below was driven with **real input**: `spikes/dnd/drive.py` synthesises pointer and
keyboard events through `/dev/uinput` (python-evdev) and places windows with KWin scripting.
The counterpart app was a **separate Dolphin process** started on a scratch folder (the owner's
running Dolphin was not touched). Outcomes were checked on the filesystem, not by eye.

| # | Spike | Verdict |
|---|---|---|
| 1 | Drag files **out** of GPUI into Dolphin | **Works with stock gpui-pre 0.3.5.** R1 closed. |
| 2 | File copy/cut on the **clipboard** with Dolphin | **GPUI's clipboard can't do it; ext-data-control can.** R2 has a chosen workaround. |
| 3 | Drop files **in** from Dolphin | **Works with stock gpui-pre 0.3.5.** |

## Spike 1 — drag out

gpui-pre 0.3.5 already implements outbound file drags on Wayland (not documented upstream; found
in `gpui-pre-linux/src/linux/wayland/client.rs`, `start_external_drag`). API:

```rust
div()
    .on_drag(DraggedFiles(paths), |d, _offset, _, cx| cx.new(|_| Preview(..)))
    .external_drag_payload(|d: &DraggedFiles, _, _| {
        Some(ExternalDragPayload::Files(FileDragPaths::new(
            d.0.iter().map(|p| (p.clone(), p.is_dir())),
        )))
    })
```

The internal drag is promoted to a native `wl_data_source` when the pointer leaves the window.
It offers only `text/uri-list` with actions Copy|Move.

Test: drag `drag-me.txt` from the spike window into the Dolphin window, Ctrl held → the file was
copied into Dolphin's folder, source intact (`DRAG-OUT promoted to native drag` logged).

Gaps to handle in M4:
- Only `text/uri-list` is offered. Enough for Dolphin, Firefox, Kate and GTK apps. KDE's
  `application/x-kde4-urilist` is not offered; nothing tested needed it.
- The source never learns whether the target moved or copied (`wl_data_source.action` is not
  surfaced), so a drag out is always treated as a copy on our side. Dolphin performs a move itself
  if the user picks Move in its drop menu; we must then refresh via the watcher, which we do anyway.
- No custom drag image for the native part (the compositor shows the cursor); acceptable.

## Spike 2 — clipboard

| Direction | GPUI clipboard API | ext-data-control (`wl-clipboard-rs` 0.9) |
|---|---|---|
| xxplorer → Dolphin, copy | `write_to_clipboard(ExternalPaths)` offers only `UTF8_STRING`, `text/plain*` and GPUI's private `pid/<n>` type. Dolphin can't paste files. **Fails.** | Offers `text/uri-list`, `x-special/gnome-copied-files`, `text/plain`. Dolphin `edit_paste` → files **copied**, sources intact. **Works.** |
| xxplorer → Dolphin, cut | n/a | Adds `application/x-kde-cutselection: 1` and `cut` in the GNOME list → Dolphin paste **moved** the file. **Works.** |
| Dolphin → xxplorer | After a real Ctrl+C in Dolphin, `read_from_clipboard()` returns **`None`**: Dolphin offers `text/uri-list`, `application/x-kde4-urilist`, `application/x-kde-source-id`, `application/vnd.portal.filetransfer` and no text type. **Fails.** | `get_mime_types` / `get_contents("text/uri-list")` read Dolphin's list. **Works.** |

Notes:
- KWin 6.8 exposes `ext_data_control_manager_v1` to ordinary clients; no special permission was needed.
- Data-control writes don't need an input serial or focus, so copy/cut work from any code path
  (keyboard shortcut, menu, D-Bus). Reading also works without focus.
- A copy triggered in Dolphin **over D-Bus** (no input event) doesn't take the selection — Wayland
  requires a serial. Irrelevant to us because we use data-control.

**Decision (plan §6.6):** file copy/cut/paste goes through an `xx-sys` clipboard module on
ext-data-control (`wl-clipboard-rs`), serving `text/uri-list`, `x-special/gnome-copied-files`,
`application/x-kde-cutselection` (cut only) and `text/plain`. Plain text copy (e.g. text fields)
stays on GPUI's clipboard. Fallback if a compositor lacks data-control: a small gpui-pre patch to
offer extra MIME types (upstream-able); not needed on KWin.

## Spike 3 — drop in

Dragging `from-dolphin.txt` from Dolphin onto a `.on_drop::<ExternalPaths>` zone delivered
`DROP-IN ["…/from-dolphin.txt"]`; `.drag_over::<ExternalPaths>` styling also applied. Works.

## Reproduce

```bash
cargo build --release -p xx-spikes
```

```bash
target/release/spike-dnd /path/to/folder-with-files
```

```bash
python3 spikes/dnd/drive.py place spike-dnd 40 80 900 520
```

Headless clipboard checks: `spike-dnd --clip-write copy|cut FILE…` (serves until replaced) and
`spike-dnd --clip-read`. `drive.py` needs write access to `/dev/uinput` and python-evdev; it moves
the real pointer, so don't use the machine while it runs.
