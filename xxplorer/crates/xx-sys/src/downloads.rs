//! Fetching what a cloud provider keeps online only, giving the space back, and keeping items
//! here (MAC-C3, MAC-C5). Unlike a read, which macOS makes wait until the contents are here, this
//! says how far it is, reports the provider's error and can be cancelled.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use xx_core::cloud::{CloudState, is_online_only};

use crate::cloud;

/// Files on their way at once: enough to keep the provider busy, few enough to ask about.
const AT_ONCE: usize = if cfg!(windows) { 8 } else { 32 };
const TICK: Duration = Duration::from_millis(200);
/// Ticks between asking the provider, which takes longer than looking at the files.
const ASK_EVERY: usize = 5;

/// How macOS marks an item its user wants kept: Finder's "Keep Downloaded". There is no public
/// call for it. **Measured on macOS 26.6:** the system's own code asks only whether the mark is
/// there, and writes "1".
#[cfg(unix)]
const KEPT: &str = "com.apple.fileprovider.pinned#PX";

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// Files that are here by now, or failed.
    pub finished: usize,
    pub files: usize,
    pub bytes: u64,
    pub total: u64,
    /// No file is moving: the provider is busy, or there's no connection.
    pub waiting: bool,
}

#[derive(Debug, Default)]
pub struct Fetched {
    pub files: usize,
    pub bytes: u64,
    /// What didn't come, and why.
    pub failed: Vec<(PathBuf, String)>,
}

/// What the system does. Only a cloud provider can make online-only files, so tests have one of
/// their own.
trait Provider {
    fn start(&self, path: &Path) -> anyhow::Result<()>;
    /// Give the space back, or stop a download.
    fn remove(&self, path: &Path) -> anyhow::Result<()>;
    /// How much of the file has arrived, from 0 to 1, if the provider says.
    fn fraction(&self, path: &Path) -> Option<f64>;
    /// Why the file won't come, where [`cloud::status`] doesn't say.
    fn problem(&self, _path: &Path) -> Option<String> {
        None
    }
    fn pause(&self) {
        std::thread::sleep(TICK);
    }
}

#[cfg(unix)]
struct System;

#[cfg(unix)]
fn system() -> System {
    System
}

#[cfg(windows)]
fn system() -> windows::System {
    windows::System::default()
}

/// Whether copying `path` could need a download. Asks about the item only, so it's quick.
pub fn may_need(path: &Path) -> bool {
    #[cfg(windows)]
    if (path.parent().into_iter().chain([path]))
        .any(|item| xx_winapi::file_identity::is_cloud_item(item).unwrap_or(false))
    {
        return true;
    }
    cloud::can_be_online_only() && (path.parent().is_some_and(cloud::is_cloud_folder))
}

/// Download everything in `paths` that is online only, folders included, and wait for it.
/// `report` can stop it by failing; what hadn't arrived then stays online only.
pub fn fetch(
    paths: &[PathBuf],
    report: &mut dyn FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<Fetched> {
    fetch_from(&system(), paths, report)
}

/// Remove the copies on this computer; the items stay in the cloud. Says what couldn't be removed.
pub fn remove(
    paths: &[PathBuf],
    check: &mut dyn FnMut() -> io::Result<()>,
) -> anyhow::Result<Vec<(PathBuf, String)>> {
    let mut failed = Vec::new();
    for path in paths {
        check()?;
        let removed = if is_kept(path) {
            Err(anyhow::anyhow!("It is set to be kept downloaded"))
        } else {
            system().remove(path)
        };
        if let Err(error) = removed {
            failed.push((path.clone(), format!("{error:#}")));
        }
    }
    Ok(failed)
}

/// Whether the item, or a folder it's in, is set to be kept downloaded.
pub fn is_kept(path: &Path) -> bool {
    kept_by(path).is_some()
}

/// What the item is kept by: itself, or the folder above it that has the mark.
pub fn kept_by(path: &Path) -> Option<&Path> {
    path.ancestors()
        .enumerate()
        .take_while(|(up, at)| *up == 0 || cloud::below_a_root(at))
        .map(|(_, at)| at)
        .find(|at| marked(at))
}

#[cfg(unix)]
fn marked(at: &Path) -> bool {
    rustix::fs::lgetxattr(at, mark(), &mut [0_u8; 0][..]).is_ok()
}

#[cfg(windows)]
fn marked(_at: &Path) -> bool {
    false
}

#[cfg(windows)]
pub fn set_kept(_path: &Path, _kept: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
pub fn set_kept(path: &Path, kept: bool) -> io::Result<()> {
    if kept {
        rustix::fs::lsetxattr(path, mark(), b"1", rustix::fs::XattrFlags::empty())?;
    } else {
        match rustix::fs::lremovexattr(path, mark()) {
            Ok(()) => {}
            #[cfg(target_os = "macos")]
            Err(rustix::io::Errno::NOATTR) => {}
            #[cfg(target_os = "linux")]
            Err(rustix::io::Errno::NODATA) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Linux only has the mark in tests, where it must be in the user's namespace.
#[cfg(unix)]
fn mark() -> String {
    if cfg!(target_os = "macos") {
        KEPT.into()
    } else {
        format!("user.{KEPT}")
    }
}

struct Missing {
    path: PathBuf,
    size: u64,
}

/// The online-only files in `paths`. Reading a folder that is online only downloads its list.
fn missing(
    paths: &[PathBuf],
    report: &mut dyn FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<Vec<Missing>> {
    let mut found = Vec::new();
    let mut todo: Vec<PathBuf> = paths.iter().rev().cloned().collect();
    let mut total = 0;
    while let Some(path) = todo.pop() {
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            report(Progress {
                finished: 0,
                files: found.len(),
                bytes: 0,
                total,
                waiting: false,
            })?;
            for entry in std::fs::read_dir(&path)? {
                todo.push(entry?.path());
            }
        } else if meta.is_file() && is_online_only(&path, &meta) {
            total += meta.len();
            found.push(Missing {
                path,
                size: meta.len(),
            });
        }
    }
    Ok(found)
}

fn fetch_from(
    provider: &dyn Provider,
    paths: &[PathBuf],
    report: &mut dyn FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<Fetched> {
    let files = missing(paths, report)?;
    let mut done = Fetched::default();
    if files.is_empty() {
        return Ok(done);
    }
    let total = files.iter().map(|file| file.size).sum();
    let mut next = files.iter();
    // With how many bytes of each are here.
    let mut coming: Vec<(&Missing, u64)> = Vec::new();
    let (mut arrived, mut finished) = (0, 0);
    let mut waiting = true;
    for tick in 0.. {
        while coming.len() < AT_ONCE
            && let Some(file) = next.next()
        {
            match provider.start(&file.path) {
                Ok(()) => coming.push((file, 0)),
                Err(error) => {
                    finished += 1;
                    done.failed.push((file.path.clone(), format!("{error:#}")));
                }
            }
        }
        let ask = tick % ASK_EVERY == 0;
        if ask {
            waiting = true;
        }
        coming.retain_mut(|(file, part)| {
            let error = match std::fs::symlink_metadata(&file.path) {
                Ok(meta) if !is_online_only(&file.path, &meta) => {
                    arrived += file.size;
                    finished += 1;
                    done.files += 1;
                    done.bytes += file.size;
                    waiting = false;
                    return false;
                }
                Ok(_) if !ask => return true,
                Ok(_) if let Some(problem) = provider.problem(&file.path) => problem,
                Ok(_) => {
                    let status = cloud::status(&file.path);
                    match status {
                        // The state of a moment ago can still be there when asked at once.
                        Some(status) if status.state == CloudState::Problem && tick > 0 => {
                            status.text()
                        }
                        status => {
                            waiting &= status.is_none_or(|s| s.state != CloudState::Downloading);
                            let arrived = provider.fraction(&file.path).unwrap_or(0.);
                            *part = (file.size as f64 * arrived.clamp(0., 1.)) as u64;
                            return true;
                        }
                    }
                }
                Err(error) => error.to_string(),
            };
            finished += 1;
            done.failed.push((file.path.clone(), error));
            false
        });
        let going_on = report(Progress {
            finished,
            files: files.len(),
            bytes: arrived + coming.iter().map(|(_, part)| part).sum::<u64>(),
            total,
            waiting,
        });
        if let Err(stopped) = going_on {
            for (file, _) in coming {
                let _ = provider.remove(&file.path);
            }
            return Err(stopped.into());
        }
        if coming.is_empty() && next.len() == 0 {
            break;
        }
        provider.pause();
    }
    Ok(done)
}

#[cfg(target_os = "linux")]
impl Provider for System {
    fn start(&self, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("Only macOS has online-only files")
    }
    fn remove(&self, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("Only macOS has online-only files")
    }
    fn fraction(&self, _: &Path) -> Option<f64> {
        None
    }
}

#[cfg(target_os = "macos")]
impl Provider for System {
    fn start(&self, path: &Path) -> anyhow::Result<()> {
        let url = url(path)?;
        objc2_foundation::NSFileManager::defaultManager()
            .startDownloadingUbiquitousItemAtURL_error(&url)
            .map_err(explain)
    }

    fn remove(&self, path: &Path) -> anyhow::Result<()> {
        let url = url(path)?;
        objc2_foundation::NSFileManager::defaultManager()
            .evictUbiquitousItemAtURL_error(&url)
            .map_err(explain)
    }

    fn fraction(&self, path: &Path) -> Option<f64> {
        use objc2_foundation::{
            NSMetadataItem, NSMetadataUbiquitousItemPercentDownloadedKey, NSNumber,
        };
        objc2::rc::autoreleasepool(|_| {
            let url = url(path).ok()?;
            let item =
                NSMetadataItem::initWithURL(<NSMetadataItem as objc2::AnyThread>::alloc(), &url)?;
            // SAFETY: a constant string of the Foundation framework.
            let key = unsafe { NSMetadataUbiquitousItemPercentDownloadedKey };
            let percent = item.valueForAttribute(key)?;
            Some(percent.downcast_ref::<NSNumber>()?.doubleValue() / 100.)
        })
    }
}

#[cfg(target_os = "macos")]
fn url(path: &Path) -> anyhow::Result<objc2::rc::Retained<objc2_foundation::NSURL>> {
    objc2_foundation::NSURL::from_file_path(path)
        .ok_or_else(|| anyhow::anyhow!("Not a usable path: {}", path.display()))
}

/// The reason is in the error below the one macOS returns, when there is one.
#[cfg(target_os = "macos")]
fn explain(error: objc2::rc::Retained<objc2_foundation::NSError>) -> anyhow::Error {
    let text = error.localizedDescription().to_string();
    match error.localizedFailureReason() {
        Some(reason) if !text.contains(&reason.to_string()) => anyhow::anyhow!("{text} {reason}"),
        _ => anyhow::anyhow!(text),
    }
}

/// Windows downloads what is read, and has no call that only starts it. So a thread reads each
/// file from start to end.
#[cfg(windows)]
mod windows {
    use std::collections::HashMap;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    #[derive(Default)]
    struct Coming {
        size: u64,
        read: AtomicU64,
        stop: AtomicBool,
        ended: OnceLock<(Instant, Option<String>)>,
    }

    #[derive(Default)]
    pub(super) struct System(Mutex<HashMap<PathBuf, Arc<Coming>>>);

    impl System {
        fn coming(&self, path: &Path) -> Option<Arc<Coming>> {
            let all = self.0.lock().unwrap_or_else(|error| error.into_inner());
            all.get(path).cloned()
        }
    }

    impl Drop for System {
        fn drop(&mut self) {
            let all = self.0.get_mut().unwrap_or_else(|error| error.into_inner());
            for coming in all.values() {
                coming.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    impl super::Provider for System {
        fn start(&self, path: &Path) -> anyhow::Result<()> {
            let mut file = std::fs::File::open(path)?;
            let coming = Arc::new(Coming {
                size: file.metadata()?.len(),
                ..Coming::default()
            });
            let shared = coming.clone();
            std::thread::Builder::new()
                .name("cloud-download".into())
                .spawn(move || {
                    let mut buffer = vec![0; 1 << 20];
                    let error = loop {
                        if shared.stop.load(Ordering::Relaxed) {
                            break None;
                        }
                        match file.read(&mut buffer) {
                            Ok(0) => break None,
                            Ok(n) => {
                                shared.read.fetch_add(n as u64, Ordering::Relaxed);
                            }
                            Err(error) => break Some(error.to_string()),
                        }
                    };
                    drop(file);
                    let _ = shared.ended.set((Instant::now(), error));
                })?;
            let mut all = self.0.lock().unwrap_or_else(|error| error.into_inner());
            all.insert(path.to_owned(), coming);
            Ok(())
        }

        /// What has arrived by then stays.
        fn remove(&self, path: &Path) -> anyhow::Result<()> {
            let Some(coming) = self.coming(path) else {
                anyhow::bail!("Removing downloads isn't available on Windows yet");
            };
            coming.stop.store(true, Ordering::Relaxed);
            Ok(())
        }

        fn fraction(&self, path: &Path) -> Option<f64> {
            let coming = self.coming(path)?;
            Some(coming.read.load(Ordering::Relaxed) as f64 / coming.size.max(1) as f64)
        }

        fn problem(&self, path: &Path) -> Option<String> {
            /// For Windows to note that a file is here once its last byte was read.
            const NOTED: std::time::Duration = std::time::Duration::from_secs(5);
            let coming = self.coming(path)?;
            match coming.ended.get()? {
                (_, Some(error)) => Some(error.clone()),
                (at, None) => (at.elapsed() > NOTED)
                    .then(|| "Its provider doesn't leave it on this computer".into()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use xx_core::cloud::online_only;
        use xx_winapi::test_cloud::Cloud;

        /// T-CLOUD-01: with real online-only files.
        #[test]
        fn a_folder_is_downloaded_once_and_only_when_it_is_in_the_cloud() {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("cloud");
            std::fs::create_dir(&root).unwrap();
            let plain = temp.path().join("plain.txt");
            std::fs::write(&plain, "x").unwrap();
            assert!(!crate::downloads::may_need(&plain));

            let cloud = Cloud::new(&root).unwrap();
            let album = cloud.folder("Album").unwrap();
            let songs = ["Album/one", "Album/two"].map(|name| cloud.file(name, b"song").unwrap());
            let other = cloud.file("other", b"other").unwrap();
            let provider = |path| crate::cloud::provider_of(std::slice::from_ref(path), &root);
            assert_eq!(provider(&plain), None);
            for path in [&other, &songs[0]] {
                assert_eq!(provider(path).as_deref(), Some("xxplorer tests"));
            }
            for path in [&album, &songs[0], &other] {
                assert!(crate::downloads::may_need(path), "{path:?}");
            }
            let mut last = None;
            let paths = [album, plain];
            let done = crate::downloads::fetch(&paths, &mut |progress| {
                last = Some(progress);
                Ok(())
            })
            .unwrap();
            assert_eq!((done.files, done.bytes), (2, 8), "{done:?}");
            assert!(done.failed.is_empty(), "{done:?}");
            assert_eq!(last.unwrap().finished, 2);
            assert_eq!(cloud.downloads(), 2);
            assert!(songs.iter().all(|song| !online_only(song)));
            assert!(online_only(&other));
            assert_eq!(std::fs::read(&songs[1]).unwrap(), b"song");
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use xx_core::cloud::{Pretend, pretend_online_only, pretend_status};

    /// Each file arrives after as many pauses as its number says.
    #[derive(Default)]
    struct Fake {
        online: RefCell<HashMap<PathBuf, Pretend>>,
        coming: RefCell<Vec<(PathBuf, u32)>>,
        refuses: Option<PathBuf>,
        removed: RefCell<Vec<PathBuf>>,
    }

    impl Provider for Fake {
        fn start(&self, path: &Path) -> anyhow::Result<()> {
            anyhow::ensure!(self.refuses.as_deref() != Some(path), "No such item");
            let wait = path.file_stem().unwrap().to_string_lossy().parse().unwrap();
            self.coming.borrow_mut().push((path.to_owned(), wait));
            Ok(())
        }
        fn remove(&self, path: &Path) -> anyhow::Result<()> {
            self.removed.borrow_mut().push(path.to_owned());
            Ok(())
        }
        fn fraction(&self, _: &Path) -> Option<f64> {
            Some(0.5)
        }
        fn pause(&self) {
            self.coming.borrow_mut().retain_mut(|(path, wait)| {
                *wait -= 1;
                if *wait == 0 {
                    self.online.borrow_mut().remove(path);
                }
                *wait > 0
            });
        }
    }

    impl Fake {
        fn file(&self, path: PathBuf) -> PathBuf {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [0; 100]).unwrap();
            let pretend = pretend_online_only(&path);
            self.online.borrow_mut().insert(path.clone(), pretend);
            path
        }
    }

    #[test]
    fn everything_online_only_is_fetched() {
        let temp = tempfile::tempdir().unwrap();
        let at = |name: &str| temp.path().join(name);
        let fake = Fake::default();
        fake.file(at("folder/1.a"));
        fake.file(at("folder/deep/12.b"));
        let single = fake.file(at("3.c"));
        let left = fake.file(at("7.not-asked-for"));
        std::fs::write(at("folder/here"), [0; 100]).unwrap();
        std::os::unix::fs::symlink(&left, at("folder/link")).unwrap();

        let mut seen = Vec::new();
        let done = fetch_from(&fake, &[at("folder"), single], &mut |progress| {
            seen.push(progress);
            Ok(())
        })
        .unwrap();
        assert_eq!((done.files, done.bytes), (3, 300));
        assert!(done.failed.is_empty());
        assert_eq!(fake.online.borrow().len(), 1, "only what was asked for");
        let last = seen.last().unwrap();
        assert_eq!((last.finished, last.files), (3, 3));
        assert_eq!((last.bytes, last.total), (300, 300));
        assert!(seen.iter().any(|p| p.bytes == 150 && p.total == 300));
        assert!(
            seen.windows(2).all(|p| p[0].bytes <= p[1].bytes),
            "progress only goes forward: {seen:?}"
        );
    }

    #[test]
    fn a_download_that_is_cancelled_is_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let short = fake.file(temp.path().join("1.a"));
        let long = fake.file(temp.path().join("900.b"));
        let error = fetch_from(&fake, &[short.clone(), long.clone()], &mut |progress| {
            if progress.finished == 1 {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            Ok(())
        })
        .unwrap_err();
        assert!(error.is::<io::Error>());
        assert_eq!(*fake.removed.borrow(), [long], "not what had arrived");
    }

    #[test]
    fn failures_are_named_and_the_rest_arrives() {
        let temp = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let refused = fake.file(temp.path().join("1.a"));
        let fails = fake.file(temp.path().join("900.b"));
        let fine = fake.file(temp.path().join("2.c"));
        fake.refuses = Some(refused.clone());
        let problem = xx_core::cloud::CloudStatus {
            state: CloudState::Problem,
            problem: Some("No connection".into()),
            shared: false,
        };
        pretend_status(&fails, Some(problem));
        let all = [refused.clone(), fails.clone(), fine];
        let done = fetch_from(&fake, &all, &mut |_| Ok(())).unwrap();
        pretend_status(&fails, None);
        assert_eq!(done.files, 1);
        assert_eq!(
            done.failed,
            [
                (refused, "No such item".to_owned()),
                (fails, "Problem: No connection".to_owned())
            ]
        );
    }

    #[test]
    fn an_item_is_kept_with_its_folder() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let folder = temp.path().join("folder");
        let file = folder.join("file");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&file, "x").unwrap();
        // Both count as cloud items.
        for path in [&folder, &file] {
            pretend_status(path, Some(CloudState::Downloaded.into()));
        }
        assert_eq!(kept_by(&file), None);
        set_kept(&file, false).unwrap();
        set_kept(&folder, true).unwrap();
        assert_eq!(kept_by(&file), Some(folder.as_path()));
        set_kept(&file, true).unwrap();
        assert_eq!(kept_by(&file), Some(file.as_path()));
        let refused = remove(std::slice::from_ref(&file), &mut || Ok(())).unwrap();
        assert!(refused[0].1.contains("kept downloaded"));
        set_kept(&file, false).unwrap();
        set_kept(&folder, false).unwrap();
        assert_eq!(kept_by(&file), None);
        for path in [&folder, &file] {
            pretend_status(path, None);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_says_no_about_ordinary_files() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a");
        std::fs::write(&file, "x").unwrap();
        for done in [System.start(&file), System.remove(&file)] {
            let text = format!("{:#}", done.unwrap_err());
            println!("{text}");
            assert!(!text.is_empty());
        }
        assert_eq!(System.fraction(&file), None);
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }
}
