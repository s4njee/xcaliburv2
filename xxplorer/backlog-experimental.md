# xxplorer experimental backlog

Ideas that would make xxplorer unlike any other file manager. Disk Usage's treemap and servers that open as ordinary folders set the bar: each shows you something you couldn't see before, or makes a boundary disappear. Written 2026-12-16 at the owner's request, as an exception to "one backlog per project". [backlog.md](backlog.md) remains the main backlog.

**What belongs here.** An idea qualifies if it changes what a file manager is for, and if it stands on something this suite already has. Features that Finder, Explorer or Dolphin have go in [backlog.md](backlog.md), and window polish goes in [backlog-ui.md](backlog-ui.md). [docs/research.md](docs/research.md) Part 2 lists 33 more utilities. Where an idea here grows out of one of those, it says so.

**How to read it.** These are bets, not commitments. Nothing is scheduled and nothing has been built.
- **Stands on** names code that exists today, checked on 2026-12-16 unless the row says otherwise.
- **Try first** is the smallest version that would show whether the idea is any good.
- **Drop it if** is the result that should end it.
- **Size** is for the first experiment only: S is up to a day, M a few days, L a week or more.

An idea that survives its experiment gets a row in backlog.md and a decision in [plan.md §11](plan.md#11-decision-log). One that doesn't stays here, marked `dropped`, with the reason.

## Start with these

1. **LAB-1, Draft mode.** Rearrange thousands of files without touching the disk, then apply it as one job. It takes the fear out of big clean-ups, and LAB-2 and LAB-3 need it.
2. **LAB-5, Only copy.** It answers the question a disk map can't: what would I lose if this drive died?
3. **LAB-9, Browse what isn't here.** The scan cache already holds most of what it needs.
4. **LAB-10, Same folder, other machine.** A small change to the path bar that makes several computers feel like one.
5. **LAB-16, Odd one out.** Cheap to try, and useful on any folder of similar files.

## Change files without fear

### LAB-1 Draft mode
Turn on Draft and the window becomes a sketch. Move, rename, delete and make folders as usual, and nothing on disk changes. Changed items are marked, the sidebar shows what each drive would have free, and a list shows every step. **Apply** runs it all as one job that you can undo. **Discard** forgets it. A draft can stay open for days.
- **Stands on:** the operation journal, conflict checks and undo in `xx-ops`.
- **Try first (M):** drafts of move, rename and trash within one drive, shown in List view only.
- **The hard part:** the disk changes under a draft. Apply has to check every item again, as Disk Usage already does before it deletes.
- **Drop it if:** people apply after every two or three steps. Then it is only undo with extra work.
- **Status (2026-12-16):** the first try is built: Start or Stop Draft in the command palette and the Mac's File menu. What it does and what it found are in `spikes/draft-mode/RESULTS.md`.

### LAB-2 Finish the pattern
Rename two files by hand, or drag three into folders, and xxplorer works out the rule: "Rename the other 46 the same way?" It shows the result as a draft. The rule comes from your examples and is worked out on the spot, with no AI and no pattern language to learn.
- **Stands on:** batch rename and its tokens, `xx-meta` for dates and tags, LAB-1 for the preview.
- **Try first (M):** renames only. Find the shortest rule that explains both examples, using parts of the name, counters and dates.
- **Drop it if:** two examples are usually ambiguous, so the first suggestion is wrong more often than right on real folders.

### LAB-3 Say it, then check it
Type "put these invoices in folders by year and company" and get a draft, not an action. A small model on this computer proposes the steps, you see them as marked files, and only Apply changes anything. It is off by default, and nothing leaves the machine.
- **Stands on:** LAB-1, which makes a wrong answer harmless; the command palette as the place to type.
- **Try first (M):** the model may only produce a list of moves and renames for the files selected. Score it on 30 written requests.
- **Drop it if:** fewer than about 8 in 10 drafts are right without edits, or a good enough model needs more memory than a laptop can spare.

## See what you couldn't see

### LAB-4 One map of every machine
One treemap with each of your computers as a tile, and their drives, folders and files inside. Zoom from "all my storage" down to a file on a server in the next room.
- **Stands on:** `xdu HOST:PATH`, which already scans another machine over ssh; `hosts.toml`; Disk Usage's map and its import of saved scans.
- **Try first (S):** scan two machines with `xdu -o`, join the files under one root, and open the result in `xxdu`. This needs no new interface.
- **Drop it if:** the joined map answers nothing that two separate maps don't.
- **Status (2026-12-16):** the first try worked: freya and the Mac as one map of 2.7 TB in 95.8 M items, through `spikes/lab4-one-map/join.py`. Its findings are in `RESULTS.md` there.

### LAB-5 Only copy
A new colouring for the map: grey for files that exist somewhere else too, bright for files with **no other copy** on any machine or drive you own. Select a drive to see what you'd lose if it died tonight, with its size, and send that set to a backup.
- **Stands on:** LAB-4's scans. `xsum` compares trees on two machines by content.
- **Try first (M):** match by size and name across two scans, then hash only the candidates. Print the total before drawing anything.
- **The hard part:** it must never call a file safe when it isn't. "Same name and size" has to look different from "same content, checked".
- **Drop it if:** hashing the candidates takes so long that nobody would run it twice.

### LAB-6 The film of your disk
Drag a slider and watch the map change over months: a game library swells, a project's build folder comes and goes. From the same history: "raid6 will be full in about five weeks, mostly because of `video/`." It extends "What grew?" ([research 8](docs/research.md#space-and-cleanup)) from comparing two scans to a whole history.
- **Stands on:** the treemap and its zoom animation. The scan cache keeps only the last scan of each folder, so a history is new.
- **Try first (M):** after each scan, keep the sizes of the largest 2,000 folders. Draw 30 made-up days and see if it reads.
- **Drop it if:** tiles jump around between days. A treemap's layout isn't stable by nature, and the film is useless without that.

### LAB-7 Watch it happen
The map lights up where files are being written right now. The disk is busy and you don't know why: open the map, see a glow in `~/.cache/…`, and zoom in.
- **Stands on:** `xx-watch`, and the glow that new items already get (UI-25).
- **Try first (S):** on the Mac, where one FSEvents stream covers a whole drive. On Linux, watch only the folders now visible on the map, since watching everything needs root.
- **Drop it if:** background noise lights up the whole map all the time.

### LAB-8 Zoom all the way in
One continuous zoom from the drive to the folder to the file and into its contents: the pages of a PDF, the frames of a film, the files in a zip. Nothing opens and nothing switches. You keep scrolling in.
- **Stands on:** Disk Usage's zoom, the archive reader, and the thumbnail and preview code.
- **Try first (M):** one path only. Photos and films on the map show their thumbnail once their tile is large enough, and a film then spreads into a strip of frames.
- **Drop it if:** it can't hold 60 frames a second, or it's a delight once and never used again.

## Make distance disappear

### LAB-9 Browse what isn't here
Unplug a USB drive, or switch a server off, and its folders stay in the sidebar, dimmed. You can still browse, search and see thumbnails. Open a file and it says "This is on the blue Samsung drive, last seen on 3 November." Copies you queue to it start when it comes back.
- **Stands on:** the scan cache, which keeps the full tree of every drive you've scanned with Disk Usage; the thumbnail cache; the dimmed look hidden items have, and the badge on cloud files that aren't downloaded.
- **Try first (M):** one removable drive, read only, browsed from its last scan.
- **The hard part:** an old listing must always look old.
- **Drop it if:** scans are too stale to trust, and scanning on every plug-in is too slow.

### LAB-10 Same folder, other machine
The path bar starts with the computer's name. Click it, pick another, and you're in the same folder over there. A badge shows how that copy differs: "3 newer, 12 missing". Turn on **Overlay** to see both at once, with files that exist only over there as ghosts that you click to fetch.
- **Stands on:** `xs://` folders (Linux only so far, see MAC-N5) and `hosts.toml`; split view. It's a lighter companion to Compare and sync ([research 16](docs/research.md#moving-data)).
- **Try first (S):** the menu alone, for folders at the same path under home. Add the badge once the menu proves useful.
- **Drop it if:** your machines rarely share a layout, so most jumps end in "not found".

### LAB-11 Do the work where the files are
In a remote folder, work that reads every byte should run on that machine: checksums, disk usage, search, extracting, converting. A copy from one folder to another on the same server shouldn't pass through your laptop. The job card says "Running on apollo".
- **Stands on:** `xs-browse` sessions, `xsum` and `xdu` on the other machine, and the job cards.
- **Try first (S):** checksums in Properties for `xs://` files. Time it against reading the file over the network.
- **Drop it if:** keeping matching tools on every machine is more trouble than the wait. Falling back to the slow way must be automatic.

### LAB-12 One clipboard for every computer
Copy files on the Linux desktop and paste them on the Mac. The paste fetches them straight from the first machine, with a normal progress card. Nothing is uploaded anywhere.
- **Stands on:** `xsend`, which already pairs machines and sends files, folders and a Wayland clipboard.
- **Try first (M):** an explicit "Paste from freya" in the menu that asks the other xxplorer what it has copied. Leave the automatic version for later.
- **Drop it if:** it can't be made obvious which computer a paste comes from.
- **Status (2026-12-16):** the first try is built: "Paste from Another Computer…" in the folder menu asks the other xxplorer over ssh (`xxplorer --copied`) and copies over SFTP. Its findings are in `spikes/lab12-paste-from/RESULTS.md`.

### LAB-13 Computers as places
My Computer gets a card for each machine: free space, load, temperature, what it's working on, and whether it's awake. Drop files on a card to send them. Open its folders, a terminal, or its screen from the same card.
- **Stands on:** the host readings in `x-hosts` that `xtop` uses, the `xq` queue, and `xv` for the screen.
- **Try first (M):** cards that only show status, for two machines, refreshed while the page is open.
- **Drop it if:** it turns into a second `xtop`. The card is for reaching files, not for monitoring.

### LAB-14 Lend a folder
Right-click a folder, choose **Lend**, and send someone the code. It opens in their xxplorer as a place, for an hour or a week, read-only or as a drop box. When the time is up it's gone. Unlike the LAN link in [research 18](docs/research.md#moving-data), it works across the internet and needs no account or open port.
- **Stands on:** the peer-to-peer connections in `x-link`, which go through a relay when there is no direct path, and `xs-browse`, whose protocol only reads. Which relay to use is an open question.
- **Try first (M):** between two of your own machines on different networks, read-only.
- **The hard part:** safety. A borrower must not get out of the folder, through a link or any other way. It needs a security review before anyone else uses it.
- **Drop it if:** that review finds the read side can't be confined.

## Files that know things

### LAB-15 Family tree
Every file can tell its story: downloaded from this site, extracted from that zip, converted to this MP4, copied to two other places. Select a file to see its tree. When the original changes, the files made from it say so and offer to be made again. Research 2 finds where a file went. This shows what it came from.
- **Stands on:** the Extract, Convert and copy jobs, which know the source and the result at the moment they finish; the download address that browsers store with a file.
- **Try first (M):** record "made from" for Convert and Extract only, and show one line in the preview pane.
- **Drop it if:** links break as soon as files are moved by other programs, and most trees end up with one entry.

### LAB-16 Odd one out
Open a season of a show, and the file that isn't like the others is marked: the only one without subtitles, the only one in SDR, the one that runs four minutes short, the missing episode 7. It works on any folder of similar files: one photo in another colour space, one scan at half the resolution, one gap in the invoice numbers.
- **Stands on:** the media columns from `xx-meta`.
- **Try first (S):** for a selection, list every property that at least 80% of the files share, and the files that break it. Add number gaps in names.
- **Drop it if:** real folders are so mixed that everything is odd.

### LAB-17 Compare anything
Select two files and press one key. Two films play in step with a line you drag between them. Two photos overlay with a wipe. Two PDFs show the pages that differ, and two zips show the files that differ. You never choose a tool, because the files decide.
- **Stands on:** the before-and-after view in Convert, the previews, and the archive reader.
- **Try first (M):** two images, then one frame of two films at the same time, reusing Convert's view.
- **Drop it if:** films can't be kept in step to the frame. A comparison that's one frame off misleads.

### LAB-18 Columns you invent
Add a column by writing a formula: `size / duration` to find wasteful encodes, `width * height / 1e6` for megapixels, `days(today - modified)` for age. Sort, group and colour by it, or use it as the area in the map.
- **Stands on:** the media columns, sorting and grouping, and Disk Usage's map.
- **Try first (S):** one numeric column defined in `config.toml`, with a fixed list of fields.
- **Drop it if:** after a month the only formula in use is bitrate. Then add a Bitrate column instead.

### LAB-19 A folder as a desk
A view where you put things where you want them: spread files on a surface you can zoom, group them in piles, draw a box around some and write a note beside it. For a trip, a house purchase, a video project. The files stay ordinary files in an ordinary folder.
- **Stands on:** Icon view and its thumbnails. The layout would sit in a small file in the folder, so it travels with it.
- **Try first (M):** free positions and text notes for one folder, with no drawing.
- **Drop it if:** new files keep landing in a heap that nobody sorts.

## Rules for every experiment

- It is off by default and marked experimental in Settings.
- It follows the plan's safety rules: no data loss, nothing deleted without a way back or a question first, and file names kept as bytes.
- It sends nothing to anyone but the machines you chose.
- The experiment ends with a short `spikes/<name>/RESULTS.md`, as AGENTS.md asks, whichever way it goes.

## Questions for the owner

| Question | Suggestion |
|---|---|
| May experiments be built before the daily-driver gate in backlog.md is passed? | Only the S-sized ones |
| May LAB-4, LAB-5 and LAB-13 read all your machines without asking each time? | Yes, for machines listed in `hosts.toml`, with a switch for each |
| Is a local AI model acceptable at all (LAB-3)? | Decide after LAB-1 exists; it's worth nothing without it |
