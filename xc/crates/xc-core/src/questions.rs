//! Questions a job asks its caller (backlog API-6).
//!
//! Some decisions belong to the user: what to do about a file that already
//! exists, which password to try, whether to go ahead with a risky action.
//! A job started with [`crate::job::Engine::start`] asks by sending an
//! [`Event::Question`] and waits until the
//! caller calls [`crate::job::JobHandle::answer`], the job is cancelled, or
//! the caller's timeout passes. A caller that cannot answer sets a policy
//! in the request instead, and nothing is asked.
//!
//! # Example
//!
//! Extract over an existing file and answer the question about it.
//!
//! ```
//! use xc_core::job::{Create, Engine, Extract, Request, Status};
//! use xc_core::progress::Event;
//! use xc_core::questions::{Answer, OnConflict, QuestionKind, Resolution, Scope};
//!
//! let dir = tempfile::tempdir()?;
//! let source = dir.path().join("a.txt");
//! std::fs::write(&source, "new")?;
//! let archive = dir.path().join("a.tar");
//! let engine = Engine::new();
//! engine
//!     .run(Request::Create(Create {
//!         archive: archive.clone(),
//!         sources: vec![source],
//!         format: None,
//!         level: None,
//!         overwrite: false,
//!     }))
//!     .into_outcome()?;
//!
//! let out = dir.path().join("out");
//! std::fs::create_dir(&out)?;
//! std::fs::write(out.join("a.txt"), "old")?;
//! let job = engine.start(Request::Extract(Extract {
//!     archive,
//!     destination: out.clone(),
//!     conflicts: OnConflict::Ask,
//!     strip_components: dir.path().components().count() - 1,
//!     members: vec![],
//!     keep_going: false,
//!     limits: Default::default(),
//! }))?;
//! while let Some(event) = job.events().recv() {
//!     if let Event::Question(question) = event {
//!         let QuestionKind::Conflict(conflict) = &question.kind else { unreachable!() };
//!         assert_eq!(conflict.path, std::path::Path::new("a.txt"));
//!         // Keep both, for this file only. A wrong answer is refused, and
//!         // the question stays open.
//!         let answer = Answer::Conflict { resolution: Resolution::KeepBoth, scope: Scope::Item };
//!         job.answer(question.id, answer)?;
//!     }
//! }
//! assert_eq!(job.wait().status, Status::Succeeded);
//! assert_eq!(std::fs::read_to_string(out.join("a.txt"))?, "old");
//! assert_eq!(std::fs::read_to_string(out.join("a (1).txt"))?, "new");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::cancel;
use crate::progress::{Event, Observer};
use crate::{Error, ErrorKind, Result};
use filetime::FileTime;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
#[cfg(test)]
use std::fs;
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Identifies a question within its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QuestionId(pub u64);

/// A question and the information needed to answer it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Identifies the question when it is answered.
    pub id: QuestionId,
    #[serde(flatten)]
    /// What is asked.
    pub kind: QuestionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "question", rename_all = "snake_case")]
#[non_exhaustive]
/// What a question asks.
///
/// # Example
///
/// ```
/// use xc_core::questions::{Answer, OnConflict, QuestionKind, Resolution, Scope, Secret};
///
/// fn answer(kind: &QuestionKind) -> Answer {
///     match kind {
///         QuestionKind::Conflict(conflict) => {
///             println!("{} is there already", conflict.path.display());
///             // For the rest of the job, but only for files that replace files, say.
///             println!("{:?}", conflict.kind());
///             Answer::Conflict { resolution: Resolution::Skip, scope: Scope::Job }
///         }
///         // Ask at most three times.
///         QuestionKind::Password { attempt, .. } if *attempt < 3 => {
///             Answer::Password { password: Secret::new("correct horse") }
///         }
///         QuestionKind::Password { .. } => Answer::Skip,
///         QuestionKind::Confirmation { message, .. } => {
///             println!("{message}");
///             Answer::Confirm { yes: false }
///         }
///         _ => Answer::Skip,
///     }
/// }
/// # let kind = QuestionKind::Password { archive: "a.zip".into(), member: None, attempt: 3, headers_encrypted: false };
/// # assert_eq!(answer(&kind), Answer::Skip);
/// # let _ = OnConflict::Ask;
/// ```
pub enum QuestionKind {
    /// Something already exists where an entry is about to be written.
    /// Answer with [`Answer::Conflict`].
    Conflict(Conflict),
    /// The archive or a member is encrypted. Answer with
    /// [`Answer::Password`] or [`Answer::Skip`].
    Password {
        /// The encrypted archive.
        archive: PathBuf,
        /// The member, or none when the archive's headers are encrypted.
        member: Option<PathBuf>,
        /// 1 for the first try; more after a wrong password.
        attempt: u32,
        /// Whether the archive's member names are encrypted too.
        headers_encrypted: bool,
    },
    /// A policy-gated action needs the user's consent. Answer with
    /// [`Answer::Confirm`].
    Confirmation {
        /// What the job would do.
        action: Action,
        /// The entry it concerns.
        path: PathBuf,
        /// What will happen, in English.
        message: String,
    },
}

/// Actions that need consent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
    /// Replace an existing archive with the completed output of a create job.
    ReplaceArchive,
    /// Extracting a file with its setuid or setgid bit.
    KeepSpecialPermissions,
    /// Following a symbolic link that leads outside the selection.
    FollowSymlink,
    /// Going past a limit against archive bombs ([`crate::job::Limits`]); the message says
    /// which, with the numbers. Yes lifts that limit for the rest of the job.
    ExceedLimit,
}

/// An entry about to be written where something already exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// The path, relative to the destination.
    pub path: PathBuf,
    /// What is there now.
    pub existing: FileState,
    /// The entry about to be written.
    pub incoming: FileState,
    /// The name "keep both" would give the incoming entry, relative to the
    /// destination.
    pub keep_both_name: PathBuf,
}

impl Conflict {
    /// What kind of conflict this is: a remembered answer only applies to
    /// conflicts of the same kind.
    pub fn kind(&self) -> ConflictKind {
        ConflictKind {
            existing: self.existing.kind,
            incoming: self.incoming.kind,
        }
    }
}

/// The kinds of the two sides of a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConflictKind {
    /// The kind of what is there now.
    pub existing: FileKind,
    /// The kind of the entry.
    pub incoming: FileKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// What a path is.
pub enum FileKind {
    /// A regular file, or a hard link to one.
    File,
    /// A directory.
    Directory,
    /// A symbolic link.
    Symlink,
    /// Anything else, such as a device or FIFO.
    Other,
}

/// One side of a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    /// What it is.
    pub kind: FileKind,
    /// Its size in bytes.
    pub size: u64,
    /// When it was last modified, when known.
    pub modified: Option<Timestamp>,
}

/// A modification time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Timestamp {
    /// Seconds since 1970-01-01 UTC.
    pub seconds: i64,
    /// Nanoseconds past the second.
    pub nanoseconds: u32,
}

impl From<FileTime> for Timestamp {
    fn from(time: FileTime) -> Self {
        Self {
            seconds: time.unix_seconds(),
            nanoseconds: time.nanoseconds(),
        }
    }
}

/// An answer to a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Answer {
    /// Settle a [`QuestionKind::Conflict`].
    Conflict {
        /// What to do.
        resolution: Resolution,
        /// Which later conflicts the resolution also settles.
        #[serde(default)]
        scope: Scope,
    },
    /// Answer a [`QuestionKind::Password`].
    Password {
        /// The password to try.
        password: Secret,
    },
    /// Skip what the question is about.
    Skip,
    /// Answer a [`QuestionKind::Confirmation`].
    Confirm {
        /// Whether the action may go ahead.
        yes: bool,
    },
}

/// What to do about a conflict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "resolution", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Resolution {
    /// Replace what exists.
    Replace,
    /// Keep what exists and leave the entry out.
    Skip,
    /// Rename what exists to a free backup name, such as `notes.txt~`, and write the entry.
    Backup,
    /// Write the entry under the question's `keep_both_name`.
    KeepBoth,
    /// Write the entry under another name in the same directory. Only for
    /// this item.
    Rename {
        /// The new file name: one component, no `/`.
        name: String,
    },
    /// Replace what exists if the entry is newer; otherwise skip.
    ReplaceIfNewer,
    /// Cancel the job.
    Cancel,
}

/// How far an answer reaches. It only ever applies to conflicts of the
/// same [`ConflictKind`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Just this conflict.
    #[default]
    Item,
    /// Conflicts in the same directory of the destination.
    Directory,
    /// Every later conflict of the job.
    Job,
}

/// What a job does about conflicts without asking: the policy of a caller
/// that does not answer questions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnConflict {
    /// Fail with `Conflict` (or record the entry as failed, when the job
    /// keeps going).
    #[default]
    Fail,
    /// Replace what exists ([`Resolution::Replace`]).
    Replace,
    /// Keep what exists ([`Resolution::Skip`]).
    Skip,
    /// Keep both ([`Resolution::KeepBoth`]).
    KeepBoth,
    /// Replace older files only ([`Resolution::ReplaceIfNewer`]).
    ReplaceIfNewer,
    /// Save the old entry under a backup name, then replace it.
    Backup,
    /// Ask the caller each time ([`QuestionKind::Conflict`]).
    Ask,
}

/// A password or other secret. Its bytes are kept out of swap where the
/// system allows it and overwritten when it is dropped, and `Debug` does
/// not show them.
///
/// # Example
///
/// ```
/// use xc_core::questions::Secret;
///
/// let secret = Secret::new("correct horse");
/// assert_eq!(secret.expose(), b"correct horse");
/// assert!(!format!("{secret:?}").contains("horse"));
/// // Nor does it get into JSON.
/// assert!(serde_json::to_string(&secret).is_err());
/// ```
pub struct Secret(crate::locked::Locked);

impl Clone for Secret {
    fn clone(&self) -> Self {
        Self(crate::locked::Locked::new(&[&self.0]))
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

impl Eq for Secret {}

impl Secret {
    /// A secret holding `bytes`.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        let bytes = zeroize::Zeroizing::new(bytes.into());
        Self(crate::locked::Locked::new(&[&bytes, &[0]]))
    }

    /// The secret's bytes. Do not keep copies of them.
    pub fn expose(&self) -> &[u8] {
        &self.0[..self.0.len() - 1]
    }

    /// Read a single password with an optional terminal newline.
    #[doc(hidden)]
    pub fn from_input(mut bytes: Vec<u8>) -> Result<Self> {
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        let secret = Self::new(bytes);
        secret.validate_password()?;
        Ok(secret)
    }

    pub(crate) fn validate_password(&self) -> Result<()> {
        let bytes = self.expose();
        if bytes.is_empty() || bytes.contains(&0) || bytes.len() > 4096 {
            return Err(Error::invalid_request(
                "archive password must contain 1 to 4096 non-NUL bytes",
            ));
        }
        Ok(())
    }

    pub(crate) fn into_archive_password(self) -> Result<Arc<Self>> {
        self.validate_password()?;
        Ok(Arc::new(self))
    }

    #[cfg(feature = "libarchive")]
    pub(crate) fn as_utf8(&self) -> Result<&str> {
        std::str::from_utf8(self.expose())
            .map_err(|_| Error::invalid_request("7z passwords must be UTF-8"))
    }

    /// The archive interface validates the bytes before passing this pointer.
    #[cfg(feature = "libarchive")]
    pub(crate) fn as_ptr(&self) -> *const libc::c_char {
        self.0.as_ptr().cast()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("secrets cannot be serialized"))
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(_: D) -> std::result::Result<Self, D::Error> {
        Err(serde::de::Error::custom("secrets cannot be deserialized"))
    }
}

/// How a started job waits for answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Give up on a question after this long and take the safe default:
    /// skip the entry, or refuse the action. None waits until answered or
    /// cancelled.
    pub timeout: Option<Duration>,
}

/// The pending question of one job, shared by the job's thread and its
/// handle.
#[derive(Default)]
pub(crate) struct Mailbox {
    state: Mutex<Pending>,
    ready: Condvar,
}

#[derive(Default)]
struct Pending {
    next: u64,
    waiting: Option<(QuestionId, QuestionKind)>,
    answer: Option<Answer>,
    /// The handle is gone: nobody will answer.
    closed: bool,
}

impl Mailbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Deliver `answer` to the question `id`, if it is the one waiting and
    /// the answer fits it.
    pub(crate) fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        let mut pending = self.lock();
        let Some((waiting, kind)) = &pending.waiting else {
            return Err(Error::invalid_request(format!(
                "question {} is not waiting for an answer",
                id.0
            )));
        };
        if *waiting != id {
            return Err(Error::invalid_request(format!(
                "question {} is not waiting for an answer",
                id.0
            )));
        }
        fits(kind, &answer)?;
        pending.answer = Some(answer);
        drop(pending);
        self.ready.notify_all();
        Ok(())
    }

    /// No answers will come: the job's handle is gone.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }
}

pub(crate) fn fits(kind: &QuestionKind, answer: &Answer) -> Result<()> {
    let fits = match (kind, answer) {
        (QuestionKind::Conflict(_), Answer::Conflict { resolution, scope }) => {
            if let Resolution::Rename { name } = resolution {
                if *scope != Scope::Item {
                    return Err(Error::invalid_request(
                        "a rename answers only this conflict; use scope \"item\"",
                    ));
                }
                single_name(name)?;
            }
            true
        }
        (QuestionKind::Password { .. }, Answer::Password { .. } | Answer::Skip) => true,
        (QuestionKind::Confirmation { .. }, Answer::Confirm { .. }) => true,
        _ => false,
    };
    if !fits {
        return Err(Error::invalid_request(
            "the answer does not fit the question",
        ));
    }
    Ok(())
}

/// Check that `name` is one plain file name.
fn single_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) if !name.contains('/') => Ok(()),
        _ => Err(Error::invalid_request(format!(
            "{name:?} is not a single file name"
        ))),
    }
}

/// The job side: asks a question and waits for its answer.
pub(crate) struct Asker {
    mailbox: Arc<Mailbox>,
    observer: Arc<dyn Observer>,
    options: Options,
}

/// How long the job sleeps between checks for cancellation while it waits.
const POLL: Duration = Duration::from_millis(50);

impl Asker {
    pub(crate) fn new(
        mailbox: Arc<Mailbox>,
        observer: Arc<dyn Observer>,
        options: Options,
    ) -> Self {
        Self {
            mailbox,
            observer,
            options,
        }
    }

    /// Ask `kind` and wait. None when the caller's timeout passed. Fails
    /// with `Cancelled` when the job is cancelled, or nobody is left to
    /// answer.
    pub(crate) fn ask(&self, kind: QuestionKind) -> Result<Option<Answer>> {
        let id = {
            let mut pending = self.mailbox.lock();
            pending.next += 1;
            let id = QuestionId(pending.next);
            pending.waiting = Some((id, kind.clone()));
            pending.answer = None;
            id
        };
        self.observer.event(Event::Question(Question { id, kind }));
        let deadline = self.options.timeout.map(|timeout| Instant::now() + timeout);
        let mut pending = self.mailbox.lock();
        loop {
            if let Some(answer) = pending.answer.take() {
                pending.waiting = None;
                return Ok(Some(answer));
            }
            let stop = |pending: &mut Pending| pending.waiting = None;
            if let Err(cancelled) = cancel::check() {
                stop(&mut pending);
                return Err(cancelled.into());
            }
            if pending.closed {
                stop(&mut pending);
                return Err(Error::new(
                    ErrorKind::Cancelled,
                    "cancelled: a question was asked and nobody is left to answer it",
                ));
            }
            let wait = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        stop(&mut pending);
                        return Ok(None);
                    }
                    POLL.min(deadline - now)
                }
                None => POLL,
            };
            pending = self
                .mailbox
                .ready
                .wait_timeout(pending, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }
}

/// The state of a path that might conflict, with what is needed to tell
/// whether it changed while a question was waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) state: FileState,
    identity: (u64, u64, i64, i64),
}

impl Snapshot {
    pub(crate) fn identity(&self) -> (u64, u64) {
        (self.identity.0, self.identity.1)
    }

    pub(crate) fn from_metadata(
        metadata: std::io::Result<cap_std::fs::Metadata>,
        path: &Path,
    ) -> Result<Option<Self>> {
        #[cfg(windows)]
        use crate::platform::MetadataExt;
        #[cfg(unix)]
        use cap_std::fs::MetadataExt;
        match metadata {
            Ok(meta) => {
                let kind = if meta.is_dir() {
                    FileKind::Directory
                } else if meta.is_file() {
                    FileKind::File
                } else if meta.file_type().is_symlink() {
                    FileKind::Symlink
                } else {
                    FileKind::Other
                };
                Ok(Some(Self {
                    state: FileState {
                        kind,
                        size: meta.len(),
                        modified: meta
                            .modified()
                            .ok()
                            .map(|time| FileTime::from_system_time(time.into_std()).into()),
                    },
                    identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
                }))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::io(error, "checking", path)),
        }
    }
}

/// The name "keep both" gives `path`: `name (1).ext`, `name (2).ext`, … —
/// the first name that the destination reports as free.
pub(crate) fn keep_both_name(
    path: &Path,
    first: u64,
    mut occupied: impl FnMut(&Path) -> Result<bool>,
) -> Result<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().unwrap_or_default().as_encoded_bytes();
    // Keep the extension of a file such as `photo.jpg`, but not of a name
    // that only starts with a dot.
    let (stem, extension) = match name.iter().rposition(|&byte| byte == b'.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, &[][..]),
    };
    for n in first.. {
        crate::check_interrupt()?;
        // SAFETY: stem and extension are split from an encoded OsStr at an ASCII boundary.
        let mut name =
            unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(stem) }.to_os_string();
        name.push(format!(" ({n})"));
        name.push(unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(extension) });
        let candidate = parent.join(name);
        if !occupied(&candidate)? {
            return Ok(candidate);
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn new_asker(mailbox: &Arc<Mailbox>, timeout: Option<Duration>) -> (Asker, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let observer: Arc<dyn Observer> = Arc::new(move |event: Event| {
            if matches!(event, Event::Question(_)) {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        (
            Asker::new(mailbox.clone(), observer, Options { timeout }),
            asked,
        )
    }

    fn password() -> QuestionKind {
        QuestionKind::Password {
            archive: "a.zip".into(),
            member: Some("secret.txt".into()),
            attempt: 1,
            headers_encrypted: false,
        }
    }

    fn confirmation() -> QuestionKind {
        QuestionKind::Confirmation {
            action: Action::KeepSpecialPermissions,
            path: "bin/tool".into(),
            message: "keep the setuid bit of bin/tool".into(),
        }
    }

    /// Ask on another thread; answer from this one once the question is up.
    fn ask_and_answer(kind: QuestionKind, answer: Answer) -> Result<Option<Answer>> {
        let mailbox = Arc::new(Mailbox::default());
        let (asker, _) = new_asker(&mailbox, None);
        let job = std::thread::spawn(move || asker.ask(kind));
        let id = loop {
            if let Some((id, _)) = &mailbox.lock().waiting {
                break *id;
            }
            std::thread::yield_now();
        };
        mailbox.answer(id, answer)?;
        job.join().unwrap()
    }

    #[test]
    fn password_questions_take_a_password_or_skip() {
        let password_answer = Answer::Password {
            password: Secret::new("hunter2"),
        };
        assert_eq!(
            ask_and_answer(password(), password_answer.clone()).unwrap(),
            Some(password_answer)
        );
        assert_eq!(
            ask_and_answer(password(), Answer::Skip).unwrap(),
            Some(Answer::Skip)
        );
    }

    #[test]
    fn confirmations_take_yes_or_no() {
        for yes in [true, false] {
            assert_eq!(
                ask_and_answer(confirmation(), Answer::Confirm { yes }).unwrap(),
                Some(Answer::Confirm { yes })
            );
        }
    }

    #[test]
    fn answers_that_do_not_fit_are_refused_and_the_question_stays() {
        let mailbox = Arc::new(Mailbox::default());
        let (asker, asked) = new_asker(&mailbox, None);
        let job = std::thread::spawn(move || asker.ask(password()));
        let id = loop {
            if let Some((id, _)) = &mailbox.lock().waiting {
                break *id;
            }
            std::thread::yield_now();
        };
        for wrong in [
            Answer::Confirm { yes: true },
            Answer::Conflict {
                resolution: Resolution::Replace,
                scope: Scope::Item,
            },
        ] {
            let error = mailbox.answer(id, wrong).unwrap_err();
            assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
        }
        let error = mailbox
            .answer(QuestionId(id.0 + 1), Answer::Skip)
            .unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
        mailbox.answer(id, Answer::Skip).unwrap();
        assert_eq!(job.join().unwrap().unwrap(), Some(Answer::Skip));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unanswered_questions_time_out_only_when_asked_to() {
        let mailbox = Arc::new(Mailbox::default());
        let (asker, _) = new_asker(&mailbox, Some(Duration::from_millis(100)));
        let started = Instant::now();
        assert_eq!(asker.ask(confirmation()).unwrap(), None);
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(mailbox.lock().waiting.is_none());

        // Without a timeout, closing the handle ends the wait.
        let mailbox = Arc::new(Mailbox::default());
        let (asker, _) = new_asker(&mailbox, None);
        let job = std::thread::spawn(move || asker.ask(password()));
        std::thread::sleep(Duration::from_millis(150));
        assert!(!job.is_finished(), "waits without a timeout");
        mailbox.close();
        let error = job.join().unwrap().unwrap_err();
        assert!(error.is_cancelled());
    }

    #[test]
    fn secrets_are_hidden_from_diagnostics_and_json() {
        let secret = Secret::new("example test password");
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        let answer = Answer::Password { password: secret };
        let error = serde_json::to_string(&answer).unwrap_err();
        assert!(!error.to_string().contains("example test password"));
        let error = serde_json::from_str::<Answer>(
            r#"{"answer":"password","password":"example test password"}"#,
        )
        .unwrap_err();
        assert!(!error.to_string().contains("example test password"));
    }

    #[test]
    fn rename_must_be_one_name_for_one_item() {
        let conflict = QuestionKind::Conflict(Conflict {
            path: "a".into(),
            existing: FileState {
                kind: FileKind::File,
                size: 1,
                modified: None,
            },
            incoming: FileState {
                kind: FileKind::File,
                size: 2,
                modified: None,
            },
            keep_both_name: "a (1)".into(),
        });
        let rename = |name: &str, scope| Answer::Conflict {
            resolution: Resolution::Rename { name: name.into() },
            scope,
        };
        assert!(fits(&conflict, &rename("b", Scope::Item)).is_ok());
        for bad in [
            rename("b", Scope::Job),
            rename("x/y", Scope::Item),
            rename("..", Scope::Item),
            rename("", Scope::Item),
        ] {
            assert!(fits(&conflict, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keep_both_names_skip_taken_ones_and_keep_extensions() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("d")).unwrap();
        fs::write(root.path().join("d/photo.jpg"), "").unwrap();
        fs::write(root.path().join("d/photo (1).jpg"), "").unwrap();
        let occupied = |path: &Path| Ok(fs::symlink_metadata(root.path().join(path)).is_ok());
        assert_eq!(
            keep_both_name(Path::new("d/photo.jpg"), 1, occupied).unwrap(),
            Path::new("d/photo (2).jpg")
        );
        assert_eq!(
            keep_both_name(Path::new(".profile"), 1, occupied).unwrap(),
            Path::new(".profile (1)")
        );
    }
}
