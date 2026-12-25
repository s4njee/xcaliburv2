//! Going on after a crash (FEAT-F19). A run that ends keeps the start of the file it was
//! writing, with `--partial` or in a `--partial-dir`. One that is killed, or whose machine
//! stops, cannot: it leaves a temporary file, and ranges of it arrive out of order, so nothing
//! in it says how much of it is whole.
//!
//! So a large file has a note beside it while it is written: which temporary file, whose start
//! it is, and how much of that is there. The next run into the directory keeps what the note
//! vouches for, as the stopped run would have, and sends the rest. The sender compares that
//! start with the source first, so a note that is wrong costs time and never a wrong file.
//!
//! A note counts only for the very file it was made for (its inode), so notes that were copied
//! along with a tree mean nothing. Its writer holds a lock on it, which says that it still runs.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use xs_wire::{Decoder, Encoder};

use crate::protocol::{Options, KEEP_LARGE_DIR};

use super::file::{is_temp_of, keep_partial, partial_path};

/// Notes are named by this and a hash of the temporary file's name.
pub(super) const PREFIX: &[u8] = b".xs-part.";
const MAGIC: &[u8; 8] = b"xspart 1";
/// Where the two lengths are, after the magic: what is written, and what is on the disk.
const WRITTEN_AT: u64 = 8;
const DURABLE_AT: u64 = 16;
/// How much more of a file is written before its note says so. A smaller file has no note.
const STEP: i64 = 8 << 20;
/// How much more before it is also written out to the disk, for a machine that stops.
const DURABLE_STEP: i64 = 64 << 20;

/// This start of the machine, or nothing where it cannot be told. What was written in an
/// earlier one is there only as far as it was written out.
fn boot() -> &'static [u8] {
    static BOOT: OnceLock<Vec<u8>> = OnceLock::new();
    BOOT.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            let mut id = [0u8; 64];
            let mut len = id.len();
            // SAFETY: the name is NUL-terminated, and `len` is the buffer's size.
            let code = unsafe {
                libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), id.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0)
            };
            if code == 0 {
                id[..len.min(id.len())].to_vec()
            } else {
                Vec::new()
            }
        }
        #[cfg(not(target_os = "macos"))]
        fs::read("/proc/sys/kernel/random/boot_id").unwrap_or_default()
    })
}

/// Take the note's lock without waiting: held by its writer for as long as that runs.
fn lock(file: &File) -> bool {
    // SAFETY: a plain call on a descriptor held open.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// fsync, on macOS too, where `File::sync_all` also empties the drive's cache and takes far
/// longer. What a drive then loses, the comparison with the source finds.
fn sync(file: &File) -> io::Result<()> {
    // SAFETY: a plain call on a descriptor held open.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The note for temporary file `temp` of a file in `dir`.
pub(super) fn note_path(dir: &Path, temp: &Path) -> PathBuf {
    let name = temp.file_name().unwrap_or_default().as_bytes();
    dir.join(format!("{}{:016x}", String::from_utf8_lossy(PREFIX), crate::ffi::xxh3_64(name)))
}

struct Note {
    file: Arc<File>,
    data: Arc<File>,
    /// The length last asked to be written out, and whether that still runs.
    durable: i64,
    syncing: Arc<AtomicBool>,
}

impl Note {
    /// Have the first `length` bytes on the disk and say so, beside the copy, which does not
    /// wait for the disk.
    fn write_out(&mut self, length: i64) {
        if self.syncing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.durable = length;
        let (file, data, syncing) = (self.file.clone(), self.data.clone(), self.syncing.clone());
        let started = std::thread::Builder::new().name("xs-durable".into()).spawn(move || {
            let _ = sync(&data).and_then(|()| file.write_all_at(&length.to_le_bytes(), DURABLE_AT)).and_then(|()| sync(&file));
            syncing.store(false, Ordering::Release);
        });
        if started.is_err() {
            self.syncing.store(false, Ordering::Release);
        }
    }
}

/// The note of one file being written: made once enough of it is there, gone with this.
pub(super) struct Notes {
    path: PathBuf,
    note: Option<Note>,
    /// The length last noted.
    written: i64,
    /// It could not be made, or is over: the copy goes on without.
    off: bool,
}

impl Notes {
    /// For a file to be kept with `--partial`, whose first `prefix` bytes an earlier run sent.
    pub(super) fn new(path: PathBuf, prefix: i64) -> Self {
        Notes { path, note: None, written: prefix.max(0), off: false }
    }

    pub(super) fn off() -> Self {
        Notes { path: PathBuf::new(), note: None, written: 0, off: true }
    }

    /// The first `length` bytes of `temp`, open as `data`, are written.
    pub(super) fn update(&mut self, length: i64, temp: &Path, data: &File, final_path: &Path) {
        if self.off || length - self.written < STEP {
            return;
        }
        let noted = match &self.note {
            Some(note) => note.file.write_all_at(&length.to_le_bytes(), WRITTEN_AT),
            None => self.start(length, temp, data, final_path),
        };
        if noted.is_err() {
            return self.end();
        }
        self.written = length;
        if let Some(note) = self.note.as_mut().filter(|note| length - note.durable >= DURABLE_STEP) {
            note.write_out(length);
        }
    }

    /// `temp` is what an earlier run kept, `length` bytes: noted at once, as it is nowhere else.
    pub(super) fn adopted(&mut self, length: i64, temp: &Path, data: &File, final_path: &Path) {
        self.written = length - STEP;
        self.update(length, temp, data, final_path);
        if let Some(note) = self.note.as_mut().filter(|note| note.durable == 0) {
            note.write_out(length);
        }
    }

    fn start(&mut self, length: i64, temp: &Path, data: &File, final_path: &Path) -> io::Result<()> {
        let mut text = Encoder::new();
        text.bytes.extend_from_slice(MAGIC);
        text.bytes.extend_from_slice(&length.to_le_bytes());
        text.bytes.extend_from_slice(&0i64.to_le_bytes());
        text.var(data.metadata()?.ino()).str(boot());
        text.str(temp.file_name().unwrap_or_default().as_bytes()).str(final_path.file_name().unwrap_or_default().as_bytes());
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.path)?;
        let data = data.try_clone().map(Arc::new);
        // Without locks, another run could take a file that is still being written.
        let ready =
            if lock(&file) { file.write_all_at(&text.bytes, 0).and(data) } else { Err(io::ErrorKind::Unsupported.into()) };
        match ready {
            Ok(data) => {
                self.note = Some(Note { file: Arc::new(file), data, durable: 0, syncing: Arc::default() });
                Ok(())
            }
            Err(error) => {
                let _ = fs::remove_file(&self.path);
                Err(error)
            }
        }
    }

    /// The temporary file is in place, kept or gone, and its note goes too: before the
    /// directory gets its times.
    pub(super) fn end(&mut self) {
        self.off = true;
        if self.note.take().is_some() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Drop for Notes {
    fn drop(&mut self) {
        self.end();
    }
}

/// What a note says: the temporary file, whose start it is, its inode and how much is there.
struct Left {
    temp: Vec<u8>,
    name: Vec<u8>,
    ino: u64,
    length: i64,
}

fn read(file: &File) -> Option<Left> {
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes).ok()?;
    let length = |at: u64| Some(i64::from_le_bytes(bytes.get(at as usize..at as usize + 8)?.try_into().ok()?));
    let (written, durable) = (length(WRITTEN_AT)?, length(DURABLE_AT)?);
    if !bytes.starts_with(MAGIC) {
        return None;
    }
    let mut d = Decoder::new(&bytes[DURABLE_AT as usize + 8..]);
    let ino = d.var().ok()?;
    let same_boot = d.str().ok().map(|id| !id.is_empty() && id == boot())?;
    let (temp, name) = (d.str().ok()?.to_vec(), d.str().ok()?.to_vec());
    // Names in the directory itself, and none but this program's own temporary ones.
    let plain = !name.is_empty() && !name.contains(&b'/') && name != b"." && name != b"..";
    (plain && is_temp_of(&temp, &name)).then_some(Left { temp, name, ino, length: if same_boot { written } else { durable } })
}

/// What this default keeps (`Options::keeps_large`) goes once it is of no use: `useful` says
/// which names' starts still are. Whether anything went.
pub(super) fn tidy(dir: &Path, useful: impl Fn(&[u8]) -> bool) -> bool {
    let kept = dir.join(OsStr::from_bytes(KEEP_LARGE_DIR));
    let Ok(items) = fs::read_dir(&kept) else { return false };
    let mut changed = false;
    for item in items.flatten() {
        if !useful(item.file_name().as_bytes()) && item.file_type().is_ok_and(|kind| kind.is_file()) {
            changed |= fs::remove_file(item.path()).is_ok();
        }
    }
    // Only when nothing is left in it.
    fs::remove_dir(&kept).is_ok() || changed
}

/// Keep what a run that was killed left in `dir`, as that run would have kept it, given the
/// names there. Whether anything changed.
pub(super) fn recover<'a>(opts: &Options, dir: &Path, names: impl Iterator<Item = &'a Vec<u8>>) -> bool {
    let mut changed = false;
    for name in names {
        let path = dir.join(OsStr::from_bytes(name));
        // For writing too: NFS locks nothing else.
        let opened = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path);
        // Another run still writes there, or this is none of ours to judge.
        let Some(file) = opened.ok().filter(|file| file.metadata().is_ok_and(|note| note.is_file()) && lock(file)) else {
            continue;
        };
        let Some(left) = read(&file) else { continue };
        let temp = opts.temp_dir.as_deref().unwrap_or(dir).join(OsStr::from_bytes(&left.temp));
        changed = true;
        keep(opts, dir, &left, &temp);
        let _ = fs::remove_file(&path);
    }
    changed
}

fn keep(opts: &Options, dir: &Path, left: &Left, temp: &Path) {
    let opened = OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(temp);
    let Ok(file) = opened else { return };
    let Ok(found) = file.metadata() else { return };
    // SAFETY: geteuid has no preconditions.
    if !found.is_file() || found.ino() != left.ino || found.nlink() != 1 || found.uid() != unsafe { libc::geteuid() } {
        return;
    }
    let final_path = dir.join(OsStr::from_bytes(&left.name));
    let length = left.length.min(found.len() as i64);
    let kept_at = partial_path(opts, &final_path);
    let better = match &kept_at {
        // An earlier run may have kept more.
        Some(kept) => fs::symlink_metadata(kept).map_or(true, |kept| kept.is_file() && (kept.len() as i64) < length),
        // --partial alone keeps it under the final name: not over a file that is there, which
        // the run that was killed had left whole.
        None => fs::symlink_metadata(&final_path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
    };
    let kept = better
        && length >= opts.least_kept()
        && file.set_len(length as u64).is_ok()
        && keep_partial(temp, kept_at.as_deref().unwrap_or(&final_path));
    if !kept {
        let _ = fs::remove_file(temp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::file::create_temp;

    /// A file of `size` bytes being written, noted, and left as a killed run leaves it.
    fn killed(dir: &Path, size: usize) -> PathBuf {
        let (temp, file) = create_temp(dir, b"big").unwrap();
        file.write_all_at(&vec![7u8; size], 0).unwrap();
        let mut notes = Notes::new(note_path(dir, &temp), 0);
        notes.update(size as i64 - 5, &temp, &file, &dir.join("big"));
        assert!(notes.note.is_some());
        // Its lock goes with its descriptors, and nothing is cleaned up.
        notes.note = None;
        // Here they may last a moment longer than in a killed run: in the thread that writes the
        // note out, or in a program that another test is just starting.
        let note = File::open(note_path(dir, &temp)).unwrap();
        let free = (0..500).any(|_| {
            lock(&note) || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                false
            }
        });
        assert!(free, "the note is still locked");
        // Closing it is not enough, for the same reason: such a program has this lock too.
        // SAFETY: a plain call on a descriptor held open.
        assert_eq!(unsafe { libc::flock(note.as_raw_fd(), libc::LOCK_UN) }, 0);
        temp
    }

    fn names(dir: &Path) -> Vec<Vec<u8>> {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|item| item.unwrap().file_name().as_bytes().to_vec()).collect();
        names.sort();
        names
    }

    fn run(opts: &Options, dir: &Path) -> bool {
        let names = names(dir);
        recover(opts, dir, names.iter().filter(|name| name.starts_with(PREFIX)))
    }

    fn options(partial_dir: Option<&str>) -> Options {
        Options { partial: true, partial_dir: partial_dir.map(|dir| dir.as_bytes().to_vec()), ..Options::default() }
    }

    const SIZE: usize = 9 << 20;

    #[test]
    fn a_killed_runs_file_is_kept_where_the_run_would_have() {
        for (partial_dir, at) in [(None, "big"), (Some(".p"), ".p/big")] {
            let dir = tempfile::tempdir().unwrap();
            killed(dir.path(), SIZE);
            assert!(run(&options(partial_dir), dir.path()));
            assert_eq!(fs::metadata(dir.path().join(at)).unwrap().len(), SIZE as u64 - 5);
            assert_eq!(names(dir.path()).len(), 1, "{at}");
        }
    }

    #[test]
    fn a_whole_file_and_a_longer_start_stay() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("big"), "whole").unwrap();
        killed(dir.path(), SIZE);
        assert!(run(&options(None), dir.path()));
        assert_eq!(fs::read(dir.path().join("big")).unwrap(), b"whole");
        assert_eq!(names(dir.path()), [b"big"]);

        fs::create_dir(dir.path().join(".p")).unwrap();
        fs::write(dir.path().join(".p/big"), vec![1u8; SIZE]).unwrap();
        killed(dir.path(), SIZE);
        assert!(run(&options(Some(".p")), dir.path()));
        assert_eq!(fs::read(dir.path().join(".p/big")).unwrap()[0], 1);
    }

    #[test]
    fn a_file_still_being_written_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, file) = create_temp(dir.path(), b"big").unwrap();
        file.set_len(SIZE as u64).unwrap();
        let mut notes = Notes::new(note_path(dir.path(), &temp), 0);
        notes.update(SIZE as i64, &temp, &file, &dir.path().join("big"));
        let before = names(dir.path());
        assert!(!run(&options(None), dir.path()));
        assert_eq!(names(dir.path()), before);
        drop(notes);
        assert_eq!(names(dir.path()).len(), 1, "the note goes with its file");
    }

    #[test]
    fn a_note_counts_only_for_its_own_file() {
        // Copied elsewhere, note and file: another inode, and what is there stays as it is.
        let (dir, copy) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        killed(dir.path(), SIZE);
        for name in names(dir.path()) {
            let name = OsStr::from_bytes(&name);
            fs::copy(dir.path().join(name), copy.path().join(name)).unwrap();
        }
        run(&options(None), copy.path());
        assert!(!copy.path().join("big").exists());
        assert_eq!(names(copy.path()).len(), 1);

        // One that names some other file of the user's.
        let mut text = Encoder::new();
        text.bytes.extend_from_slice(MAGIC);
        text.bytes.extend_from_slice(&3i64.to_le_bytes());
        text.bytes.extend_from_slice(&3i64.to_le_bytes());
        let other = copy.path().join("other");
        fs::write(&other, "precious").unwrap();
        text.var(fs::metadata(&other).unwrap().ino()).str(boot()).str(b"other").str(b"big");
        fs::write(copy.path().join(".xs-part.1"), &text.bytes).unwrap();
        assert!(!run(&options(None), copy.path()));
        assert_eq!(fs::read(&other).unwrap(), b"precious");
    }

    #[test]
    fn after_another_start_of_the_machine_only_what_was_written_out_counts() {
        let dir = tempfile::tempdir().unwrap();
        killed(dir.path(), SIZE);
        let note = names(dir.path()).into_iter().find(|name| name.starts_with(PREFIX)).unwrap();
        let note = dir.path().join(OsStr::from_bytes(&note));
        let mut bytes = fs::read(&note).unwrap();
        bytes[DURABLE_AT as usize..][..8].copy_from_slice(&1000i64.to_le_bytes());
        let id = bytes.windows(boot().len()).position(|part| part == boot()).unwrap();
        bytes[id] ^= 1;
        fs::write(&note, bytes).unwrap();
        assert!(run(&options(None), dir.path()));
        assert_eq!(fs::metadata(dir.path().join("big")).unwrap().len(), 1000);
    }
}
