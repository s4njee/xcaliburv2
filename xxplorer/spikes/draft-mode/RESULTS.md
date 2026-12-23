# Experiment LAB-1: Draft mode — results

backlog-experimental.md LAB-1, built 2026-12-16. It covers the "try first" scope: moves, renames,
trash and new folders on one drive, marked in List view, applied in order or discarded.

**Verdict so far: it works and is safe, but it isn't yet the "one job you can undo" the entry
promised.** Apply runs every step as its own operation, so Undo afterwards takes back one step at
a time. Whether drafting is worth keeping is the entry's own test: do people make many changes
before they apply? Only use can answer that. Nothing here has been seen on screen yet.

## What was built

- **Model (`xx-core::draft`).** A draft is an ordered list of steps:
  - New folder;
  - Put (a move, a rename, or both);
  - Trash.

  Each step names a real item by its path on disk, or a new folder by its id. Replaying the steps
  gives an overlay that answers two questions:
  - Where is this real item in the draft?
  - What really is this drafted path?

  A drafted folder is listed from the real folder, minus what left it and plus what came in.
  Each item gets a mark: renamed, moved from another folder, new, or going to the Trash. Items
  going to the Trash stay listed, dimmed.

  The draft refuses a step before it is taken, all or nothing, when:
  - the name is taken;
  - the item is missing;
  - a folder would go into itself;
  - the move would cross to another drive;
  - the item is already going to the Trash;
  - the name is bad.

  The draft is saved as JSON, with names as bytes. Its tests: 7.
- **Apply (`xx-ops::draft`).** The steps run in order through the existing operations:
  - `make_folder` for a new folder;
  - `Job::rename` for a move or rename (with a target folder, it moves too);
  - `UndoHistory::trash` for trash.

  Each step therefore keeps its journal, its conflict checks and its own Undo. Before a step
  runs, its item must still have the device and inode it had when drafted; a file put in its
  place stops the Apply there. After each step, the rest of the draft is rewritten against the
  disk as it now is, and saved. So an Apply stopped by an error, a crash or Quit leaves exactly
  the steps still to do, and it carries on from there.

  Its tests: 4. One checks that a name taken since the draft is never overwritten.
- **App (`xx-ui::drafts`, `shell/draft.rs`).** One draft for the whole app, in
  `~/.local/state/xxplorer/draft.json`. A draft left with changes is on again at the next start.
  - "Start or stop a draft (experimental)" is in the command palette and the Mac's File menu.
  - While the draft is on, these go into it: Move to Trash, rename (inline, the dialog, batch
    rename), New Folder, New Folder with Selection, cut and paste, moves by drag and drop, and the
    drop menu's Move here.
  - Ctrl+Z takes back the draft's last step.
  - Copy, link, alias, Duplicate, a new file, Delete for good and Redo wait. The status bar says
    "… waits for the draft: apply or discard it first".
  - A bar over the folder says how many changes there are, and offers Show changes (the steps in
    words), Discard and Apply. During Apply it shows "Applying the draft… 2 of 6".
  - Opening a drafted file opens it from where it really is.

  Its tests: 1 pane test. It checks that rename, trash and move land in the draft, that the marks
  are right, that the disk is untouched, that Ctrl+Z works, and that Discard shows the disk again.

## Findings

1. **Undo after Apply is per step.** `UndoHistory` takes back its newest journal, and a draft's
   steps are separate journals: `make_folder` batches, rename jobs and trash batches. Undoing the
   draft as one would need a group record in `xx-ops`, listing the step journals, that Undo walks
   newest first and stops at the first that no longer matches. This is the main piece of work
   before Draft can be what the entry describes.
2. **The disk changing under a draft is handled at Apply.** The listing is drafted again whenever
   the watcher reports a change in the real folder. An item gone or replaced since it was drafted
   stops Apply at its step, and the rest stays in the draft. A name taken since then shows up as
   the job's own conflict, and nothing is overwritten.
3. **Paths in a draft are drafted paths.** Every edit, selection and navigation works on them,
   which keeps the code small. The edges must turn them back into real paths, and only opening a
   file does so far. Not yet done:
   - other jobs (compress, convert, extract, send to) work on whatever is really at the path, so
     an item renamed in the draft makes them fail;
   - thumbnails of moved or renamed items aren't drawn (their kind's icon shows);
   - Columns view's other columns list the disk;
   - dragging a drafted item to another app gives it a path that doesn't exist yet.
4. **Trash skips the usual questions.** In a draft, trash doesn't ask about locked items (Mac),
   cloud files or the other halves of RAW+JPEG pairs, as Move to Trash does. Apply then fails at
   such an item and stops there, with nothing lost, and the rest stays in the draft.
5. **Moves to another drive are refused.** As planned: they would be a copy, and the copy and the
   delete would have to be one step.

## Not done (from the entry)

- The sidebar's free space per drive in the draft.
- A setting to turn experiments on: Draft is off until started, and its command says
  "experimental".
- A real run on KWin and the Mac. The code is checked by `cargo clippy -D warnings` and by the
  tests above (xx-core 167, xx-ops 64, xx-ui 170 passed).

## What to watch

The entry's test: how many changes a draft has when it is applied. If it is usually 2 or 3,
drop the feature. Nothing records it yet: the draft file is removed once it is applied, so a
line in the log saying how many steps each Apply ran would be the cheapest way to find out.
