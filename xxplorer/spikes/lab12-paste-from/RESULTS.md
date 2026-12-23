# Experiment LAB-12: One clipboard for every computer — results

backlog-experimental.md LAB-12, built 2026-12-16. This is the "try first" scope: an explicit
**Paste from Another Computer…** that asks the other computer's xxplorer what it has copied, and
fetches it with a normal progress card. Nothing is uploaded anywhere.

**Verdict so far: the pieces work between freya and the Mac. The whole paste is waiting for a
real copy on the Mac.** The other machine's answer comes back in 0.7 s, and the files come over
the SFTP mount xxplorer already has. It is always obvious where a paste comes from: you name the
computer, and the notice and the card say it. That was the entry's condition for keeping it.

## How it works

1. **Ask.** "Paste from Another Computer…" is in the folder background menu, under Paste. Its
   prompt suggests the computer last used, and lists those it knows: `hosts.toml`'s and the
   `Host` names in `~/.ssh/config`.
2. **Run `xxplorer --copied` there.** It goes through the user's own `ssh`, with `BatchMode=yes`,
   so ssh never asks anything here. `xxplorer --copied` prints, as JSON, that machine's name,
   whether it was a cut, and the copied paths as byte arrays. It ends at once, with no window.
   - The script looks for the binary in the Mac's app bundle first, since the bundle isn't on an
     ssh command's PATH, then on PATH.
   - It runs the binary only if it contains the marker `xxplorer-copied-v1`. An older xxplorer
     would take `--copied` for a folder and open a window.
   - On Linux an ssh session has no `WAYLAND_DISPLAY`, so `--copied` finds the session's socket
     in the runtime folder.
3. **Fetch.** `sftp://HOST/` is mounted through Connect to Server's own code, host-key review
   included. The answer's paths are mapped under the mount, and the items go to the operations
   panel as an ordinary copy, with the usual card, conflicts and Undo.
4. **Cut.** A cut there is a copy here: the originals stay on the other computer, and the notice
   says so.

Answers must be whole paths with no `..` in them. Anything else is refused, so the other
machine can't point a paste outside its own mount.

## Findings

1. **Only one direction works on this network today.** freya reaches the Mac with the user's ssh
   config (`mbp`). The Mac can't reach freya: it doesn't know freya's host key. So "Paste from
   freya" on the Mac fails with "Can't reach freya over ssh", which is clear, but it fails.
   `xsend` pairs machines without ssh; leaning on that pairing (and an `xrecv`-like listener
   that answers "what is copied") would make both directions work without ssh. That is the
   bigger version.
2. **Not yet seen: the Mac's clipboard from an ssh session.** Asked from freya, the Mac
   answered "nothing copied". That is right if nothing is copied, but NSPasteboard read from an
   ssh session may not see the logged-in user's pasteboard. A file copied in Finder on the Mac,
   then pasted on freya, settles it.
3. **A short string constant may not be in the binary.** Rust built the 18-byte marker from
   instructions in freya's release build, so the script's check never found it. A `#[used]`
   static keeps it whole.
4. **Copy rather than move is the right first rule.** Deleting on the other machine after a
   paste would need a second question there.

## Checked

- `xx-core` 4 tests (format, paths under the mount, machine list, script) and `xx-sys` 1 test.
- `cargo clippy -D warnings` on xx-core, xx-sys, xx-ui and xxplorer, on Linux and on the Mac.
- `xxplorer --copied` on freya answers itself ("freya", nothing copied).
- From freya over ssh, the installed Mac app answers in 0.68 s.
- Not seen: a paste of real files, and the prompt on screen.
