//! Changing a few bytes of files people keep, such as a song's tags (V10).
//!
//! The change is made to a private copy, which then swaps places with the file in one step, so
//! the file is always whole under its name. The bytes that differ are kept beside the Undo
//! journal, and Undo builds the old file from them and the new one: a changed album leaves
//! nothing in the Trash.

use std::io::{Read, Seek, SeekFrom};

use super::*;
use crate::tree::{self, CopyHooks, Dropped};

const ITEM: &str = "item";
/// Kept apart from the rest: old MP3 files end with a second, 128-byte tag, which would
/// otherwise make everything between the two count as different.
const TAIL: u64 = 128;
const BLOCK: usize = 128 << 10;

/// Several files changed as one Undo step. The journal is locked while this lives.
pub struct EditBatch {
    held: Held,
}

/// Both stamps are recorded before the new file gets its name, as with a conversion.
#[derive(Serialize, Deserialize)]
pub(crate) struct EditInverse {
    pub(super) original: EntryRef,
    staged: Stamp,
    published: Option<Stamp>,
    patch: Patch,
}

/// Old and new are `head | middle | shared | tail`. `head` and `shared` are the same in both;
/// the old middle and tail are kept in a file beside the journal.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Patch {
    head: u64,
    middle: u64,
    shared: u64,
    tail: u64,
    old: [u8; 32],
    new: [u8; 32],
}

fn kept_bytes(journal: &Path, index: usize) -> PathBuf {
    journal.with_extension(format!("{index}.old-bytes"))
}

impl EditBatch {
    pub(super) fn new(held: Held) -> Self {
        Self { held }
    }

    /// The Undo step, once at least one file has changed.
    pub fn journal(&self) -> Option<&Path> {
        (!self.held.batch.items.is_empty()).then_some(self.held.path.as_path())
    }

    /// Let `change` edit a copy of `path`, then put the copy in its place. Nothing happens to
    /// the file if `change` fails or leaves everything as it was, which returns `false`.
    /// `keep_date` leaves the modification date as it was.
    pub fn edit(
        &mut self,
        path: &Path,
        keep_date: bool,
        change: impl FnOnce(&mut File) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        xx_core::shares::refuse_writes(path)?;
        ensure!(
            !xx_core::cloud::online_only(path),
            "It is online only. Download it first"
        );
        let parent = PinnedDir::resolve(path.parent().context("Missing parent folder")?)?;
        let name = path.file_name().context("Missing file name")?;
        let dir = parent.open()?;
        crate::locked::refuse_folder(&dir, &parent.path.0)?;
        let original = dir.stamp(name)?.context("It is no longer there")?;
        ensure!(original.kind == Kind::Regular, "It isn't a regular file");
        let meta = dir.entry_metadata(name)?;
        ensure!(meta.mode() & 0o200 != 0, "It is read-only");
        ensure!(
            meta.nlink() == 1,
            "It has other hard links, which would keep the old contents"
        );
        #[cfg(target_os = "macos")]
        ensure!(
            !crate::native::is_sealed(&dir.open_metadata(name)?)?,
            "It is locked"
        );

        let mut stage = Stage::new(&parent, &dir)?;
        stage.copy_in(&dir, name, original)?;
        let mut file = stage.open()?;
        change(&mut file)?;
        if keep_date {
            set_modified(&file, original)?;
        }
        let mut old = dir.open_file(name)?;
        ensure!(
            Stamp::of(&old.metadata()?)? == original,
            "It changed meanwhile"
        );
        let Some(patch) = Patch::between(&mut old, &mut file)? else {
            return Ok(false);
        };
        file.sync_all()?;
        stage.dir.sync()?;

        // What Undo needs reaches the disk before the file changes.
        let index = self.held.batch.items.len();
        let kept = kept_bytes(&self.held.path, index);
        let written = patch.keep(&mut old, &mut file, &kept);
        if let Err(error) = written {
            let _ = fs::remove_file(&kept);
            return Err(error).context("Keeping the old contents for Undo");
        }
        let staged = Stamp::of(&file.metadata()?)?;
        self.held.batch.items.push(UndoItem {
            inverse: Inverse::Edited(Box::new(EditInverse {
                original: EntryRef::new(parent.clone(), name, original),
                staged,
                published: None,
                patch,
            })),
            started: false,
            done: false,
            restored: None,
        });
        let swapped = self.held.commit().and_then(|()| {
            crash(crate::quirks::CRASH_BEFORE_SWAP)?;
            let published = stage.swap(&dir, name, original, staged)?;
            crash(crate::quirks::CRASH_AFTER_SWAP)?;
            Ok(published)
        });
        match swapped {
            Ok(published) => {
                let Inverse::Edited(inverse) = &mut self.held.batch.items[index].inverse else {
                    unreachable!()
                };
                inverse.published = Some(published);
                self.held.commit()?;
                Ok(true)
            }
            Err(error) => {
                // Unless the new file is there after all, there is nothing to undo.
                let there = dir.stamp(name).ok().flatten();
                if !crashed(&error) && !there.is_some_and(|now| staged.matches_after_rename(now)) {
                    self.held.batch.items.pop();
                    if self.held.commit().is_ok() {
                        let _ = fs::remove_file(&kept);
                    }
                }
                Err(error)
            }
        }
    }
}

impl Drop for EditBatch {
    /// A batch that changed nothing leaves nothing behind.
    fn drop(&mut self) {
        if self.held.batch.items.is_empty() {
            let _ = fs::remove_file(&self.held.path);
            let _ = fs::remove_file(self.held.path.with_extension("lock"));
        }
    }
}

impl EditInverse {
    pub(super) fn undo(
        &self,
        journal: &Path,
        index: usize,
        aliases: &StampAliases,
    ) -> anyhow::Result<Option<Stamp>> {
        let path = self.original.path();
        xx_core::shares::refuse_writes(&path)?;
        let dir = self.original.parent.open()?;
        let name = component(&self.original.name.0)?;
        let changed = || format!("“{}” changed since. It was left as it is", path.display());
        let current = dir.stamp(name)?.with_context(changed)?;
        // The program died before the new file got its name.
        if self.published.is_none() && self.original.stamp.matches_after_rename(current) {
            return Ok(Some(current));
        }
        let expected = self
            .published
            .map_or(self.staged, |stamp| aliases.resolve(stamp));
        let kept = kept_bytes(journal, index);
        if !expected.matches_after_rename(current) {
            // Undo put it back and died before saying so.
            ensure!(
                current.kind == Kind::Regular
                    && current.len == self.original.stamp.len
                    && hash(&mut dir.open_file(name)?)? == self.patch.old,
                changed()
            );
            return Ok(Some(current));
        }

        let mut stage = Stage::new(&self.original.parent, &dir)?;
        stage.copy_in(&dir, name, current)?;
        let mut file = stage.open()?;
        let mut new = dir.open_file(name)?;
        ensure!(hash(&mut new)? == self.patch.new, changed());
        let mut kept_file = File::open(&kept).context("The old contents are missing")?;
        file.set_len(0)?;
        file.rewind()?;
        self.patch.rebuild(&mut new, &mut kept_file, &mut file)?;
        ensure!(
            hash(&mut file)? == self.patch.old,
            "The old contents couldn't be put together. Nothing was changed"
        );
        set_modified(&file, self.original.stamp)?;
        file.sync_all()?;
        stage.dir.sync()?;
        let staged = Stamp::of(&file.metadata()?)?;
        let restored = stage.swap(&dir, name, current, staged)?;
        crash(crate::quirks::CRASH_AFTER_SWAP)?;
        Ok(Some(restored))
    }

    /// The kept bytes are of no more use once Undo is recorded.
    pub(super) fn forget(journal: &Path, index: usize) {
        let _ = fs::remove_file(kept_bytes(journal, index));
    }
}

impl Patch {
    /// `None` if the two are the same.
    fn between(old: &mut File, new: &mut File) -> anyhow::Result<Option<Self>> {
        let (old_len, new_len) = (old.metadata()?.len(), new.metadata()?.len());
        ensure!(new_len > 0, "The changed file is empty");
        let (old_hash, new_hash) = (hash(old)?, hash(new)?);
        if old_hash == new_hash {
            return Ok(None);
        }
        let tail = TAIL.min(old_len).min(new_len);
        let (old_rest, new_rest) = (old_len - tail, new_len - tail);
        let most = old_rest.min(new_rest);
        let head = same_from_start(old, new, most)?;
        let shared = same_from_end(old, old_rest, new, new_rest, most - head)?;
        Ok(Some(Self {
            head,
            middle: old_rest - head - shared,
            shared,
            tail,
            old: old_hash,
            new: new_hash,
        }))
    }

    /// Write the old middle and tail to `kept`, and check that they bring the old file back.
    fn keep(&self, old: &mut File, new: &mut File, kept: &Path) -> anyhow::Result<()> {
        let mut out = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(kept)?;
        old.seek(SeekFrom::Start(self.head))?;
        copy_exactly(old, &mut out, self.middle)?;
        old.seek(SeekFrom::Current(i64::try_from(self.shared)?))?;
        copy_exactly(old, &mut out, self.tail)?;
        out.sync_all()?;
        File::open(kept.parent().context("Missing Undo folder")?)?.sync_all()?;
        out.rewind()?;
        let mut check = blake3::Hasher::new();
        self.rebuild(new, &mut out, &mut check)?;
        ensure!(
            *check.finalize().as_bytes() == self.old,
            "The file changed while it was read"
        );
        Ok(())
    }

    fn rebuild(&self, new: &mut File, kept: &mut File, out: &mut impl Write) -> anyhow::Result<()> {
        let end = new.metadata()?.len();
        let shared = end
            .checked_sub(self.tail + self.shared)
            .context("The file is shorter than it was")?;
        new.rewind()?;
        copy_exactly(new, out, self.head)?;
        copy_exactly(kept, out, self.middle)?;
        new.seek(SeekFrom::Start(shared))?;
        copy_exactly(new, out, self.shared)?;
        copy_exactly(kept, out, self.tail)
    }
}

/// A private folder next to the file, on the same disk.
struct Stage {
    /// `None` once it holds something that must not go with it.
    folder: Option<tempfile::TempDir>,
    dir: Dir,
}

impl Stage {
    fn new(parent: &PinnedDir, dir: &Dir) -> anyhow::Result<Self> {
        let folder = tempfile::Builder::new()
            .prefix(".xxpart-edit-")
            .tempdir_in(&parent.path.0)?;
        let name = folder.path().file_name().context("Missing stage")?;
        Ok(Self {
            dir: dir.open(name)?,
            folder: Some(folder),
        })
    }

    /// The copy keeps everything else the file has: dates, tags, permissions, access list.
    fn copy_in(&self, from: &Dir, name: &OsStr, expected: Stamp) -> anyhow::Result<()> {
        let mut dropped = Dropped::default();
        tree::copy_resume(
            from,
            name,
            &self.dir,
            OsStr::new(ITEM),
            expected,
            &mut CopyHooks {
                before: &Default::default(),
                progress: &mut |_| Ok(()),
                entering: &mut |_, _| {},
                save: &mut |_| Ok(()),
                dropped: &mut dropped,
                resumed: false,
                #[cfg(target_os = "macos")]
                plain: false,
                #[cfg(target_os = "macos")]
                outside: Some(crate::native::Outside::of(&from.open_metadata(name)?)?),
            },
        )?;
        let (before, after) = (
            from.entry_metadata(name)?,
            self.dir.entry_metadata(OsStr::new(ITEM))?,
        );
        ensure!(
            before.uid() == after.uid(),
            "It belongs to someone else, and changing it would make it yours"
        );
        Ok(())
    }

    fn open(&self) -> anyhow::Result<File> {
        Ok(rustix::fs::openat(
            self.dir.as_file(),
            ITEM,
            OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?
        .into())
    }

    /// Put the staged file in the place of `name`, which must still be `expected`.
    ///
    /// The two change places in one step, so a file saved there a moment ago is seen and put
    /// back. Shares have no such step: there the new file replaces the old one right after the
    /// check.
    fn swap(
        &mut self,
        dir: &Dir,
        name: &OsStr,
        expected: Stamp,
        staged: Stamp,
    ) -> anyhow::Result<Stamp> {
        let item = OsStr::new(ITEM);
        ensure!(
            dir.stamp(name)? == Some(expected),
            "It changed meanwhile. It was left as it is"
        );
        #[cfg(test)]
        tests::race();
        match self.dir.exchange(item, dir, name) {
            Ok(()) => {
                let out = self.dir.stamp(item)?;
                if !out.is_some_and(|out| expected.matches_after_rename(out)) {
                    if let Err(error) = self.dir.exchange(item, dir, name) {
                        let kept = self.folder.take().map(tempfile::TempDir::keep);
                        return Err(error).with_context(|| {
                            format!("It changed meanwhile. The other version is in {kept:?}")
                        });
                    }
                    dir.sync()?;
                    anyhow::bail!("It changed meanwhile. It was left as it is");
                }
            }
            Err(error)
                if error
                    .raw_os_error()
                    .map(rustix::io::Errno::from_raw_os_error)
                    .is_some_and(tree::rename_flags_unsupported) =>
            {
                rustix::fs::renameat(self.dir.as_file(), item, dir.as_file(), name)?;
            }
            Err(error) => return Err(error.into()),
        }
        dir.sync()?;
        self.dir.sync()?;
        dir.stamp(name)?
            .filter(|now| staged.matches_after_rename(*now))
            .context("It changed right after it was saved")
    }
}

fn set_modified(file: &File, like: Stamp) -> anyhow::Result<()> {
    let when = like.modified_time().context("Its date can't be kept")?;
    file.set_times(fs::FileTimes::new().set_modified(when))?;
    Ok(())
}

fn hash(file: &mut File) -> anyhow::Result<[u8; 32]> {
    file.rewind()?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(
        &mut std::io::BufReader::with_capacity(BLOCK, file),
        &mut hasher,
    )?;
    Ok(*hasher.finalize().as_bytes())
}

fn copy_exactly(from: &mut File, to: &mut impl Write, len: u64) -> anyhow::Result<()> {
    ensure!(
        std::io::copy(&mut from.take(len), to)? == len,
        "The file ended early"
    );
    Ok(())
}

fn same_from_start(a: &mut File, b: &mut File, most: u64) -> anyhow::Result<u64> {
    a.rewind()?;
    b.rewind()?;
    let (mut left, mut right) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut same = 0;
    while same < most {
        let want = usize::try_from(most - same).unwrap_or(BLOCK).min(BLOCK);
        a.read_exact(&mut left[..want])?;
        b.read_exact(&mut right[..want])?;
        let equal = (left[..want].iter().zip(&right[..want]))
            .take_while(|(x, y)| x == y)
            .count();
        same += equal as u64;
        if equal < want {
            break;
        }
    }
    Ok(same)
}

fn same_from_end(
    a: &mut File,
    a_end: u64,
    b: &mut File,
    b_end: u64,
    most: u64,
) -> anyhow::Result<u64> {
    let (mut left, mut right) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut same = 0;
    while same < most {
        let want = usize::try_from(most - same).unwrap_or(BLOCK).min(BLOCK);
        a.seek(SeekFrom::Start(a_end - same - want as u64))?;
        b.seek(SeekFrom::Start(b_end - same - want as u64))?;
        a.read_exact(&mut left[..want])?;
        b.read_exact(&mut right[..want])?;
        let equal = (left[..want].iter().rev())
            .zip(right[..want].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        same += equal as u64;
        if equal < want {
            break;
        }
    }
    Ok(same)
}

/// Stop as if the program had died here, in tests.
fn crash(point: u32) -> anyhow::Result<()> {
    if crate::quirks::take(point) {
        return Err(crate::quirks::crashed().into());
    }
    Ok(())
}

fn crashed(error: &anyhow::Error) -> bool {
    cfg!(test)
        && (error.downcast_ref::<std::io::Error>())
            .is_some_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
}

#[cfg(test)]
mod tests;
