//! What an app with the item open gets to see. macOS coordinates any file, so these need no cloud.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{
    NSError, NSFileCoordinator, NSFilePresenter, NSOperationQueue, NSString, NSURL,
};

use crate::native::tests::Volume;
use crate::quirks::{CLOUD, set};
use crate::{ErasePlan, Job, JobProgress, Transfer, Trash};

struct State {
    path: Mutex<PathBuf>,
    queue: Retained<NSOperationQueue>,
    seen: Arc<Mutex<Vec<String>>>,
    unsaved: bool,
    stubborn: bool,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "XXTestDocument"]
    #[ivars = State]
    struct Document;

    unsafe impl NSObjectProtocol for Document {}

    unsafe impl NSFilePresenter for Document {
        #[unsafe(method_id(presentedItemURL))]
        fn url(&self) -> Option<Retained<NSURL>> {
            NSURL::from_file_path(&*self.ivars().path.lock().unwrap())
        }

        #[unsafe(method_id(presentedItemOperationQueue))]
        fn queue(&self) -> Retained<NSOperationQueue> {
            self.ivars().queue.clone()
        }

        #[unsafe(method(relinquishPresentedItemToWriter:))]
        fn to_writer(&self, writer: &DynBlock<dyn Fn(*mut DynBlock<dyn Fn()>)>) {
            self.saw("asked");
            if !self.ivars().stubborn {
                writer.call((std::ptr::null_mut(),));
            }
        }

        #[unsafe(method(savePresentedItemChangesWithCompletionHandler:))]
        fn save(&self, done: &DynBlock<dyn Fn(*mut NSError)>) {
            if self.ivars().unsaved {
                fs::write(&*self.ivars().path.lock().unwrap(), "saved by the app").unwrap();
            }
            done.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(accommodatePresentedItemDeletionWithCompletionHandler:))]
        fn deletion(&self, done: &DynBlock<dyn Fn(*mut NSError)>) {
            self.saw("deleted");
            done.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(presentedItemDidMoveToURL:))]
        fn moved(&self, to: &NSURL) {
            let to = PathBuf::from(to.path().as_deref().map(NSString::to_string).unwrap());
            // macOS says /var for /private/var.
            let to = fs::canonicalize(&to).unwrap_or(to);
            self.saw(&format!("moved to {}", to.display()));
            *self.ivars().path.lock().unwrap() = to;
        }
    }
);

impl Document {
    fn saw(&self, what: &str) {
        self.ivars().seen.lock().unwrap().push(what.to_owned());
    }
}

/// A document open in an app until this is dropped.
struct Open {
    document: Retained<Document>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Open {
    fn with(path: &Path, unsaved: bool, stubborn: bool) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let this = Document::alloc().set_ivars(State {
            path: Mutex::new(path.to_owned()),
            queue: NSOperationQueue::new(),
            seen: seen.clone(),
            unsaved,
            stubborn,
        });
        // SAFETY: NSObject's plain initialiser.
        let document: Retained<Document> = unsafe { msg_send![super(this), init] };
        NSFileCoordinator::addFilePresenter(ProtocolObject::from_ref(&*document));
        Self { document, seen }
    }

    fn new(path: &Path) -> Self {
        Self::with(path, false, false)
    }

    /// What the app saw, once it has seen `count` things.
    fn saw(&self, count: usize) -> Vec<String> {
        let until = Instant::now() + Duration::from_secs(5);
        while self.seen.lock().unwrap().len() < count && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        // Anything it shouldn't see would come about now.
        std::thread::sleep(Duration::from_millis(200));
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        NSFileCoordinator::removeFilePresenter(ProtocolObject::from_ref(&*self.document));
    }
}

struct Fixture {
    root: tempfile::TempDir,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        set(CLOUD);
        let root = crate::test_tempdir();
        let home = fs::canonicalize(root.path()).unwrap();
        Self { root, home }
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, name).unwrap();
        path
    }

    fn job(&self, source: &Path, to: &Path, operation: Transfer) -> Job {
        let sources = [source.to_owned()];
        Job::create(&self.home.join("jobs"), &sources, to, operation, |_| Ok(())).unwrap()
    }

    fn rename(&self, from: &Path, to: &str) -> Job {
        let names = [(from.to_owned(), to.into())];
        let parent = from.parent().unwrap();
        Job::rename(&self.home.join("jobs"), parent, &names, |_| Ok(())).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        set(0);
    }
}

fn run(mut job: Job) {
    let outcome = job.run(|_| Ok(())).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
}

fn moved(to: &Path) -> Vec<String> {
    vec!["asked".into(), format!("moved to {}", to.display())]
}

#[test]
fn an_open_document_follows_a_rename() {
    let f = Fixture::new();
    for (from, to) in [
        ("plain", "renamed"),
        ("case", "CASE"),
        ("folder/inside", ""),
    ] {
        let path = f.file(from);
        let app = Open::new(&path);
        let to = if to.is_empty() {
            // The folder it is in is renamed.
            run(f.rename(path.parent().unwrap(), "folder 2"));
            f.home.join("folder 2/inside")
        } else {
            run(f.rename(&path, to));
            f.home.join(to)
        };
        if from == "case" {
            // macOS doesn't pass this on: the old spelling still leads to the document. What
            // counts is that the app isn't told that its document was deleted.
            assert_eq!(app.saw(1), ["asked"]);
        } else {
            assert_eq!(app.saw(2), moved(&to), "{from}");
        }
        assert!(to.exists());
    }
}

#[test]
fn an_open_document_follows_a_move_to_another_disk() {
    let f = Fixture::new();
    let volume = Volume::at(f.root.path(), "APFS");
    let path = f.file("document");
    let app = Open::with(&path, true, false);
    run(f.job(&path, &volume.0, Transfer::Move));
    let to = fs::canonicalize(&volume.0).unwrap().join("document");
    assert_eq!(app.saw(2), moved(&to));
    assert_eq!(fs::read(&to).unwrap(), b"saved by the app");
    assert!(!path.exists());
}

#[test]
fn a_copy_has_what_the_app_had_not_saved() {
    let f = Fixture::new();
    let path = f.file("document");
    let app = Open::with(&path, true, false);
    let to = f.home.join("to");
    fs::create_dir(&to).unwrap();
    run(f.job(&path, &to, Transfer::Copy));
    assert_eq!(fs::read(to.join("document")).unwrap(), b"saved by the app");
    assert_eq!(app.saw(0), [""; 0], "the original stays open");
}

#[test]
fn an_open_document_hears_that_it_is_replaced_trashed_or_deleted() {
    let f = Fixture::new();
    let (new, old) = (f.file("new/document"), f.file("old/document"));
    let app = Open::new(&old);
    let mut job = f.job(&new, old.parent().unwrap(), Transfer::Copy);
    let conflict = job.run(|_| Ok(())).unwrap().errors.remove(0);
    let permit = conflict.conflict_details.unwrap().overwrite.unwrap();
    assert_eq!(app.saw(0), [""; 0], "nothing is replaced yet");
    job.overwrite(permit).unwrap();
    run(job);
    assert_eq!(app.saw(1)[0], "asked");
    assert_eq!(fs::read(&old).unwrap(), b"new/document");
    drop(app);

    let app = Open::new(&new);
    ErasePlan::prepare(&new).unwrap().run().unwrap();
    assert_eq!(app.saw(2), ["asked", "deleted"]);

    let volume = Volume::at(f.root.path(), "APFS");
    let path = fs::canonicalize(&volume.0).unwrap().join("document");
    fs::write(&path, "x").unwrap();
    let app = Open::new(&path);
    let stored = Trash::system(&f.home.join("data")).put(&path).unwrap();
    assert!(stored.exists() && !path.exists());
    let seen = app.saw(2);
    assert_eq!(seen[0], "asked");
    assert!(seen[1].contains("/.Trashes/"), "{seen:?}");
}

#[test]
fn waiting_for_an_app_can_be_cancelled_and_changes_nothing() {
    let f = Fixture::new();
    let path = f.file("document");
    let app = Open::with(&path, false, true);
    let mut waited = 0;
    let error = f
        .rename(&path, "renamed")
        .run(|progress| {
            if matches!(progress, JobProgress::WaitingForApps) {
                waited += 1;
            }
            if waited == 3 {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(waited, 3, "{error:#}");
    assert!(path.exists() && !f.home.join("renamed").exists());
    drop(app);
    // The job can go on once the app is gone.
    let pending = crate::pending_jobs(&f.home.join("jobs"));
    run(Job::open(&pending[0].journal).unwrap());
    assert!(f.home.join("renamed").exists());
}

#[test]
fn files_outside_the_cloud_are_not_claimed() {
    let f = Fixture::new();
    set(0);
    let path = f.file("document");
    let app = Open::new(&path);
    run(f.rename(&path, "renamed"));
    assert_eq!(app.saw(0), [""; 0]);
}
