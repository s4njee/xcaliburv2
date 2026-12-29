//! Limits against archive bombs (EXT-4): an archive from a stranger can't fill the disk or the
//! inode table. They are on for every extraction unless the caller raises or removes them.
//!
//! Sizes are the members' declared sizes, sparse holes included, checked before a member is
//! written, so an archive whose members share their data (an overlapping ZIP) is stopped before it
//! writes a byte past the limit. Each file is then written through a bound of its declared size
//! (`EntryContent::write_file_within`), so a header that understates a member can't add more.

use crate::entry::{Entry, Kind};
use crate::resources::binary_size;
use crate::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::Path;

/// The ratio applies only past this many extracted bytes: small archives of text or zeros
/// compress far better than 1,000 to 1 and are harmless.
pub const RATIO_FLOOR: u64 = 1 << 30;

/// The most memory one decoder may ask for, by the window or dictionary its stream declares. A
/// real stream needs at most 64 MiB (xz -9) or 128 MiB (zstd's long mode); more is damage or
/// a bomb. Fixed: 7z and RAR decode through libarchive, which keeps its own limits.
pub const DECODER_MEMORY: u64 = 256 << 20;

/// What an extraction may write. `None` turns a limit off.
///
/// # Example
///
/// ```
/// use xc_core::job::{LimitTotals, Limits, limit_name};
///
/// let mut limits = Limits { members: Some(1000), ..Limits::default() };
/// println!("{}", limits.describe());
/// let bomb = LimitTotals {
///     archive_bytes: Some(1 << 20),
///     members: 1_000_000,
///     bytes: 4 << 30,
///     largest: 4096,
///     deepest: 2,
/// };
/// let limit = limits.stops_at(bomb).unwrap();
/// assert_eq!(limit, limit_name::MEMBERS);
/// // The user allows that one. There may be more.
/// limits.lift(limit);
/// let next = limits.stops_at(bomb).unwrap();
/// assert_ne!(limit, next);
/// assert!(limits.any());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// The extracted files, together, may be at most this many times the archive's size, once
    /// past [`RATIO_FLOOR`]. Default 1,000.
    pub ratio: Option<u64>,
    /// The most members to extract. Default 1,000,000.
    pub members: Option<u64>,
    /// The most path components in a member's name. Default 256.
    pub depth: Option<usize>,
    /// The most bytes all extracted files may hold. Off by default: the ratio stops bombs, and a
    /// fixed size would stop large backups.
    pub total_bytes: Option<u64>,
    /// The most bytes one file may hold. Off by default.
    pub member_bytes: Option<u64>,
    /// The extracted files may hold no more than the destination had free when extraction
    /// started. On by default.
    pub free_space: bool,
    /// Ask before going past a limit instead of failing: a frontend's prompt, or a
    /// [`crate::questions::QuestionKind::Confirmation`] about
    /// [`crate::questions::Action::ExceedLimit`]. An unanswered question fails as before. Off by
    /// default, so a job nobody watches never waits.
    pub ask: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ratio: Some(1_000),
            members: Some(1_000_000),
            depth: Some(256),
            total_bytes: None,
            member_bytes: None,
            free_space: true,
            ask: false,
        }
    }
}

impl Limits {
    /// No limits at all.
    pub const NONE: Self = Self {
        ratio: None,
        members: None,
        depth: None,
        total_bytes: None,
        member_bytes: None,
        free_space: false,
        ask: false,
    };

    /// Whether any limit is on.
    pub fn any(&self) -> bool {
        let Self {
            ratio,
            members,
            depth,
            total_bytes,
            member_bytes,
            free_space,
            ask: _,
        } = *self;
        ratio.is_some()
            || members.is_some()
            || depth.is_some()
            || total_bytes.is_some()
            || member_bytes.is_some()
            || free_space
    }

    /// Lift the limit named `limit` (one of [`name`]), after the user allowed going past it.
    pub fn lift(&mut self, limit: &str) {
        match limit {
            name::RATIO => self.ratio = None,
            name::MEMBERS => self.members = None,
            name::DEPTH => self.depth = None,
            name::MEMBER => self.member_bytes = None,
            name::TOTAL => self.total_bytes = None,
            name::FREE_SPACE => self.free_space = false,
            _ => {}
        }
    }
}

/// What an archive holds, by its declared sizes, for [`Limits::stops_at`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Totals {
    /// The archive's size in bytes, when known.
    pub archive_bytes: Option<u64>,
    /// Its members.
    pub members: u64,
    /// The bytes its files hold together.
    pub bytes: u64,
    /// The bytes of its largest file.
    pub largest: u64,
    /// The most path components in a member's name.
    pub deepest: usize,
}

impl Limits {
    /// The first limit an archive with these totals would pass when extracted, the one
    /// [`ErrorKind::LimitExceeded`] would name. The free space is left out: it depends on the
    /// destination.
    pub fn stops_at(&self, totals: Totals) -> Option<&'static str> {
        let over = |most: Option<u64>, value: u64| most.is_some_and(|most| value > most);
        if over(self.members, totals.members) {
            Some(name::MEMBERS)
        } else if self.depth.is_some_and(|most| totals.deepest > most) {
            Some(name::DEPTH)
        } else if over(self.member_bytes, totals.largest) {
            Some(name::MEMBER)
        } else if over(self.total_bytes, totals.bytes) {
            Some(name::TOTAL)
        } else if let (Some(ratio), Some(archive)) = (self.ratio, totals.archive_bytes)
            && totals.bytes > ratio_allowance(ratio, archive)
        {
            Some(name::RATIO)
        } else {
            None
        }
    }

    /// The limits in words, such as "1000× the archive's size past 1 GiB, 1000000 members".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ratio) = self.ratio {
            parts.push(format!(
                "{ratio}× the archive's size past {}",
                binary_size(RATIO_FLOOR)
            ));
        }
        if let Some(members) = self.members {
            parts.push(format!("{members} members"));
        }
        if let Some(depth) = self.depth {
            parts.push(format!("{depth} levels deep"));
        }
        if let Some(total) = self.total_bytes {
            parts.push(format!("{} in all", binary_size(total)));
        }
        if let Some(member) = self.member_bytes {
            parts.push(format!("{} per file", binary_size(member)));
        }
        if self.free_space {
            parts.push("the destination's free space".into());
        }
        if parts.is_empty() {
            "none".into()
        } else {
            parts.join(", ")
        }
    }
}

/// The bytes free to an unprivileged user on the file system holding `path`.
///
/// # Example
///
/// ```
/// let free = xc_core::job::free_bytes(std::path::Path::new("/"));
/// assert!(free.is_some());
/// assert_eq!(xc_core::job::free_bytes("/no/such/folder".as_ref()), None);
/// ```
pub fn free_bytes(path: &Path) -> Option<u64> {
    free_bytes_at(path).ok()
}

#[cfg(unix)]
pub(super) fn free_bytes_at(path: &Path) -> std::io::Result<u64> {
    let stat = rustix::fs::statvfs(path).map_err(std::io::Error::from)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(windows)]
pub(super) fn free_bytes_at(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = path.canonicalize()?;
    let directory = if path.is_dir() {
        &path
    } else {
        crate::parent_of(&path)
    };
    let mut wide: Vec<_> = directory.as_os_str().encode_wide().collect();
    if !wide.ends_with(&[u16::from(b'\\')]) {
        wide.push(u16::from(b'\\'));
    }
    wide.push(0);
    let mut free = 0;
    // SAFETY: the directory is NUL terminated and the only requested output is writable.
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(free)
}

/// The names [`ErrorKind::LimitExceeded`] gives each limit, for frontends to name their flags.
pub mod name {
    /// [`super::Limits::ratio`].
    pub const RATIO: &str = "expansion ratio";
    /// [`super::Limits::members`].
    pub const MEMBERS: &str = "member count";
    /// [`super::Limits::depth`].
    pub const DEPTH: &str = "path depth";
    /// [`super::Limits::total_bytes`].
    pub const TOTAL: &str = "extracted size";
    /// [`super::Limits::member_bytes`].
    pub const MEMBER: &str = "member size";
    /// [`super::Limits::free_space`].
    pub const FREE_SPACE: &str = "free space";
    /// [`super::DECODER_MEMORY`], which no flag raises.
    pub const DECODER_MEMORY: &str = "decoder memory";
}

fn exceeded(limit: &'static str, message: String) -> Error {
    Error::new(
        ErrorKind::LimitExceeded {
            limit: limit.into(),
        },
        message,
    )
}

/// The bytes the ratio allows for an archive of `archive` bytes.
fn ratio_allowance(ratio: u64, archive: u64) -> u64 {
    ratio.saturating_mul(archive).max(RATIO_FLOOR)
}

/// What an extraction has used of its limits.
#[derive(Debug)]
pub(crate) struct Budget {
    limits: Limits,
    /// The archive's size, when known; the ratio needs it.
    archive_bytes: Option<u64>,
    /// What the destination had free, when the free-space limit is on.
    free: Option<u64>,
    members: u64,
    bytes: u64,
}

impl Budget {
    pub(crate) fn new(limits: Limits, archive_bytes: Option<u64>, destination: &Path) -> Self {
        Self {
            limits,
            archive_bytes,
            free: limits.free_space.then(|| free_bytes(destination)).flatten(),
            members: 0,
            bytes: 0,
        }
    }

    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    /// Lift the limit an error from [`Self::admit`] named, once the user allowed going past it.
    pub(crate) fn lift(&mut self, error: &Error) {
        if let ErrorKind::LimitExceeded { limit } = error.kind() {
            self.limits.lift(limit);
        }
    }

    /// Count `entry` against the limits before it is written, or say which one it would pass.
    pub(crate) fn admit(&mut self, entry: &Entry) -> Result<()> {
        let limits = self.limits;
        if let Some(most) = limits.members
            && self.members >= most
        {
            return Err(exceeded(
                name::MEMBERS,
                format!("the archive has more than {most} members"),
            ));
        }
        if let Some(most) = limits.depth {
            let depth = entry.path.components().count();
            if depth > most {
                return Err(exceeded(
                    name::DEPTH,
                    format!("the member is {depth} levels deep, more than {most}"),
                ));
            }
        }
        let size = if matches!(entry.kind, Kind::File) {
            entry.size
        } else {
            0
        };
        if let Some(most) = limits.member_bytes
            && size > most
        {
            return Err(exceeded(
                name::MEMBER,
                format!(
                    "the member is {}, more than {} for one file",
                    binary_size(size),
                    binary_size(most)
                ),
            ));
        }
        let total = self.bytes.saturating_add(size);
        if let Some(most) = limits.total_bytes
            && total > most
        {
            return Err(exceeded(
                name::TOTAL,
                format!(
                    "extracting it would bring the files to {}, more than {}",
                    binary_size(total),
                    binary_size(most)
                ),
            ));
        }
        if limits.free_space
            && let Some(free) = self.free
            && total > free
        {
            return Err(exceeded(
                name::FREE_SPACE,
                format!(
                    "extracting it would bring the files to {}, more than the {} free at the \
                     destination",
                    binary_size(total),
                    binary_size(free)
                ),
            ));
        }
        if let (Some(ratio), Some(archive)) = (limits.ratio, self.archive_bytes)
            && total > ratio_allowance(ratio, archive)
        {
            return Err(exceeded(
                name::RATIO,
                format!(
                    "extracting it would bring the files to {}, more than {ratio} times the \
                     archive's {}",
                    binary_size(total),
                    binary_size(archive)
                ),
            ));
        }
        self.members += 1;
        self.bytes = total;
        Ok(())
    }

    /// The most one stream of `archive` compressed bytes may decode to, for a raw compressed file
    /// that is staged before it is known how big it is.
    pub(crate) fn stream_allowance(limits: Limits, archive: Option<u64>) -> Option<u64> {
        let by_ratio = limits
            .ratio
            .zip(archive)
            .map(|(ratio, archive)| ratio_allowance(ratio, archive));
        [by_ratio, limits.total_bytes, limits.member_bytes]
            .into_iter()
            .flatten()
            .min()
    }
}

/// Asks whether a decode may go past the allowance it was given, with what to tell the user.
pub(crate) type StreamPrompt<'a> = dyn FnMut(&str) -> Result<bool> + 'a;

/// A writer that refuses to pass `allowance` bytes: decoding a raw compressed file stops within
/// one buffer of the limit, or asks first when it has a prompt.
pub(crate) struct Capped<'a, 'b, W> {
    pub(crate) inner: W,
    pub(crate) allowance: u64,
    pub(crate) written: u64,
    pub(crate) ask: Option<&'a mut StreamPrompt<'b>>,
}

impl<'a, 'b, W> Capped<'a, 'b, W> {
    pub(crate) fn new(
        inner: W,
        allowance: Option<u64>,
        ask: Option<&'a mut StreamPrompt<'b>>,
    ) -> Self {
        Self {
            inner,
            allowance: allowance.unwrap_or(u64::MAX),
            written: 0,
            ask,
        }
    }
}

impl<W: Write> Write for Capped<'_, '_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.written.saturating_add(bytes.len() as u64) > self.allowance {
            let stop = CappedError(self.allowance);
            let allowed = match self.ask.take() {
                Some(ask) => ask(&stop.to_string()).map_err(io::Error::other)?,
                None => false,
            };
            if !allowed {
                return Err(io::Error::other(stop));
            }
            self.allowance = u64::MAX;
        }
        let n = self.inner.write(bytes)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The error [`Capped`] gives, found again in the chain by [`capped_error`].
#[derive(Debug)]
pub(crate) struct CappedError(u64);

impl std::fmt::Display for CappedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the compressed file decodes to more than {}",
            binary_size(self.0)
        )
    }
}

impl std::error::Error for CappedError {}

/// The allowance of the [`Capped`] writer that stopped `error`, if one did.
fn capped_allowance(error: &Error) -> Option<u64> {
    error.causes().find_map(|cause| {
        let capped = cause.downcast_ref::<CappedError>().or_else(|| {
            (cause.downcast_ref::<io::Error>())
                .and_then(io::Error::get_ref)
                .and_then(|inner| inner.downcast_ref::<CappedError>())
        });
        capped.map(|CappedError(allowance)| *allowance)
    })
}

/// Turn a decode that [`Capped`] stopped into a `LimitExceeded` error naming the ratio or size.
pub(crate) fn capped_error(error: Error, limits: Limits, archive: Option<u64>) -> Error {
    let Some(allowance) = capped_allowance(&error) else {
        return error;
    };
    let by_ratio = limits
        .ratio
        .zip(archive)
        .map(|(ratio, archive)| ratio_allowance(ratio, archive));
    let limit = if by_ratio == Some(allowance) {
        name::RATIO
    } else if limits.total_bytes == Some(allowance) {
        name::TOTAL
    } else {
        name::MEMBER
    };
    exceeded(limit, CappedError(allowance).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file(path: &str, size: u64) -> Entry {
        Entry {
            path: PathBuf::from(path),
            kind: Kind::File,
            size,
            mode: 0o644,
            mtime: None,
        }
    }

    fn limit(error: Error) -> String {
        match error.kind() {
            ErrorKind::LimitExceeded { limit } => limit.clone(),
            other => panic!("{other:?}"),
        }
    }

    const RATIO_ONLY: Limits = Limits {
        ratio: Some(1_000),
        ..Limits::NONE
    };

    #[test]
    fn free_space_bounds_the_files_and_an_allowed_limit_is_lifted() {
        let dir = tempfile::tempdir().unwrap();
        // Well past what is free, which changes while the test runs.
        let huge = free_bytes(dir.path()).unwrap() * 2 + 1;
        let mut budget = Budget::new(Limits::default(), Some(u64::MAX / 2000), dir.path());
        let error = budget.admit(&file("huge", huge)).unwrap_err();
        assert!(
            error.to_string().contains("free at the destination"),
            "{error}"
        );
        budget.lift(&error);
        assert!(!budget.limits().free_space);
        budget.admit(&file("huge", huge)).unwrap();
        assert!(Limits::default().any() && !Limits::NONE.any());
    }

    #[test]
    fn a_capped_stream_asks_once_and_goes_on_when_allowed() {
        let mut asked = Vec::new();
        let mut yes = |message: &str| {
            asked.push(message.to_owned());
            Ok(true)
        };
        let mut out = Capped::new(Vec::new(), Some(4), Some(&mut yes));
        out.write_all(b"123456789").unwrap();
        out.write_all(b"more").unwrap();
        drop(out);
        assert_eq!(asked, ["the compressed file decodes to more than 4 B"]);
        let mut no = |_: &str| Ok(false);
        let mut out = Capped::new(Vec::new(), Some(4), Some(&mut no));
        assert!(out.write_all(b"123456789").is_err());
        assert!(out.inner.is_empty());
    }

    #[test]
    fn totals_name_the_limit_extraction_would_stop_at() {
        let limits = Limits::default();
        let totals = Totals {
            archive_bytes: Some(1 << 20),
            members: 3,
            bytes: 2 << 30,
            largest: 2 << 30,
            deepest: 2,
        };
        assert_eq!(limits.stops_at(totals), Some(name::RATIO));
        let deep = Totals {
            deepest: 300,
            ..totals
        };
        assert_eq!(limits.stops_at(deep), Some(name::DEPTH));
        assert_eq!(Limits::NONE.stops_at(deep), None);
        assert_eq!(Limits::NONE.describe(), "none");
        assert_eq!(
            limits.describe(),
            "1000× the archive's size past 1 GiB, 1000000 members, 256 levels deep, the \
             destination's free space"
        );
    }

    #[test]
    fn the_ratio_stops_a_bomb_once_past_the_floor() {
        // 1 MiB of archive may expand to 1 GiB (the floor), not past it.
        let mut budget = Budget::new(RATIO_ONLY, Some(1 << 20), Path::new("/"));
        budget.admit(&file("a", RATIO_FLOOR - 10)).unwrap();
        budget.admit(&file("b", 10)).unwrap();
        let error = budget.admit(&file("c", 1)).unwrap_err();
        assert_eq!(limit(error), name::RATIO);
        // 10 GiB of archive may expand to 10 TB.
        let mut budget = Budget::new(RATIO_ONLY, Some(10 << 30), Path::new("/"));
        budget.admit(&file("big", 5 << 40)).unwrap();
        // Unknown archive size: no ratio.
        let mut budget = Budget::new(RATIO_ONLY, None, Path::new("/"));
        budget.admit(&file("big", u64::MAX)).unwrap();
    }

    #[test]
    fn members_depth_and_sizes_are_counted() {
        let limits = Limits {
            members: Some(2),
            depth: Some(3),
            total_bytes: Some(100),
            member_bytes: Some(60),
            ratio: None,
            ..Limits::NONE
        };
        let mut budget = Budget::new(limits, None, Path::new("/"));
        assert_eq!(
            limit(budget.admit(&file("a/b/c/d", 1)).unwrap_err()),
            name::DEPTH
        );
        assert_eq!(
            limit(budget.admit(&file("a", 61)).unwrap_err()),
            name::MEMBER
        );
        budget.admit(&file("a", 60)).unwrap();
        assert_eq!(
            limit(budget.admit(&file("b", 41)).unwrap_err()),
            name::TOTAL
        );
        budget.admit(&file("b", 40)).unwrap();
        assert_eq!(
            limit(budget.admit(&file("c", 0)).unwrap_err()),
            name::MEMBERS
        );
        let mut open = Budget::new(Limits::NONE, Some(1), Path::new("/"));
        for _ in 0..3 {
            open.admit(&file("x/y/z/w", u64::MAX / 4)).unwrap();
        }
    }

    #[test]
    fn a_capped_stream_stops_within_one_buffer() {
        let mut out = Capped::new(Vec::new(), Some(10), None);
        out.write_all(b"12345").unwrap();
        let error = out.write_all(b"678901").unwrap_err();
        let error = capped_error(Error::from(error), Limits::default(), Some(0));
        assert!(out.inner.len() <= 10);
        assert_eq!(limit(error), name::MEMBER);
        assert_eq!(
            Budget::stream_allowance(Limits::default(), Some(1 << 20)),
            Some(RATIO_FLOOR)
        );
        assert_eq!(Budget::stream_allowance(Limits::NONE, Some(1)), None);
    }
}
