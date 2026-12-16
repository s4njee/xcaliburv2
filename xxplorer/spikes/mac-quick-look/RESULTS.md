# The system's Quick Look inside ours (MAC-Q2, D5) — spike, 2026-12-14

**Question:** can a `QLPreviewView` show what xxplorer can't draw, inside its own Quick Look?

**Answer:** yes. It is built (`xx-sys/src/quick_look_view.rs`, `xx-ui/src/shell/native_look.rs`).
How it looks and plays on the Mac's own screen hasn't been checked.

## What works

- The view goes into the window beside GPUI's, above it, and follows the Quick Look card's body.
  GPUI paints its frame every time it draws, so moving or resizing the window needs nothing else.
- `tests/quick_look_view.rs` puts it in a real, hidden window: it draws an RTF file, changes to a
  sound, sits where asked, leaves with the card, and gives the keys back.
- The app itself, with a temporary timer pressing the keys: it went from a HEIC to a PDF, a PNG, an
  MP4, a sound, an RTF and a text file. The system's view came for its own four, filled the card's
  body, and went. The keys stayed with GPUI, and nothing crashed. Nobody looked at the screen.
- Apple's panel (`QLPreviewPanel`) takes its files from a small object of ours. It never has to
  search the responder chain, where GPUI's views couldn't answer it.

## What to know

- **Nothing of ours can lie on top of it.** It is a real view, and GPUI draws below. So it goes
  away while a dialog has the keys, and never covers the card's header.
- **A click gives it the keys.** Space, Escape and the arrows are then handed back to the list by
  an event monitor. Other keys stay with it, so ⌘C copies text selected in a PDF.
- **The panel takes the keys as it opens,** which GPUI must not see in the middle of an update. It
  opens from a task of its own.
- `setShouldCloseWithWindow` is off, because a closed view can't be used again and we close it.

## Who draws what

| File | Drawn by |
|---|---|
| Pictures (also HEIC and RAW), text, code, tables, databases, archives, 3D, fonts | xxplorer |
| Video, sound, PDF, Office, iWork, RTF, moving GIFs, document packages | the system |
| Anything xxplorer would show as bytes or as an icon | the system |
| Online-only files | xxplorer, with their icon: nothing is downloaded |
