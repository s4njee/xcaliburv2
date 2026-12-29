//! Own the per-process directory for temporary archive member copies. xc owns
//! individual file names and extraction. The outer lock lets us reap crashed
//! processes at app startup, before the first member is opened.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{browse::ArchiveSession, filesystem};
#[cfg(unix)]
use rustix::process::geteuid;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use xc_core::{
    Error,
    browse::{EntryId, NodeId, TempArea, TempMember},
    cancel::{self, CancelToken},
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{create_private_directory, private_directory};

const RUN_LOCK: &str = "run.lock";
pub const DRAG_ENTRIES: u64 = 1_000;
pub const DRAG_BYTES: u64 = 512 * 1024 * 1024;
pub const DRAG_LIMIT: &str = "Drag-out allows up to 1,000 entries and 512 MiB. Use Extract to…";
pub(crate) const TEMP_COPY_LIMIT: &str = "temporary member copy";

pub(crate) fn temp_limit_message(action: &str, bytes: u64) -> String {
    format!(
        "{action} exceeds the {} MiB temporary size limit.",
        bytes >> 20
    )
}

pub(crate) struct DragPlan {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) members: Vec<EntryId>,
}

/// A confined group of copies available to the file manager. Keep it alive
/// after handing off the drag because the receiver may copy asynchronously.
pub struct DragCopy {
    pub paths: Vec<(PathBuf, bool)>,
    _directory: tempfile::TempDir,
    _run: Arc<MemberRun>,
}

pub struct MemberRun {
    area: TempArea,
    directory: PathBuf,
    lock: Option<File>,
}

impl MemberRun {
    pub fn default_root() -> PathBuf {
        #[cfg(windows)]
        return std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(std::env::temp_dir)
            .join("xxtract-temp");

        #[cfg(unix)]
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("xxtract"))
            .unwrap_or_else(|| std::env::temp_dir().join(format!("xxtract-{}", geteuid().as_raw())))
    }

    /// Call on a worker. The app root is private even when the runtime
    /// directory is not set and we have to use the system temporary area.
    pub fn start(root: &Path) -> io::Result<Arc<Self>> {
        #[cfg(windows)]
        if let Some(parent) = root.parent() {
            // Fresh or redirected profiles can supply LOCALAPPDATA before it exists.
            // Only the leaf needs the app's protected owner-only ACL.
            fs::create_dir_all(parent)?;
        }
        match create_private_directory(root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        if !private_directory(root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "xxtract's temporary directory must be private and owned by the current user",
            ));
        }
        let _gate = startup_lock(root)?;
        sweep(root)?;
        let directory = root.join(std::process::id().to_string());
        create_private_directory(&directory)?;
        let lock = match open_lock(&directory.join(RUN_LOCK), LockOpen::New).and_then(|lock| {
            lock.try_lock()?;
            Ok(lock)
        }) {
            Ok(lock) => lock,
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                return Err(error);
            }
        };
        Ok(Arc::new(Self {
            area: TempArea::new(&directory),
            directory,
            lock: Some(lock),
        }))
    }

    pub fn copy(
        self: &Arc<Self>,
        archive: &ArchiveSession,
        entry: EntryId,
        byte_limit: u64,
        token: &CancelToken,
    ) -> xc_core::Result<MemberCopy> {
        let copy = archive.copy_out(entry, &self.area, byte_limit, token)?;
        Ok(MemberCopy {
            copy,
            _run: self.clone(),
        })
    }

    pub fn drag_copy(
        self: &Arc<Self>,
        archive: &ArchiveSession,
        nodes: &HashSet<NodeId>,
        byte_limit: u64,
        token: &CancelToken,
    ) -> xc_core::Result<DragCopy> {
        cancel::scope(token, || {
            cancel::check()?;
            archive.check_identity()?;
            let plan = archive.drag_plan(nodes)?;
            let directory = tempfile::Builder::new()
                .prefix("drag-")
                .tempdir_in(&self.directory)?;
            let entries = plan.members.len() as u64;
            let staged =
                archive.stage_drag(plan.members, directory.path(), byte_limit.min(DRAG_BYTES))?;
            if staged != entries {
                return Err(Error::invalid_request(
                    "The archive's entries changed during drag preparation. Use Extract to…",
                ));
            }
            archive.check_identity()?;
            cancel::check()?;
            let paths = plan
                .paths
                .into_iter()
                .map(|path| {
                    let full = directory.path().join(path);
                    let metadata = fs::symlink_metadata(&full)?;
                    Ok((full, metadata.is_dir()))
                })
                .collect::<io::Result<Vec<_>>>()?;
            Ok(DragCopy {
                paths,
                _directory: directory,
                _run: self.clone(),
            })
        })
    }
}

impl Drop for MemberRun {
    fn drop(&mut self) {
        if let Some(root) = self.directory.parent()
            && let Ok(_gate) = startup_lock(root)
        {
            // Windows may keep a deleted lock entry pending until its handle closes.
            // Hold the startup gate so the next run cannot reuse this directory first.
            drop(self.lock.take());
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

pub struct MemberCopy {
    copy: TempMember,
    _run: Arc<MemberRun>,
}

impl MemberCopy {
    pub fn path(&self) -> &Path {
        self.copy.path()
    }
}

#[cfg(unix)]
fn create_private_directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(unix)]
fn private_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o077 == 0
    })
}

enum LockOpen {
    Existing,
    New,
    CreateIfMissing,
}

fn startup_lock(root: &Path) -> io::Result<File> {
    let gate = open_lock(&root.join("startup.lock"), LockOpen::CreateIfMissing)?;
    gate.lock()?;
    Ok(gate)
}

fn open_lock(path: &Path, mode: LockOpen) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(matches!(mode, LockOpen::CreateIfMissing))
        .create_new(matches!(mode, LockOpen::New));
    let file = filesystem::nofollow(filesystem::private_file(&mut options)).open(path)?;
    filesystem::regular_file(&file)?;
    Ok(file)
}

fn sweep(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)?.flatten() {
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| name.parse::<u32>().is_ok_and(|pid| pid > 0))
        {
            continue;
        }
        let directory = entry.path();
        if !private_directory(&directory) {
            continue;
        }
        let lock = open_lock(&directory.join(RUN_LOCK), LockOpen::Existing);
        match lock {
            Ok(lock) if lock.try_lock().is_ok() => {
                drop(lock);
                let _ = fs::remove_dir_all(&directory);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Interrupted before the lock was created. Only remove an empty directory.
                let _ = fs::remove_dir(&directory);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn startup_reaps_only_inactive_runs_and_drop_removes_own_directory() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("xxtract");
    create_private_directory(&root).unwrap();
    let stale = root.join(u32::MAX.to_string());
    let live = root.join((u32::MAX - 1).to_string());
    for path in [&stale, &live] {
        create_private_directory(path).unwrap();
        open_lock(&path.join(RUN_LOCK), LockOpen::New).unwrap();
        fs::write(path.join("old-copy"), b"temporary").unwrap();
    }
    let active_lock = open_lock(&live.join(RUN_LOCK), LockOpen::Existing).unwrap();
    active_lock.lock().unwrap();
    let external = tempfile::tempdir().unwrap();
    fs::write(external.path().join("untouched"), b"other").unwrap();
    #[cfg(unix)]
    let link = {
        let link = root.join((u32::MAX - 2).to_string());
        std::os::unix::fs::symlink(external.path(), &link).unwrap();
        link
    };

    let run = MemberRun::start(&root).unwrap();
    assert!(!stale.exists());
    assert!(live.join("old-copy").exists());
    assert!(external.path().join("untouched").exists());
    #[cfg(unix)]
    assert!(link.is_symlink());
    let own = run.directory.clone();
    assert!(private_directory(&own));
    drop(run);
    assert!(!own.exists());
}

#[cfg(all(test, windows))]
#[test]
fn fresh_profile_gets_a_private_member_workspace() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path().join("fresh-profile").join("xxtract-temp");
    let run = MemberRun::start(&root).unwrap();
    assert!(private_directory(&root));
    assert!(private_directory(&run.directory));
}

#[cfg(test)]
#[test]
fn cancelled_member_copy_leaves_no_temporary_file() {
    let sandbox = tempfile::tempdir().unwrap();
    let archive = sandbox.path().join("archive.tar");
    let mut tar = tar::Builder::new(File::create(&archive).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_size(4);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, "member.txt", &b"test"[..])
        .unwrap();
    tar.finish().unwrap();
    let session = ArchiveSession::open(&archive).unwrap();
    let id = session
        .node(session.lookup("member.txt").unwrap())
        .unwrap()
        .entry
        .unwrap();
    let run = MemberRun::start(&sandbox.path().join("xxtract")).unwrap();
    let token = CancelToken::new();
    token.cancel();
    let Err(error) = run.copy(&session, id, DRAG_BYTES, &token) else {
        panic!("cancelled copy should not complete");
    };
    assert!(error.is_cancelled());
    assert_eq!(fs::read_dir(&run.directory).unwrap().count(), 1);
}

#[cfg(test)]
#[test]
#[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
fn drag_copy_stages_only_selected_roots_under_the_run_and_keeps_raw_names() {
    use std::ffi::OsStr;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(unix)]
    let raw_name = OsStr::from_bytes(b"raw-\xff.txt");
    #[cfg(windows)]
    let raw_name = OsStr::new("raw-é.txt");
    let sandbox = tempfile::tempdir().unwrap();
    let archive = sandbox.path().join("archive.tar");
    let mut tar = tar::Builder::new(File::create(&archive).unwrap());
    for (name, data) in [
        (OsStr::new("folder/leaf.txt"), b"leaf".as_slice()),
        (raw_name, b"raw"),
        (OsStr::new("not-picked.txt"), b"ignore"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, Path::new(name), data).unwrap();
    }
    tar.finish().unwrap();
    let source = ArchiveSession::open(&archive).unwrap();
    let selected = HashSet::from([
        source.lookup("folder").unwrap(),
        source.lookup("folder/leaf.txt").unwrap(),
        // xc-core shows a non-UTF-8 name in its guessed legacy encoding, so find the entry by
        // its raw bytes rather than by how it is shown.
        source
            .view(
                source.root(),
                &crate::browse::Query::All,
                crate::browse::Sort::default(),
            )
            .unwrap()
            .rows
            .iter()
            .find(|row| {
                row.entry
                    .and_then(|entry| source.raw_member(entry))
                    .is_some_and(|raw| raw.as_os_str() == raw_name)
            })
            .unwrap()
            .id,
    ]);
    let run = MemberRun::start(&sandbox.path().join("xxtract")).unwrap();
    let result = run
        .drag_copy(&source, &selected, DRAG_BYTES, &CancelToken::new())
        .unwrap();
    assert_eq!(result.paths.len(), 2);
    let [(folder, true), (file, false)] = result.paths.as_slice() else {
        panic!("expected one file and one folder");
    };
    assert_eq!(folder.file_name().unwrap(), "folder");
    assert_eq!(fs::read(folder.join("leaf.txt")).unwrap(), b"leaf");
    assert_eq!(file.file_name().unwrap(), raw_name);
    assert_eq!(fs::read(file).unwrap(), b"raw");
    let staging = file.parent().unwrap().to_owned();
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 2);
    drop(result);
    assert!(!staging.exists());

    let token = CancelToken::new();
    token.cancel();
    assert!(
        run.drag_copy(&source, &selected, DRAG_BYTES, &token)
            .err()
            .unwrap()
            .is_cancelled()
    );
    let error = run
        .drag_copy(&source, &selected, 1, &CancelToken::new())
        .err()
        .unwrap();
    assert!(error.to_string().contains("temporary size limit"));
    assert_eq!(fs::read_dir(&run.directory).unwrap().count(), 1);
}

#[cfg(test)]
#[test]
fn temporary_copies_count_hardlink_contents_and_stage_only_selected_aliases() {
    let sandbox = tempfile::tempdir().unwrap();
    let archive = sandbox.path().join("archive.tar");
    let mut tar = tar::Builder::new(File::create(&archive).unwrap());
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Link);
    link.set_mode(0o644);
    link.set_size(0);
    tar.append_link(&mut link, "folder/forward.txt", "hidden/target.txt")
        .unwrap();
    let mut file = tar::Header::new_gnu();
    file.set_mode(0o644);
    file.set_size(4);
    tar.append_data(&mut file, "hidden/target.txt", &b"data"[..])
        .unwrap();
    tar.append_link(&mut link, "folder/backward.txt", "hidden/target.txt")
        .unwrap();
    tar.finish().unwrap();

    let session = ArchiveSession::open(&archive).unwrap();
    let selected = HashSet::from([session.lookup("folder").unwrap()]);
    let alias = session.lookup("folder/backward.txt").unwrap();
    let alias = session.node(alias).unwrap().entry.unwrap();
    let run = MemberRun::start(&sandbox.path().join("xxtract")).unwrap();
    let token = CancelToken::new();

    let error = run.drag_copy(&session, &selected, 7, &token).err().unwrap();
    assert!(error.to_string().contains("temporary size limit"));
    let error = run.copy(&session, alias, 3, &token).err().unwrap();
    assert!(error.to_string().contains("temporary size limit"));
    assert_eq!(fs::read_dir(&run.directory).unwrap().count(), 1);

    let staged = run.drag_copy(&session, &selected, 8, &token).unwrap();
    let [(folder, true)] = staged.paths.as_slice() else {
        panic!("the drag should offer only the selected folder");
    };
    assert_eq!(fs::read(folder.join("forward.txt")).unwrap(), b"data");
    assert_eq!(fs::read(folder.join("backward.txt")).unwrap(), b"data");
    assert!(!folder.parent().unwrap().join("hidden").exists());
    let copy = run.copy(&session, alias, 4, &token).unwrap();
    assert_eq!(fs::read(copy.path()).unwrap(), b"data");
}

#[cfg(test)]
#[test]
fn drag_rejects_a_folder_with_too_many_entries_or_bytes_before_staging() {
    let sandbox = tempfile::tempdir().unwrap();
    let run = MemberRun::start(&sandbox.path().join("xxtract")).unwrap();
    let many = sandbox.path().join("many.tar");
    let mut tar = tar::Builder::new(File::create(&many).unwrap());
    for i in 0..=DRAG_ENTRIES {
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o644);
        tar.append_data(&mut header, format!("folder/empty-{i}"), &[][..])
            .unwrap();
    }
    tar.finish().unwrap();

    let big = sandbox.path().join("big.tar");
    let mut file = File::create(&big).unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(DRAG_BYTES + 1);
    header.set_path("folder/big.bin").unwrap();
    header.set_cksum();
    std::io::Write::write_all(&mut file, header.as_bytes()).unwrap();
    // Sparse fixture: one header and enough zero padding for the TAR index.
    file.set_len(DRAG_BYTES + 4 * 512).unwrap();
    for (path, expected) in [(many, DRAG_LIMIT), (big, "512 MiB temporary size limit")] {
        let source = ArchiveSession::open(&path).unwrap();
        let selected = HashSet::from([source.lookup("folder").unwrap()]);
        let error = run
            .drag_copy(&source, &selected, DRAG_BYTES, &CancelToken::new())
            .err()
            .unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(fs::read_dir(&run.directory).unwrap().count(), 1);
    }
}
