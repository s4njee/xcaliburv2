//! Online-only files (MAC-C1). iCloud Drive, Dropbox and the like keep files on the Mac as names
//! without contents, and macOS downloads the contents when a program reads them. Only the user
//! decides that: by opening, copying or converting a file. Whatever xxplorer reads by itself
//! (thumbnails, previews, searches, totals, scans) holds a [`no_downloads`] guard, and macOS
//! refuses those reads instead.
//!
//! **Measured on macOS 26.6:** neither a thread nor a program started from a guarded thread
//! inherits the guard. Worker threads take their own, and programs need [`pass_on`].
//!
//! Linux has no such files: there the guard only counts, so tests can check it. Windows marks
//! them, but its guard only counts as well: what reads by itself must ask [`local`] first. A test
//! with a real cloud folder checks that looking around downloads nothing (WIN-P06).

use std::cell::Cell;
use std::io;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// Shown where contents would be.
pub const ONLINE_ONLY: &str = "Online only. Open it to download it.";

#[cfg(target_os = "macos")]
mod policy {
    use libc::c_int;

    /// `SF_DATALESS`: the item's contents aren't on this Mac.
    pub const DATALESS: u32 = 0x4000_0000;

    // <sys/resource.h>; the libc crate has none of these.
    const MATERIALIZE_DATALESS_FILES: c_int = 3;
    pub const PROCESS: c_int = 0;
    pub const THREAD: c_int = 1;
    pub const OFF: c_int = 1;
    pub const ON: c_int = 2;

    unsafe extern "C" {
        fn getiopolicy_np(kind: c_int, scope: c_int) -> c_int;
        fn setiopolicy_np(kind: c_int, scope: c_int, policy: c_int) -> c_int;
    }

    pub fn get(scope: c_int) -> c_int {
        // SAFETY: takes and returns plain integers.
        unsafe { getiopolicy_np(MATERIALIZE_DATALESS_FILES, scope) }
    }

    /// One system call and no memory, so it may run between `fork` and `exec`.
    pub fn set(scope: c_int, policy: c_int) -> std::io::Result<()> {
        // SAFETY: takes and returns plain integers.
        match unsafe { setiopolicy_np(MATERIALIZE_DATALESS_FILES, scope, policy) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
}

thread_local! {
    /// How many guards this thread holds, and its setting before the first.
    static GUARDS: Cell<(u32, i32)> = const { Cell::new((0, 0)) };
}

/// While this lives, reading an online-only item on this thread fails instead of downloading it.
/// Don't hold it across an `.await`: the rest may run on another thread.
#[must_use = "downloads are only off while this lives"]
pub struct NoDownloads(PhantomData<*const ()>);

pub fn no_downloads() -> NoDownloads {
    GUARDS.with(|guards| {
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let (held, mut before) = guards.get();
        #[cfg(target_os = "macos")]
        if held == 0 {
            before = policy::get(policy::THREAD).max(0);
            if let Err(_error) = policy::set(policy::THREAD, policy::OFF) {
                debug_assert!(false, "Couldn't turn downloads off: {_error}");
            }
        }
        guards.set((held + 1, before));
    });
    NoDownloads(PhantomData)
}

impl Drop for NoDownloads {
    fn drop(&mut self) {
        GUARDS.with(|guards| {
            let (held, before) = guards.get();
            guards.set((held - 1, before));
            #[cfg(target_os = "macos")]
            if held == 1 {
                let _ = policy::set(policy::THREAD, before);
            }
        });
    }
}

/// Whether this thread holds a guard.
pub fn downloads_off() -> bool {
    GUARDS.with(|guards| guards.get().0 > 0)
}

/// Let a program started from this thread download only if the thread itself may.
pub fn pass_on(command: &mut Command) -> &mut Command {
    #[cfg(target_os = "macos")]
    if downloads_off() {
        use std::os::unix::process::CommandExt;
        // SAFETY: the closure makes one system call and touches no memory.
        unsafe { command.pre_exec(|| policy::set(policy::PROCESS, policy::OFF)) };
    }
    command
}

/// Turn downloads off for this whole program and what it starts (the thumbnail helper).
pub fn never_download() {
    #[cfg(target_os = "macos")]
    let _ = policy::set(policy::PROCESS, policy::OFF);
}

/// Let this program download what the user opens or copies, whatever started it.
pub fn may_download() {
    #[cfg(target_os = "macos")]
    let _ = policy::set(policy::PROCESS, policy::ON);
}

static PRETENDING: AtomicBool = AtomicBool::new(false);
static PRETEND: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// For tests: no program can make an online-only file without a cloud provider, so `path` is
/// treated as one until this is dropped.
#[doc(hidden)]
pub struct Pretend(PathBuf);

#[doc(hidden)]
pub fn pretend_online_only(path: &Path) -> Pretend {
    PRETENDING.store(true, Ordering::Release);
    PRETEND
        .write()
        .unwrap_or_else(|err| err.into_inner())
        .push(path.to_owned());
    Pretend(path.to_owned())
}

impl Drop for Pretend {
    fn drop(&mut self) {
        let mut paths = PRETEND.write().unwrap_or_else(|err| err.into_inner());
        if let Some(i) = paths.iter().position(|path| *path == self.0) {
            paths.swap_remove(i);
        }
    }
}

fn pretended(path: &Path) -> bool {
    PRETENDING.load(Ordering::Acquire)
        && PRETEND
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .any(|pretend| pretend == path)
}

/// Whether the item `meta` describes, at `path`, has no contents on this computer.
pub fn is_online_only(path: &Path, meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if meta.st_flags() & policy::DATALESS != 0 {
            return true;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_OFFLINE, _RECALL_ON_OPEN and _RECALL_ON_DATA_ACCESS: OneDrive's
        // placeholders have the last one.
        if meta.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0 {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    let _ = meta;
    pretended(path)
}

/// Whether the file or folder at `path` (or what it links to) has no contents on this computer.
pub fn online_only(path: &Path) -> bool {
    if cfg!(target_os = "linux") && !PRETENDING.load(Ordering::Acquire) {
        return false;
    }
    // A link may lead through a folder that isn't here either.
    let _local = no_downloads();
    match std::fs::metadata(path) {
        Ok(meta) => is_online_only(path, &meta),
        Err(error) => is_refusal(&error),
    }
}

/// An error that says so if `path` is online only. The guard alone would refuse too, but only
/// once something is read, and with a message about deadlocks.
pub fn local(path: &Path) -> io::Result<()> {
    if online_only(path) {
        return Err(io::Error::other(ONLINE_ONLY));
    }
    Ok(())
}

/// Whether `error` means that the contents aren't here.
pub fn is_refusal(error: &io::Error) -> bool {
    match error.raw_os_error() {
        #[cfg(target_os = "macos")]
        Some(code) => code == libc::EDEADLK,
        #[cfg(not(target_os = "macos"))]
        Some(_) => false,
        None => error
            .get_ref()
            .is_some_and(|inner| inner.to_string() == ONLINE_ONLY),
    }
}

/// `error` in words: macOS refuses with "Resource deadlock avoided".
pub fn explain(error: io::Error) -> io::Error {
    if is_refusal(&error) {
        io::Error::other(ONLINE_ONLY)
    } else {
        error
    }
}

/// How an item in a cloud folder stands with its provider (MAC-C2), in the order the column
/// sorts them: what needs attention first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CloudState {
    /// The last upload or download failed, or two devices changed the file at once.
    Problem,
    WaitingToUpload,
    Uploading,
    /// On its way up or down, or waiting: Nextcloud and ownCloud don't say which (V19).
    Syncing,
    WaitingToDownload,
    Downloading,
    OnlineOnly,
    /// Left out of syncing: it exists only on this computer.
    NotSynced,
    /// Here and in the cloud.
    Downloaded,
}

impl CloudState {
    pub const ALL: [CloudState; 9] = [
        CloudState::Problem,
        CloudState::WaitingToUpload,
        CloudState::Uploading,
        CloudState::Syncing,
        CloudState::WaitingToDownload,
        CloudState::Downloading,
        CloudState::OnlineOnly,
        CloudState::NotSynced,
        CloudState::Downloaded,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CloudState::Problem => "Problem",
            CloudState::WaitingToUpload => "Waiting to upload",
            CloudState::Uploading => "Uploading",
            CloudState::Syncing => "Syncing",
            CloudState::WaitingToDownload => "Waiting to download",
            CloudState::Downloading => "Downloading",
            CloudState::OnlineOnly => "Online only",
            CloudState::NotSynced => "Not synced",
            CloudState::Downloaded => "Downloaded",
        }
    }

    /// Something is still to happen, so the state is worth asking for again soon.
    pub fn is_unsettled(self) -> bool {
        self <= CloudState::Downloading
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudStatus {
    pub state: CloudState,
    /// What went wrong, in the provider's words.
    pub problem: Option<Arc<str>>,
    /// Other people can open it.
    pub shared: bool,
}

impl CloudStatus {
    /// "Problem: iCloud storage is full", or just the state, and whether it is shared.
    pub fn text(&self) -> String {
        let shared = if self.shared { " · Shared" } else { "" };
        match &self.problem {
            Some(problem) => format!("{}: {problem}{shared}", self.state.label()),
            None => format!("{}{shared}", self.state.label()),
        }
    }
}

impl From<CloudState> for CloudStatus {
    fn from(state: CloudState) -> Self {
        Self {
            state,
            problem: None,
            shared: false,
        }
    }
}

/// What macOS says about a cloud item.
#[derive(Debug, Clone, Default)]
pub struct CloudFacts {
    /// The contents aren't here.
    pub missing: bool,
    pub downloading: bool,
    pub download_requested: bool,
    pub uploading: bool,
    /// None: the provider doesn't say.
    pub uploaded: Option<bool>,
    pub conflict: bool,
    pub excluded: bool,
    pub shared: bool,
    pub download_error: Option<String>,
    pub upload_error: Option<String>,
}

impl CloudFacts {
    /// A transfer that is running beats the error of the one before it.
    pub fn status(self) -> CloudStatus {
        let shared = self.shared;
        CloudStatus {
            shared,
            ..self.unshared_status()
        }
    }

    fn unshared_status(self) -> CloudStatus {
        let problem = self.upload_error.or(self.download_error);
        let state = if self.uploading {
            CloudState::Uploading
        } else if self.downloading {
            CloudState::Downloading
        } else if let Some(problem) = problem {
            return CloudStatus {
                state: CloudState::Problem,
                problem: Some(problem.into()),
                shared: false,
            };
        } else if self.conflict {
            return CloudStatus {
                state: CloudState::Problem,
                problem: Some("Changed on two devices at once".into()),
                shared: false,
            };
        } else if self.excluded {
            CloudState::NotSynced
        } else if self.download_requested {
            CloudState::WaitingToDownload
        } else if self.missing {
            CloudState::OnlineOnly
        } else if self.uploaded == Some(false) {
            CloudState::WaitingToUpload
        } else {
            CloudState::Downloaded
        };
        state.into()
    }
}

/// For `scripts/e2e/cloud-badges.sh`, in debug builds: each line of the file named by
/// `XXPLORER_PRETEND_CLOUD` is a state, a tab and a path.
#[cfg(debug_assertions)]
pub fn pretend_from_env() {
    let Some(file) = std::env::var_os("XXPLORER_PRETEND_CLOUD") else {
        return;
    };
    for line in std::fs::read_to_string(file).unwrap_or_default().lines() {
        let state = line.split_once('\t').and_then(|(label, path)| {
            let (label, shared) = match label.strip_suffix(" · Shared") {
                Some(label) => (label, true),
                None => (label, false),
            };
            let state = CloudState::ALL.into_iter().find(|s| s.label() == label)?;
            Some((state, shared, Path::new(path)))
        });
        let Some((state, shared, path)) = state else {
            continue;
        };
        pretend_status(
            path,
            Some(CloudStatus {
                shared,
                ..state.into()
            }),
        );
        if state == CloudState::OnlineOnly {
            std::mem::forget(pretend_online_only(path));
        }
    }
}

/// For tests: some path has pretended to be a cloud item.
#[doc(hidden)]
pub fn pretending() -> bool {
    PRETENDING.load(Ordering::Acquire)
}

static PRETEND_STATUS: RwLock<Vec<(PathBuf, CloudStatus)>> = RwLock::new(Vec::new());

/// For tests: `path` has this status from now on; None makes it an ordinary file again.
#[doc(hidden)]
pub fn pretend_status(path: &Path, status: Option<CloudStatus>) {
    PRETENDING.store(true, Ordering::Release);
    let mut all = PRETEND_STATUS
        .write()
        .unwrap_or_else(|err| err.into_inner());
    all.retain(|(pretend, _)| pretend != path);
    all.extend(status.map(|status| (path.to_owned(), status)));
}

/// The pretend status of `path`, or of something in it if `below`.
#[doc(hidden)]
pub fn pretended_status(path: &Path, below: bool) -> Option<CloudStatus> {
    if !PRETENDING.load(Ordering::Acquire) {
        return None;
    }
    PRETEND_STATUS
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .find(|(pretend, _)| pretend == path || (below && pretend.starts_with(path)))
        .map(|(_, status)| status.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_make_one_state() {
        use CloudState::*;
        let here = CloudFacts {
            uploaded: Some(true),
            ..Default::default()
        };
        let gone = CloudFacts {
            missing: true,
            ..here.clone()
        };
        let is = |facts: CloudFacts, state, text: &str| {
            let status = facts.status();
            assert_eq!((status.state, status.text().as_str()), (state, text));
        };
        is(here.clone(), Downloaded, "Downloaded");
        is(gone.clone(), OnlineOnly, "Online only");
        is(CloudFacts::default(), Downloaded, "Downloaded");
        let new = CloudFacts {
            uploaded: Some(false),
            ..here.clone()
        };
        is(new.clone(), WaitingToUpload, "Waiting to upload");
        let full = CloudFacts {
            upload_error: Some("iCloud storage is full".into()),
            ..new
        };
        is(full.clone(), Problem, "Problem: iCloud storage is full");
        let retrying = CloudFacts {
            uploading: true,
            ..full
        };
        is(retrying, Uploading, "Uploading");
        let asked = CloudFacts {
            download_requested: true,
            ..gone
        };
        is(asked.clone(), WaitingToDownload, "Waiting to download");
        let coming = CloudFacts {
            downloading: true,
            ..asked
        };
        is(coming, Downloading, "Downloading");
        let left_out = CloudFacts {
            excluded: true,
            uploaded: Some(false),
            ..here.clone()
        };
        is(left_out, NotSynced, "Not synced");
        let twice = CloudFacts {
            conflict: true,
            ..here
        };
        is(twice, Problem, "Problem: Changed on two devices at once");
        assert!(Downloading.is_unsettled() && !OnlineOnly.is_unsettled());
    }

    #[test]
    fn guards_nest_and_end_with_the_last() {
        assert!(!downloads_off());
        let outer = no_downloads();
        let inner = no_downloads();
        drop(outer);
        assert!(downloads_off());
        assert!(
            !std::thread::spawn(downloads_off).join().unwrap(),
            "other threads aren't affected"
        );
        drop(inner);
        assert!(!downloads_off());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sees_the_guard() {
        let before = policy::get(policy::THREAD);
        let outer = no_downloads();
        assert_eq!(policy::get(policy::THREAD), policy::OFF);
        drop(no_downloads());
        assert_eq!(policy::get(policy::THREAD), policy::OFF);
        drop(outer);
        assert_eq!(policy::get(policy::THREAD), before);
    }

    /// Runs itself as the child program, which says what its own setting is.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_gets_the_threads_setting() {
        use std::os::unix::process::CommandExt;
        const CHILD: &str = "XXPLORER_TEST_POLICY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            println!("policy={}", policy::get(policy::PROCESS));
            return;
        }
        let ask = || {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "--nocapture"])
                .arg("cloud::tests::a_program_gets_the_threads_setting")
                .env(CHILD, "1");
            // Whatever started the tests may have turned downloads off for them.
            // SAFETY: the closure makes one system call and touches no memory.
            unsafe { command.pre_exec(|| policy::set(policy::PROCESS, policy::ON)) };
            let out = pass_on(&mut command).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let off = format!("policy={}", policy::OFF);
        assert!(!ask().contains(&off));
        let _local = no_downloads();
        assert!(ask().contains(&off));
    }

    #[test]
    fn online_only_items_are_refused_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "here").unwrap();
        assert!(local(&file).is_ok());
        let pretend = pretend_online_only(&file);
        let error = local(&file).unwrap_err();
        assert_eq!(error.to_string(), ONLINE_ONLY);
        assert!(is_refusal(&error));
        drop(pretend);
        assert!(!online_only(&file));
        assert!(!is_refusal(&io::Error::from_raw_os_error(2)));
        assert!(!is_refusal(&io::Error::other("something else")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_systems_refusal_is_put_in_words() {
        let refused = io::Error::from_raw_os_error(libc::EDEADLK);
        assert_eq!(explain(refused).to_string(), ONLINE_ONLY);
    }
}
