# Dogfood checklist — before each release and before switching the default

This is the daily-driver gate from plan §5 and §9 (M7 exit). Run it on the owner's real KDE
Plasma (Wayland) session with a release build, in about an hour. The e2e scripts cover the same
ground on a headless compositor. This list checks what they can't: real KWin, real apps, real
drives and shares, and how the app feels in daily use.

## How to run it

1. Build and install:

   ```bash
   scripts/install-local.sh
   ```

2. Start a run log at the bottom of this file: the date, the commit (`git rev-parse --short
   HEAD`), the Plasma version and the result of each section.
3. Work through the sections in order. Each line is a check with what should happen. Mark it
   ✅, or ❌ with a one-line note. A ❌ in a **v1** row blocks the release and the default switch.
   Put the note and the fix in `plan.md` §9 or the right backlog.
4. Keep Dolphin installed. Each comparison line ("as Dolphin") means doing the same in Dolphin
   on the same folder.

Before you start, set up some test material:

- a scratch folder `~/dogfood` holding:
  - a few hundred mixed files: images, a video, a PDF, a font, text, an office file, a zip and
    a tar.gz;
  - an executable shell script;
  - a dotfile and a `.hidden` file;
  - a folder of 10 000 small files (`seq 10000 | xargs -I{} touch ~/dogfood/many/f{}`).
- a USB stick;
- one SFTP host and one SMB share you can write to;
- KDE apps for interop: Gwenview, Kate, Okular, Firefox or Chromium, Konsole.

## Navigation

- [ ] Alt+Left, Alt+Right and Alt+Up go back, forward and up. Long-pressing Back lists the
      history.
- [ ] Ctrl+L edits the location. Tab completes, `~/dog` expands, and `file://` URIs work.
      Breadcrumb segments open their folder.
- [ ] Ctrl+T, Ctrl+W, Ctrl+Tab and dragging a tab work. Middle-clicking a folder opens a
      background tab, or whatever Settings ▸ General ▸ Middle click says.
- [ ] Quit with two windows and tabs open, then start again. Windows, tabs, split panes,
      selection and scroll come back. Settings ▸ General ▸ Start with Home or a folder doesn't
      restore them, and choosing the last session again does.
- [ ] F3 splits the view. F5 and F6 copy and move to the other pane. Turning split view off
      closes the pane Settings ▸ General ▸ Split view names.
- [ ] Places: add a folder by dragging it into the sidebar, rename it with Edit…, then remove it.
      Dolphin shows the same list (`user-places.xbel`).

## Views

- [ ] Icons, list and columns (Ctrl+1/2/3 with the Finder preset) all draw `~/dogfood` correctly.
      Small icons work as a compact view.
- [ ] Sort by every column, and toggle folders first. A folder keeps its own view; a new folder
      gets the default.
- [ ] Settings ▸ View ▸ Names: "file2" comes before "file10" with numbers by value, and capitals
      group first when case-sensitive. Open folders re-sort at once.
- [ ] Ctrl+H and Alt+. show hidden items. Names listed in `.hidden` stay hidden.
- [ ] Ctrl+wheel and Ctrl+= / Ctrl+− zoom. Columns can be added, removed and resized.
- [ ] Settings ▸ View ▸ Extensions on "Hidden for known types": `photo.jpg` shows as "photo",
      F2 still edits `photo.jpg`, and the Kind column says JPEG image.

## Selection

- [ ] Click, Ctrl+click, Shift+click, rubber band, Ctrl+A and invert selection work.
- [ ] Type-ahead: typing "rep" selects the first "rep…". With Settings ▸ Behaviour ▸ Typing on
      Filter, typing narrows the folder and Escape restores it. On Search, a pause searches
      below the folder.

## Preview

- [ ] Thumbnails for images, video, PDF and fonts, and 2×2 folder previews. Dolphin shows the
      same thumbnails from the shared cache, and so does xxplorer after Dolphin made them.
- [ ] Settings ▸ Previews: turning Videos off drops video thumbnails at once, and
      `~/.cache/thumbnails` keeps its files. A file over the size limit shows its icon. Files on
      shares get thumbnails only with "Thumbnails on shares" on.
- [ ] F11 shows the preview pane. Columns view shows the inspector.
- [ ] Space opens Quick Look. The arrow keys move through the files, and Space or Escape closes
      it.

## File operations

- [ ] Copy, cut and paste within xxplorer, and drag and drop between panes and windows. F2
      renames in place, and renaming several files opens batch rename.
- [ ] Delete moves to the Trash. Shift+Delete asks, then deletes. Restore and Empty Trash work
      from the Trash. With Settings ▸ Confirmations ▸ "Moving to the Trash" on, Delete asks, and
      "Don't ask again" turns the switch off.
- [ ] Ctrl+Z undoes rename, move, copy, trash and new folder, one at a time.
- [ ] Paste onto existing names: overwrite, skip, rename, merge folders and "apply to all" each
      do what they say.
- [ ] Copy 10 GB to the USB stick. The progress shows speed and time left; pause, resume and
      cancel work. A Plasma notification appears when it's done.
- [ ] New folder, new file, and a `~/Templates` template. Create a link, and Duplicate here.
- [ ] Compress to zip and tar.gz. Extract here, extract to…, and browse into a 7z.

## Working with other apps

- [ ] Copy files in xxplorer and paste them in Dolphin, Gwenview and a browser upload field.
      Copy in Dolphin and paste in xxplorer.
- [ ] Drag a file out to Firefox (upload), Kate (open) and Thunderbird or KMail (attach).
- [ ] Drag a file in from Firefox (an image), Kate and Dolphin.
- [ ] Open, Open with…, and "set as default" for a type. The change shows in Dolphin's Open with
      too.
- [ ] Service menus (for example Ark's "Compress", or one of your own) appear in the item menu
      and run.
- [ ] Firefox's "Show in folder" on a download opens xxplorer with the file selected (once it's
      the default; see below).
- [ ] Shift+F4 opens Konsole in the folder.
- [ ] Enter on the executable script asks Run, Run in terminal or Open (Settings ▸ Behaviour ▸
      Programs). The same script on the USB stick always asks, whatever the setting.

## Devices and network

- [ ] Plug in the USB stick: it appears with a usage bar. Mount, unmount and eject it.
- [ ] An encrypted volume asks for its passphrase and unlocks.
- [ ] Connect to Server: the SFTP host, then the SMB share (its share list, the password saved
      in the wallet), then an NFS export. Each opens, can be written to, and reconnects after
      sleep. Saved hosts appear under Network.
- [ ] Existing FUSE, gvfs, kio-fuse and rclone mounts show under Network.

## Search, tags and recents

- [ ] Typing filters the current folder.
- [ ] Enter (or Ctrl+Shift+F) searches below the folder. Try `kind:image size:>1MB`,
      `modified:this-week`, `content:TODO` and `-ext:log`. Results stream in with a Path column.
      Save one search; it appears under Searches and runs again from there.
- [ ] Tag a file Red from the item menu. Dolphin shows the same tag, and a tag set in Dolphin
      shows in xxplorer's sidebar.
- [ ] Recent Files and Recent Locations list what Okular and Kate opened today, newest first.

## Metadata

- [ ] Properties: size, folder size, permissions with chmod and chown (recursive too), checksums
      and Open with.

## System

- [ ] One instance: `xxplorer ~/dogfood` from Konsole opens where Settings ▸ General ▸ Other apps
      says (the last window, a tab, or a window). `--new-window` and `--select FILE` work.
- [ ] The status bar shows free space, item counts and the selection's size.
- [ ] Settings ▸ Keyboard: switch to the Finder preset (Enter renames, Ctrl+Down opens), change
      one shortcut, then reset it. The command palette (Ctrl+K) lists the new key.
- [ ] Closing a window with several tabs asks when Settings ▸ Confirmations ▸ "Closing a window
      with tabs" is on.
- [ ] Edit `~/.config/xxplorer/config.toml` by hand. The change applies at once, and a typo
      shows a message in Settings.

## Budgets (plan §8.1)

These are the release-build numbers from §8.1. The benchmarks measure most of them; here, check
that daily use matches.

- [ ] Cold start to the first painted `~` in under 200 ms. A second launch opens a new window in
      under 80 ms.
- [ ] The 10 000-file folder paints at once, and sorting by size or date doesn't stall.
- [ ] Scrolling and resizing in every view stay smooth, with thumbnails loading.
- [ ] Selecting a text file updates the preview pane at once (under 50 ms).
- [ ] Idle CPU is about 0% in `top` with a window open and nothing changing.
- [ ] One window at `~` uses under 120 MB RSS (`ps -o rss= -p $(pidof xxplorer)`).

## Switching the default (owner only)

Do this only when every **v1** line above is ✅. No test or script runs it.

1. Install as the default:

   ```bash
   scripts/install-local.sh --default
   ```

   This builds and installs the apps, sets `inode/directory=dev.xxplorer.Xxplorer.desktop` in
   `~/.config/mimeapps.list`, and installs the `org.freedesktop.FileManager1` activation file.
   It lists every file it changes.
2. Log out and back in, so that Plasma and running apps see the new default.
3. Check that:
   - the folder icon on the desktop and the Plasma launcher's file results open xxplorer;
   - Firefox's "Show in folder" opens xxplorer;
   - System Settings ▸ Default Applications ▸ File manager shows xxplorer.
4. Use it as the only file manager for a week. Record problems in `plan.md` §9 or the backlogs.
5. To go back, choose Dolphin in System Settings ▸ Default Applications ▸ File manager, or run:

   ```bash
   scripts/install-local.sh --uninstall
   ```

The M7 exit also needs Dolphin to be removable without loss. Trash, places, tags and thumbnails
are all in shared freedesktop locations, so check that each still shows in xxplorer with
Dolphin's processes stopped (`pkill dolphin`). Uninstalling Dolphin is left to the owner.

## Run log

| Date | Commit | Plasma | Result | Notes |
|---|---|---|---|---|
