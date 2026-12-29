//! Thin libarchive adapter for ZIP, 7z, and RAR. Disk extraction stays in Rust.
use crate::archive::{MODE_DIR, MODE_FILE, MODE_LINK, member_bytes, stored_member_bytes};
use crate::browse::Source;
use crate::browse::exact_names::{self, ExactNames};
use crate::entry::{Entry, Kind, Source as InputSource};
use crate::error::{Context, Result, fail, require};
use crate::progress::Progress;
use crate::{Error, ErrorKind};
use filetime::FileTime;
#[cfg(unix)]
use libc::mode_t as Mode;
use libc::{c_char, c_int, c_long, c_uint, c_void, time_t};
#[cfg(windows)]
type Mode = u16;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
#[cfg(feature = "rar-create")]
use std::fs;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(all(unix, feature = "rar-create"))]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(feature = "rar-create")]
use std::process::{Command, Stdio};
use std::ptr::{self, NonNull};
use std::sync::Arc;
#[cfg(feature = "rar-create")]
use std::time::Duration;

pub use crate::archive::Container as Format;

#[repr(C)]
struct Archive {
    _opaque: [u8; 0],
}
#[repr(C)]
struct ArchiveEntry {
    _opaque: [u8; 0],
}

/// The version of libarchive in use and of the libraries that it was built with, such as
/// `libarchive 3.8.1 zlib/1.2.12 liblzma/5.4.3 bz2lib/1.0.8`.
pub(crate) fn version() -> String {
    // SAFETY: it returns a string that stays, or null.
    let text = unsafe { archive_version_details() };
    if text.is_null() {
        return "libarchive".into();
    }
    // SAFETY: as above, and it ends with NUL.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

type SimpleCb = unsafe extern "C" fn(*mut Archive, *mut c_void) -> c_int;
type WriteCb = unsafe extern "C" fn(*mut Archive, *mut c_void, *const c_void, usize) -> isize;
type ReadCb = unsafe extern "C" fn(*mut Archive, *mut c_void, *mut *const c_void) -> isize;
type SkipCb = unsafe extern "C" fn(*mut Archive, *mut c_void, i64) -> i64;
type SeekCb = unsafe extern "C" fn(*mut Archive, *mut c_void, i64, c_int) -> i64;

unsafe extern "C" {
    fn archive_version_details() -> *const c_char;
    fn archive_error_string(a: *mut Archive) -> *const c_char;
    fn archive_errno(a: *mut Archive) -> c_int;
    fn archive_read_new() -> *mut Archive;
    fn archive_read_free(a: *mut Archive) -> c_int;
    fn archive_read_close(a: *mut Archive) -> c_int;
    fn archive_read_add_passphrase(a: *mut Archive, value: *const c_char) -> c_int;
    fn archive_write_set_passphrase(a: *mut Archive, value: *const c_char) -> c_int;
    fn archive_read_support_format_ar(a: *mut Archive) -> c_int;
    fn archive_read_support_format_cab(a: *mut Archive) -> c_int;
    fn archive_read_support_format_cpio(a: *mut Archive) -> c_int;
    fn archive_read_support_format_iso9660(a: *mut Archive) -> c_int;
    fn archive_read_support_format_lha(a: *mut Archive) -> c_int;
    fn archive_read_support_format_tar(a: *mut Archive) -> c_int;
    fn archive_read_support_format_xar(a: *mut Archive) -> c_int;
    fn archive_read_support_filter_all(a: *mut Archive) -> c_int;
    fn archive_read_support_format_zip(a: *mut Archive) -> c_int;
    #[cfg(target_os = "macos")]
    fn archive_read_set_format_option(
        a: *mut Archive,
        module: *const c_char,
        key: *const c_char,
        value: *const c_char,
    ) -> c_int;
    #[cfg(target_os = "macos")]
    fn archive_entry_mac_metadata(entry: *mut ArchiveEntry, size: *mut usize) -> *const c_void;
    fn archive_read_support_format_7zip(a: *mut Archive) -> c_int;
    fn archive_read_support_format_rar(a: *mut Archive) -> c_int;
    fn archive_read_support_format_rar5(a: *mut Archive) -> c_int;
    fn archive_read_next_header(a: *mut Archive, e: *mut *mut ArchiveEntry) -> c_int;
    fn archive_read_data(a: *mut Archive, buffer: *mut c_void, len: usize) -> isize;
    fn archive_write_new() -> *mut Archive;
    fn archive_write_free(a: *mut Archive) -> c_int;
    fn archive_write_fail(a: *mut Archive) -> c_int;
    fn archive_write_close(a: *mut Archive) -> c_int;
    fn archive_write_set_format_zip(a: *mut Archive) -> c_int;
    fn archive_write_set_format_option(
        a: *mut Archive,
        module: *const c_char,
        key: *const c_char,
        value: *const c_char,
    ) -> c_int;
    fn archive_write_set_bytes_per_block(a: *mut Archive, size: c_int) -> c_int;
    fn archive_write_open2(
        a: *mut Archive,
        client: *mut c_void,
        open: Option<SimpleCb>,
        write: WriteCb,
        close: Option<SimpleCb>,
        free: Option<SimpleCb>,
    ) -> c_int;
    fn archive_write_header(a: *mut Archive, e: *mut ArchiveEntry) -> c_int;
    fn archive_write_data(a: *mut Archive, buffer: *const c_void, len: usize) -> isize;
    fn archive_write_finish_entry(a: *mut Archive) -> c_int;

    fn archive_entry_new() -> *mut ArchiveEntry;
    fn archive_entry_free(e: *mut ArchiveEntry);
    fn archive_entry_pathname(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_pathname_utf8(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_symlink(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_symlink_utf8(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_hardlink(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_hardlink_utf8(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_filetype(e: *mut ArchiveEntry) -> Mode;
    fn archive_entry_perm(e: *mut ArchiveEntry) -> Mode;
    fn archive_entry_is_encrypted(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_size(e: *mut ArchiveEntry) -> i64;
    fn archive_entry_mtime_is_set(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_mtime(e: *mut ArchiveEntry) -> time_t;
    fn archive_entry_mtime_nsec(e: *mut ArchiveEntry) -> c_long;
    fn archive_entry_set_pathname(e: *mut ArchiveEntry, path: *const c_char);
    fn archive_entry_set_symlink(e: *mut ArchiveEntry, path: *const c_char);
    fn archive_entry_set_filetype(e: *mut ArchiveEntry, kind: c_uint);
    fn archive_entry_set_perm(e: *mut ArchiveEntry, mode: Mode);
    fn archive_entry_set_size(e: *mut ArchiveEntry, size: i64);
    fn archive_entry_set_uid(e: *mut ArchiveEntry, id: i64);
    fn archive_entry_set_gid(e: *mut ArchiveEntry, id: i64);
    fn archive_entry_set_mtime(e: *mut ArchiveEntry, seconds: time_t, nanoseconds: c_long);
    fn archive_read_support_format_zip_seekable(a: *mut Archive) -> c_int;
    fn archive_read_set_callback_data(a: *mut Archive, data: *mut c_void) -> c_int;
    fn archive_read_set_read_callback(a: *mut Archive, callback: ReadCb) -> c_int;
    fn archive_read_set_skip_callback(a: *mut Archive, callback: SkipCb) -> c_int;
    fn archive_read_set_seek_callback(a: *mut Archive, callback: SeekCb) -> c_int;
    fn archive_read_open1(a: *mut Archive) -> c_int;
    fn archive_format_name(a: *mut Archive) -> *const c_char;
    fn archive_entry_uid(e: *mut ArchiveEntry) -> i64;
    fn archive_entry_gid(e: *mut ArchiveEntry) -> i64;
    fn archive_entry_uname_utf8(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_gname_utf8(e: *mut ArchiveEntry) -> *const c_char;
    fn archive_entry_atime_is_set(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_atime(e: *mut ArchiveEntry) -> time_t;
    fn archive_entry_atime_nsec(e: *mut ArchiveEntry) -> c_long;
    fn archive_entry_ctime_is_set(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_ctime(e: *mut ArchiveEntry) -> time_t;
    fn archive_entry_ctime_nsec(e: *mut ArchiveEntry) -> c_long;
    fn archive_entry_birthtime_is_set(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_birthtime(e: *mut ArchiveEntry) -> time_t;
    fn archive_entry_birthtime_nsec(e: *mut ArchiveEntry) -> c_long;
    fn archive_entry_size_is_set(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_is_data_encrypted(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_is_metadata_encrypted(e: *mut ArchiveEntry) -> c_int;
    fn archive_entry_sparse_count(e: *mut ArchiveEntry) -> c_int;
}

// Thread safety: libarchive handles are not thread-safe, so each job owns
// its own `struct archive` and never shares it. The raw pointers inside
// these wrappers make them neither `Send` nor `Sync`, so the compiler keeps
// a handle on the thread that created it. Character conversion uses a
// per-thread locale (`Utf8Locale`), never the process locale.
struct Reader(NonNull<Archive>);
struct Writer(NonNull<Archive>);
struct OwnedEntry(NonNull<ArchiveEntry>);

// Libarchive performs character conversion with the calling thread's C locale.
// Rust's Unix paths are bytes, and the process C locale can remain ASCII even
// when the shell is using UTF-8. Do not change the locale of other threads.
#[cfg(unix)]
struct Utf8Locale {
    selected: libc::locale_t,
    previous: libc::locale_t,
    // The LC_ALL value for the rar helper.
    #[cfg_attr(not(feature = "rar-create"), allow(dead_code))]
    name: &'static str,
}

#[cfg(unix)]
impl Utf8Locale {
    fn select() -> Result<Self> {
        for name in [c"C.UTF-8", c"en_US.UTF-8", c"UTF-8"] {
            // SAFETY: name is a static C string. The locale stays live until drop.
            let selected =
                unsafe { libc::newlocale(libc::LC_CTYPE_MASK, name.as_ptr(), ptr::null_mut()) };
            if !selected.is_null() {
                let previous = unsafe { libc::uselocale(selected) };
                if !previous.is_null() {
                    return Ok(Self {
                        selected,
                        previous,
                        name: name.to_str()?,
                    });
                }
                unsafe { libc::freelocale(selected) };
            }
        }
        fail!(
            ErrorKind::HelperMissing {
                helper: "UTF-8 locale"
            },
            "ZIP, 7z and RAR require an installed UTF-8 locale"
        )
    }
}

#[cfg(unix)]
impl Drop for Utf8Locale {
    fn drop(&mut self) {
        // SAFETY: Restore the previous thread-local locale before freeing our locale.
        unsafe {
            libc::uselocale(self.previous);
            libc::freelocale(self.selected);
        }
    }
}

#[cfg(windows)]
struct Utf8Locale {
    _guard: xx_archive::locale_windows::Utf8Locale,
}

#[cfg(windows)]
impl Utf8Locale {
    fn select() -> Result<Self> {
        let _guard = xx_archive::locale_windows::Utf8Locale::enter()
            .context("could not select the Windows UTF-8 locale for libarchive")?;
        Ok(Self { _guard })
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: Each wrapper owns one live libarchive handle.
        unsafe {
            archive_read_free(self.0.as_ptr());
        }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: Prevent implicit finalization on error, then free the owned handle.
        unsafe {
            archive_write_fail(self.0.as_ptr());
            archive_write_free(self.0.as_ptr());
        }
    }
}
impl Drop for OwnedEntry {
    fn drop(&mut self) {
        // SAFETY: The entry was created by archive_entry_new and is not retained by the writer.
        unsafe {
            archive_entry_free(self.0.as_ptr());
        }
    }
}

fn message(a: NonNull<Archive>) -> String {
    // SAFETY: Borrow the error string from a live handle and copy it immediately.
    unsafe {
        let ptr = archive_error_string(a.as_ptr());
        if ptr.is_null() {
            "libarchive error".into()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

fn failure(a: NonNull<Archive>) -> io::Error {
    io::Error::other(message(a))
}

/// Error numbers with which libarchive reports a failed read of the file
/// itself. It reports problems with the archive's contents with its own
/// codes, which vary between builds.
#[cfg(unix)]
const IO_ERRNOS: [c_int; 13] = [
    libc::EIO,
    libc::EINTR,
    libc::ENOSPC,
    libc::EDQUOT,
    libc::EACCES,
    libc::EPERM,
    libc::ENOENT,
    libc::EISDIR,
    libc::EBADF,
    libc::ENXIO,
    libc::ENODEV,
    libc::ESTALE,
    libc::ENOMEM,
];

fn io_errno(errno: c_int) -> Option<io::ErrorKind> {
    #[cfg(unix)]
    return IO_ERRNOS
        .contains(&errno)
        .then(|| io::Error::from_raw_os_error(errno).kind());
    // MSVC errno values are not Win32 error codes.
    #[cfg(windows)]
    match errno {
        libc::EINTR => Some(io::ErrorKind::Interrupted),
        libc::ENOSPC => Some(io::ErrorKind::StorageFull),
        libc::EACCES | libc::EPERM => Some(io::ErrorKind::PermissionDenied),
        libc::ENOENT => Some(io::ErrorKind::NotFound),
        libc::ENOMEM => Some(io::ErrorKind::OutOfMemory),
        libc::EIO | libc::EBADF | libc::ENXIO | libc::ENODEV => Some(io::ErrorKind::Other),
        _ => None,
    }
}

/// A failure while reading an archive: an I/O error when libarchive's read
/// of the file failed, otherwise a problem with the archive's contents.
fn read_failure(a: NonNull<Archive>) -> io::Error {
    let message = message(a);
    let lower = message.to_ascii_lowercase();
    let password_error =
        if lower.contains("incorrect passphrase") || lower.contains("incorrect password") {
            Some((
                ErrorKind::WrongPassword,
                "the archive password was incorrect",
            ))
        } else if lower.contains("passphrase required") || lower.contains("password required") {
            Some((
                if crate::archive_secret::current().is_some() {
                    ErrorKind::WrongPassword
                } else {
                    ErrorKind::PasswordRequired
                },
                "this archive needs the correct password",
            ))
        } else if (lower.contains("encrypted") || lower.contains("encryption"))
            && (lower.contains("not supported") || lower.contains("unsupported"))
        {
            Some((
                ErrorKind::UnsupportedMethod {
                    method: "encryption".into(),
                },
                "this libarchive build cannot decrypt this format",
            ))
        } else {
            None
        };
    if let Some((kind, reason)) = password_error {
        return io::Error::other(Error::new(kind, reason));
    }
    if let Some(method) = message.strip_prefix(UNKNOWN_METHOD) {
        // " (98: ppmd-8)"
        let method = method.trim_matches([' ', '(', ')']);
        let method = method.split_once(": ").map_or(method, |(_, name)| name);
        return io::Error::other(Error::new(
            ErrorKind::UnsupportedMethod {
                method: method.into(),
            },
            message,
        ));
    }
    // SAFETY: Reads the error number of a live handle.
    let errno = unsafe { archive_errno(a.as_ptr()) };
    let kind = if let Some(kind) = io_errno(errno) {
        kind
    } else if message.starts_with("Truncated") {
        io::ErrorKind::UnexpectedEof
    } else {
        io::ErrorKind::InvalidData
    };
    io::Error::new(kind, message)
}

fn status(a: NonNull<Archive>, code: c_int) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(failure(a)) }
}

fn read_status(a: NonNull<Archive>, code: c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(read_failure(a))
    }
}

unsafe fn path(ptr: *const c_char) -> Option<PathBuf> {
    // SAFETY: The caller must provide a null pointer or a valid NUL-terminated string.
    (!ptr.is_null()).then(|| unsafe {
        PathBuf::from(crate::platform::os_string(CStr::from_ptr(ptr).to_bytes()))
    })
}

/// The current entry's data, from a source reader.
struct EntryData<'r, 'a> {
    reader: &'r mut SourceReader<'a>,
    /// Where to look for a ZIP member that libarchive can't decode, until its first bytes are read.
    other: Option<(&'r mut Others<'a>, &'r Path)>,
    /// That member.
    instead: Option<crate::browse::MemberReader>,
    uid: Option<u64>,
    #[cfg(target_os = "macos")]
    mac_metadata: Option<Vec<u8>>,
}

impl Read for EntryData<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(reader) = &mut self.instead {
            return reader.read(buf);
        }
        let result = self.reader.read(buf);
        let Some((others, path)) = self.other.take() else {
            return result;
        };
        match result {
            Err(error) if error.to_string().contains(UNKNOWN_METHOD) => {
                let Some(reader) = others.open(path).map_err(io::Error::other)? else {
                    return Err(error);
                };
                self.instead.insert(reader).read(buf)
            }
            result => result,
        }
    }
}

/// What libarchive says about a method that it was built without, or doesn't have at all, such as
/// Deflate64.
const UNKNOWN_METHOD: &str = "Unsupported ZIP compression method";

/// The members of a ZIP by their names, for those that libarchive can't decode.
struct Others<'a> {
    source: &'a Arc<dyn Source>,
    stored_names: bool,
    index: Option<Index>,
}

/// An archive, and its files. One whose name another one has too can't be told from it.
type Index = (
    crate::browse::ArchiveIndex,
    HashMap<PathBuf, Option<crate::browse::EntryId>>,
);

impl Others<'_> {
    fn open(&mut self, path: &Path) -> Result<Option<crate::browse::MemberReader>> {
        if self.index.is_none() {
            let index = crate::browse::ArchiveIndex::open_source(
                Path::new(""),
                self.source.clone(),
                None,
                &crate::browse::OpenOptions::new(),
            )?;
            let mut files = HashMap::new();
            for info in index.entries() {
                let name = if self.stored_names {
                    crate::job::selection::raw_path(&info.raw_name)
                } else {
                    index.path_on_disk(&info)
                };
                files
                    .entry(name)
                    .and_modify(|id| *id = None)
                    .or_insert(Some(info.id));
            }
            self.index = Some((index, files));
        }
        let (index, files) = self.index.as_ref().expect("made above");
        match files.get(path) {
            Some(&Some(id)) => index.read(id).map(Some),
            _ => Ok(None),
        }
    }
}

impl crate::entry::EntryContent for EntryData<'_, '_> {
    fn extras(&self) -> crate::entry::Extras {
        crate::entry::Extras {
            uid: self.uid,
            attributes: false,
        }
    }

    #[cfg(target_os = "macos")]
    fn take_macos_metadata(&mut self) -> Option<Vec<u8>> {
        self.mac_metadata.take()
    }
}

#[cfg(target_os = "macos")]
fn zip_metadata(reader: NonNull<Archive>, restore: bool) -> Result<()> {
    let value = if restore { c"1".as_ptr() } else { ptr::null() };
    // SAFETY: the ZIP reader is configured and has not opened its input.
    let code = unsafe {
        archive_read_set_format_option(reader.as_ptr(), c"zip".as_ptr(), c"mac-ext".as_ptr(), value)
    };
    read_status(reader, code)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_mac_metadata(entry: NonNull<ArchiveEntry>) -> Result<Option<Vec<u8>>> {
    let mut size = 0;
    // SAFETY: The entry is current and the output length is writable.
    let data = unsafe { archive_entry_mac_metadata(entry.as_ptr(), &mut size) };
    if data.is_null() || size == 0 {
        return Ok(None);
    }
    crate::limits::check(
        size as u64,
        crate::macos_metadata::MAXIMUM_BYTES,
        "AppleDouble metadata bytes",
    )?;
    // SAFETY: libarchive provides a readable buffer of this length until the
    // current header is released. Its length is bounded above.
    Ok(Some(
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) }.to_vec(),
    ))
}

/// One entry's metadata, as libarchive reports it, for the archive index.
pub(crate) struct Scanned<'a> {
    pub name: &'a [u8],
    pub kind: Kind,
    pub size: Option<u64>,
    pub mode: u32,
    /// Owner ids. libarchive cannot tell a stored zero from none, so they
    /// are only given with an owner name or when not zero.
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub user: Option<&'a [u8]>,
    pub group: Option<&'a [u8]>,
    /// Modified, accessed, changed and created.
    pub times: [Option<(i64, u32)>; 4],
    pub encrypted: bool,
    pub encrypted_metadata: bool,
    pub sparse: bool,
}

/// What libarchive says about the whole archive.
pub(crate) struct ScanFacts {
    /// libarchive's name for the format, such as "RAR5".
    pub format_name: Option<String>,
}

/// What libarchive's callbacks read from: a browse source, through
/// positioned reads, so that readers never share a file offset.
struct Client<'a> {
    source: &'a dyn Source,
    position: u64,
    buffer: Vec<u8>,
    /// Why a callback failed: libarchive only learns that it did.
    error: Option<io::Error>,
}

unsafe extern "C" fn read_source(
    _: *mut Archive,
    client: *mut c_void,
    buffer: *mut *const c_void,
) -> isize {
    // SAFETY: client is the Client this reader was opened with, alive
    // until the reader is freed.
    let client = unsafe { &mut *client.cast::<Client<'_>>() };
    if let Err(error) = crate::check_interrupt() {
        client.error = Some(error);
        return -1;
    }
    match client.source.read_at(&mut client.buffer, client.position) {
        Ok(n) => {
            client.position += n as u64;
            // SAFETY: libarchive gave a valid out pointer.
            unsafe { *buffer = client.buffer.as_ptr().cast() };
            n as isize
        }
        Err(error) => {
            client.error = Some(error);
            -1
        }
    }
}

unsafe extern "C" fn skip_source(_: *mut Archive, client: *mut c_void, request: i64) -> i64 {
    // SAFETY: as in read_source.
    let client = unsafe { &mut *client.cast::<Client<'_>>() };
    let room = client.source.len().saturating_sub(client.position);
    let skipped = (request.max(0) as u64).min(room);
    client.position += skipped;
    skipped as i64
}

unsafe extern "C" fn seek_source(
    _: *mut Archive,
    client: *mut c_void,
    offset: i64,
    whence: c_int,
) -> i64 {
    // SAFETY: as in read_source.
    let client = unsafe { &mut *client.cast::<Client<'_>>() };
    let base = match whence {
        libc::SEEK_SET => 0,
        libc::SEEK_CUR => client.position as i64,
        libc::SEEK_END => client.source.len() as i64,
        _ => return -30,
    };
    match base.checked_add(offset) {
        Some(position) if position >= 0 => {
            client.position = position as u64;
            position
        }
        _ => -30, // ARCHIVE_FATAL
    }
}

/// A libarchive reader over a browse source. The reader is freed before
/// the client it reads through.
struct SourceReader<'a> {
    reader: Reader,
    /// Whether a wrong start means that this is no archive, and not that it is damaged.
    unsure: bool,
    format: Format,
    /// How many headers were read, so that the current entry is the last of them.
    headers: u32,
    /// Whether nothing of the current entry was read yet.
    is_untouched: bool,
    /// Read what is left of an entry before the next header, and don't have it skipped.
    reads_all: bool,
    client: Box<Client<'a>>,
}

impl<'a> SourceReader<'a> {
    /// Go to the next entry. None at the end. The entry is valid until the next call, and until its
    /// data is read.
    fn next_header(&mut self) -> Result<Option<NonNull<ArchiveEntry>>> {
        if self.reads_all && self.headers > 0 {
            self.read_rest();
        }
        let mut raw = ptr::null_mut();
        // SAFETY: a live handle, and a place for the entry pointer.
        let result = unsafe { archive_read_next_header(self.reader.0.as_ptr(), &mut raw) };
        if result == 1 {
            return Ok(None); // ARCHIVE_EOF
        }
        if let Err(error) = self.failure(result) {
            // The target of a symlink is data, which is read with the header.
            if !self.lost_its_place(&error) {
                return Err(error);
            }
            *self = self.reopen()?;
            return self.next_header();
        }
        self.headers += 1;
        self.is_untouched = true;
        Ok(NonNull::new(raw))
    }

    /// Read what is left of the current entry. Damage in it is no reason to stop: when the entries
    /// after it can't be read either, they say so.
    fn read_rest(&mut self) {
        let mut buffer = vec![0u8; 64 * 1024];
        // SAFETY: a live handle, and a buffer that is writable for its length.
        while unsafe {
            archive_read_data(
                self.reader.0.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        } > 0
        {}
    }

    /// Whether [`Self::reopen`] can help.
    fn lost_its_place(&self, error: &dyn std::fmt::Display) -> bool {
        !self.reads_all
            && self.headers > 0
            && self.format == Format::SevenZip
            && error.to_string().contains("Truncated 7-Zip file body")
    }

    /// Open the archive again and go to the same entry, reading the ones before it.
    ///
    /// libarchive's 7z reader (3.7.4 at least) loses its place in a solid block when what it skipped
    /// ends at a multiple of 64 KiB, and calls the archive truncated. It doesn't when all is read.
    /// Skipping is what makes the entries of other blocks cheap to pass, so it is tried first.
    fn reopen(&self) -> Result<SourceReader<'a>> {
        let mut reader = open_source(self.client.source, self.format, false, false)?;
        reader.reads_all = true;
        for _ in 0..self.headers {
            crate::check_interrupt()?;
            reader
                .next_header()?
                .ok_or_else(|| Error::source_changed("the archive became shorter"))?;
        }
        Ok(reader)
    }

    fn read_data(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let a = self.reader.0;
        // SAFETY: The reader is borrowed for this entry and buf is writable for its stated size.
        let n = unsafe { archive_read_data(a.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            Err(self.client.error.take().unwrap_or_else(|| read_failure(a)))
        } else {
            Ok(n as usize)
        }
    }

    /// The error behind a failed libarchive call: a callback's own, such as
    /// a cancellation, before libarchive's message.
    fn failure(&mut self, code: c_int) -> Result<()> {
        if code == 0 {
            return Ok(());
        }
        if let Some(error) = self.client.error.take() {
            return Err(error.into());
        }
        let result = read_status(self.reader.0, code);
        if self.unsure
            && let Err(error) = &result
            && error.to_string() == "Unrecognized archive format"
        {
            // Such as a single file that `lzma` or `compress` made.
            return Err(Error::new(
                ErrorKind::NotAnArchive,
                "there is no archive in it, or none that xc can read",
            ));
        }
        result.map_err(Into::into)
    }
}

/// Reads the data of the current entry.
impl Read for SourceReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let is_untouched = std::mem::replace(&mut self.is_untouched, false);
        match self.read_data(buf) {
            Err(error) if is_untouched && self.headers > 1 && self.lost_its_place(&error) => {
                *self = self.reopen().map_err(io::Error::other)?;
                self.is_untouched = false;
                self.read_data(buf)
            }
            result => result,
        }
    }
}

fn open_source(
    source: &dyn Source,
    format: Format,
    seekable_zip: bool,
    mac_metadata: bool,
) -> Result<SourceReader<'_>> {
    // SAFETY: The handle is checked for null, then uniquely owned by the wrapper.
    let reader =
        Reader(NonNull::new(unsafe { archive_read_new() }).context("allocating archive reader")?);
    let mut client = Box::new(Client {
        source,
        position: 0,
        buffer: vec![0; 64 * 1024],
        error: None,
    });
    let a = reader.0;
    // SAFETY: Configuration precedes opening. The client is boxed, so its
    // address is stable, and SourceReader frees the reader before it.
    unsafe {
        match format {
            Format::Zip if seekable_zip => {
                status(a, archive_read_support_format_zip_seekable(a.as_ptr()))?
            }
            Format::Zip => status(a, archive_read_support_format_zip(a.as_ptr()))?,
            Format::SevenZip => status(a, archive_read_support_format_7zip(a.as_ptr()))?,
            Format::ReadOnly => {
                // Not mtree, which takes any text and most other files for a list in its format.
                for support in [
                    archive_read_support_format_ar,
                    archive_read_support_format_cab,
                    archive_read_support_format_cpio,
                    archive_read_support_format_iso9660,
                    archive_read_support_format_lha,
                    archive_read_support_format_tar,
                    archive_read_support_format_xar,
                ] {
                    status(a, support(a.as_ptr()))?;
                }
                status(a, archive_read_support_filter_all(a.as_ptr()))?;
            }
            Format::Rar => {
                status(a, archive_read_support_format_rar(a.as_ptr()))?;
                status(a, archive_read_support_format_rar5(a.as_ptr()))?;
            }
        }
        #[cfg(target_os = "macos")]
        if format == Format::Zip {
            zip_metadata(a, mac_metadata)?;
        }
        #[cfg(not(target_os = "macos"))]
        let _ = mac_metadata;
        if let Some(password) = crate::archive_secret::current() {
            read_status(
                a,
                archive_read_add_passphrase(a.as_ptr(), password.as_ptr()),
            )?;
        }
        let data: *mut Client<'_> = &mut *client;
        status(a, archive_read_set_callback_data(a.as_ptr(), data.cast()))?;
        status(a, archive_read_set_read_callback(a.as_ptr(), read_source))?;
        status(a, archive_read_set_skip_callback(a.as_ptr(), skip_source))?;
        status(a, archive_read_set_seek_callback(a.as_ptr(), seek_source))?;
    }
    let mut opened = SourceReader {
        reader,
        unsure: format == Format::ReadOnly,
        format,
        headers: 0,
        is_untouched: false,
        reads_all: false,
        client,
    };
    // SAFETY: A configured handle.
    let code = unsafe { archive_read_open1(a.as_ptr()) };
    opened.failure(code)?;
    Ok(opened)
}

/// # Safety
/// `ptr` is null or a valid NUL-terminated string that outlives the result.
unsafe fn bytes<'a>(ptr: *const c_char) -> Option<&'a [u8]> {
    // SAFETY: as the caller promises.
    (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_bytes() })
}

/// List the entries of `file` without reading their data, so that
/// libarchive can skip over it, solid blocks included.
pub(crate) fn scan(
    source: &dyn Source,
    format: Format,
    mut visit: impl FnMut(Scanned<'_>, u64) -> Result<()>,
) -> Result<ScanFacts> {
    let _locale = Utf8Locale::select()?;
    let mut reader = open_source(source, format, false, false)?;
    let mut format_name = None;
    let mut exact = ExactNames::default();
    loop {
        crate::check_interrupt()?;
        let Some(raw) = reader.next_header()? else {
            break;
        };
        let raw = raw.as_ptr();
        let a = reader.reader.0;
        // SAFETY: libarchive owns this entry pointer until the next
        // header; every field is copied or used before then.
        unsafe {
            if format_name.is_none() {
                format_name = bytes(archive_format_name(a.as_ptr()))
                    .map(|name| String::from_utf8_lossy(name).into_owned());
            }
            let name = bytes(archive_entry_pathname_utf8(raw))
                .or_else(|| bytes(archive_entry_pathname(raw)))
                .ok_or_else(|| Error::corrupt("missing archive member name"))?;
            let stored = (format == Format::SevenZip)
                .then(|| exact.name(name, || exact_names::seven_zip_names(source)))
                .flatten();
            let name = stored.as_deref().map_or(name, str::as_bytes);
            let kind = if let Some(target) =
                path(archive_entry_hardlink_utf8(raw)).or_else(|| path(archive_entry_hardlink(raw)))
            {
                Kind::Hardlink(target)
            } else {
                match archive_entry_filetype(raw) as u32 {
                    MODE_FILE => Kind::File,
                    MODE_DIR => Kind::Directory,
                    MODE_LINK => {
                        let target = path(archive_entry_symlink_utf8(raw))
                            .or_else(|| path(archive_entry_symlink(raw)))
                            .unwrap_or_default();
                        let stored = (format == Format::SevenZip)
                            .then(|| {
                                exact.link(&member_bytes(target.as_os_str()), || {
                                    exact_names::seven_zip_links(source)
                                })
                            })
                            .flatten();
                        Kind::Symlink(stored.map_or(target, PathBuf::from))
                    }
                    _ => Kind::Unsupported,
                }
            };
            let time = |set: c_int, seconds: time_t, nanos: c_long| -> Option<(i64, u32)> {
                (set != 0).then_some((seconds as _, nanos as u32))
            };
            let user = bytes(archive_entry_uname_utf8(raw)).filter(|name| !name.is_empty());
            let group = bytes(archive_entry_gname_utf8(raw)).filter(|name| !name.is_empty());
            let id = |id: i64, named: bool| u32::try_from(id).ok().filter(|&id| id != 0 || named);
            visit(
                Scanned {
                    name,
                    kind,
                    size: (archive_entry_size_is_set(raw) != 0)
                        .then(|| u64::try_from(archive_entry_size(raw)).unwrap_or(0)),
                    mode: archive_entry_perm(raw) as u32,
                    uid: id(archive_entry_uid(raw), user.is_some()),
                    gid: id(archive_entry_gid(raw), group.is_some()),
                    user,
                    group,
                    times: [
                        time(
                            archive_entry_mtime_is_set(raw),
                            archive_entry_mtime(raw),
                            archive_entry_mtime_nsec(raw),
                        ),
                        time(
                            archive_entry_atime_is_set(raw),
                            archive_entry_atime(raw),
                            archive_entry_atime_nsec(raw),
                        ),
                        time(
                            archive_entry_ctime_is_set(raw),
                            archive_entry_ctime(raw),
                            archive_entry_ctime_nsec(raw),
                        ),
                        time(
                            archive_entry_birthtime_is_set(raw),
                            archive_entry_birthtime(raw),
                            archive_entry_birthtime_nsec(raw),
                        ),
                    ],
                    encrypted: archive_entry_is_data_encrypted(raw) != 0,
                    encrypted_metadata: archive_entry_is_metadata_encrypted(raw) != 0,
                    sparse: archive_entry_sparse_count(raw) > 0,
                },
                reader.client.position,
            )?;
        }
    }
    // SAFETY: a live handle, finished reading.
    let code = unsafe { archive_read_close(reader.reader.0.as_ptr()) };
    reader.failure(code)?;
    Ok(ScanFacts { format_name })
}

/// Read the data of entry number `index` (counting from zero, in archive
/// order) of `file`, handing it to `read`. Reaching it may mean decoding
/// every entry before it in the same solid block.
pub(crate) fn read_entry(
    source: &dyn Source,
    format: Format,
    index: u32,
    read: impl FnOnce(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    let _locale = Utf8Locale::select()?;
    let mut reader = open_source(source, format, true, false)?;
    let mut at = 0u32;
    loop {
        crate::check_interrupt()?;
        let Some(raw) = reader.next_header()? else {
            return Err(Error::corrupt(format!(
                "archive has no entry number {index}"
            )));
        };
        if at == index {
            // SAFETY: the current entry's flag, read before its data.
            if unsafe { archive_entry_is_data_encrypted(raw.as_ptr()) } != 0
                && crate::archive_secret::current().is_none()
            {
                return Err(Error::new(
                    ErrorKind::PasswordRequired,
                    "cannot read an encrypted archive member without a password",
                ));
            }
            return read(&mut reader);
        }
        at += 1;
    }
}

/// With `past_damage`, `visit` reads each member to its end and keeps count of the damaged ones
/// itself; damage met again in what it left unread does not end the visit.
pub(crate) fn visit(
    source: &Arc<dyn Source>,
    format: Format,
    stored_names: bool,
    past_damage: bool,
    mut include: impl FnMut(&Entry) -> bool,
    mut visit: impl FnMut(&Entry, &mut dyn crate::entry::EntryContent) -> Result<()>,
) -> Result<Option<String>> {
    let _locale = Utf8Locale::select()?;
    // ZIP names not marked UTF-8 arrive as bytes in an unknown code page:
    // guess it once for the whole archive (backlog BRW-6).
    let zip =
        (format == Format::Zip && !stored_names).then(|| crate::browse::zip_name_encoding(source));
    // SAFETY: A null pointer or a NUL-terminated string from libarchive.
    let named = |utf8: *const c_char, raw: *const c_char| unsafe {
        if stored_names {
            return path(raw).or_else(|| path(utf8));
        }
        match &zip {
            Some(names) => (!raw.is_null()).then(|| {
                PathBuf::from(crate::browse::zip_name(
                    CStr::from_ptr(raw).to_bytes(),
                    names.as_ref(),
                ))
            }),
            None => path(utf8).or_else(|| path(raw)),
        }
    };
    let mut exact = ExactNames::default();
    #[cfg(target_os = "macos")]
    let mac_metadata = crate::macos_metadata::enabled();
    #[cfg(not(target_os = "macos"))]
    let mac_metadata = false;
    let mut reader = open_source(&**source, format, false, mac_metadata)?;
    let mut others = Others {
        source,
        stored_names,
        index: None,
    };
    loop {
        crate::check_interrupt()?;
        let Some(raw) = reader.next_header()? else {
            break;
        };
        let raw = raw.as_ptr();
        // SAFETY: libarchive owns this entry pointer. Copy entry fields before reading its data.
        let (entry, encrypted, uid) = unsafe {
            let name = named(
                archive_entry_pathname_utf8(raw),
                archive_entry_pathname(raw),
            )
            .ok_or_else(|| Error::corrupt("missing archive member name"))?;
            let name = exact
                .name(&member_bytes(name.as_os_str()), || match format {
                    Format::Zip => exact_names::zip_names(source),
                    Format::SevenZip => exact_names::seven_zip_names(&**source),
                    _ => None,
                })
                .map_or(name, PathBuf::from);
            if name.as_os_str().is_empty() {
                return Err(Error::corrupt("empty archive member name"));
            }
            let kind = if let Some(target) = named(
                archive_entry_hardlink_utf8(raw),
                archive_entry_hardlink(raw),
            ) {
                Kind::Hardlink(target)
            } else {
                match archive_entry_filetype(raw) as u32 {
                    MODE_FILE => Kind::File,
                    MODE_DIR => Kind::Directory,
                    MODE_LINK => {
                        let target =
                            named(archive_entry_symlink_utf8(raw), archive_entry_symlink(raw))
                                .ok_or_else(|| Error::corrupt("missing symlink target"))?;
                        Kind::Symlink(
                            exact
                                .link(&member_bytes(target.as_os_str()), || match format {
                                    Format::Zip => exact_names::zip_links(source),
                                    Format::SevenZip => exact_names::seven_zip_links(&**source),
                                    _ => None,
                                })
                                .map_or(target, PathBuf::from),
                        )
                    }
                    _ => Kind::Unsupported,
                }
            };
            (
                Entry {
                    path: name,
                    kind,
                    size: archive_entry_size(raw)
                        .try_into()
                        .map_err(|_| Error::corrupt("negative entry size"))?,
                    mode: archive_entry_perm(raw) as _,
                    mtime: (archive_entry_mtime_is_set(raw) != 0).then(|| {
                        FileTime::from_unix_time(
                            archive_entry_mtime(raw) as _,
                            archive_entry_mtime_nsec(raw) as u32,
                        )
                    }),
                },
                archive_entry_is_encrypted(raw) != 0,
                // A stored zero can't be told from none.
                u64::try_from(archive_entry_uid(raw))
                    .ok()
                    .filter(|&uid| uid != 0),
            )
        };
        if !include(&entry) {
            // Reading the next header skips payload for this member.
            continue;
        }
        if encrypted && format == Format::Rar {
            return Err(crate::archive_secret::unsupported_rar().at_member(&entry.path));
        }
        if encrypted && crate::archive_secret::current().is_none() {
            return Err(Error::new(
                ErrorKind::PasswordRequired,
                "cannot read an encrypted archive member without a password",
            )
            .at_member(&entry.path));
        }
        #[cfg(target_os = "macos")]
        let mac_metadata = if format == Format::Zip && crate::macos_metadata::enabled() {
            let raw = NonNull::new(raw).expect("successful header has an entry");
            read_mac_metadata(raw)?
        } else {
            None
        };
        let mut data = EntryData {
            reader: &mut reader,
            other: (format == Format::Zip).then_some((&mut others, &entry.path)),
            instead: None,
            uid,
            #[cfg(target_os = "macos")]
            mac_metadata,
        };
        visit(&entry, &mut data)
            .with_context(|| format!("archive member {}", entry.path.display()))?;
        if matches!(entry.kind, Kind::File) {
            let rest = crate::copy(&mut data, &mut io::sink())
                .with_context(|| format!("reading archive member {}", entry.path.display()));
            if !past_damage {
                rest?;
            }
        }
    }
    let a = reader.reader.0;
    // SAFETY: This live handle still owns the detected format name.
    let (format_name, code) = unsafe {
        let name = bytes(archive_format_name(a.as_ptr()));
        let name = name.map(|name| String::from_utf8_lossy(name).into_owned());
        (name, archive_read_close(a.as_ptr()))
    };
    reader.failure(code)?;
    Ok(format_name)
}

struct Sink<'a> {
    writer: &'a mut dyn Write,
    error: Option<io::Error>,
}

unsafe extern "C" fn send(
    _a: *mut Archive,
    sink: *mut c_void,
    bytes: *const c_void,
    n: usize,
) -> isize {
    // SAFETY: archive_write_open2 received a stable Sink pointer. The buffer is
    // readable for n bytes for the duration of this non-reentrant callback.
    let state = unsafe { &mut *sink.cast::<Sink<'_>>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if n > 0 {
            let data = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), n) };
            state.writer.write_all(data)?;
        }
        Ok::<_, io::Error>(())
    }));
    match result {
        Ok(Ok(())) => n as isize,
        other => {
            state.error = Some(match other {
                Ok(Err(e)) => e,
                _ => io::Error::other("output writer panicked"),
            });
            -1
        }
    }
}

struct EntryOutput<'a>(&'a mut Writer);
impl Write for EntryOutput<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: Sequential access to the open libarchive writer with a valid input slice.
        let n = unsafe { archive_write_data(self.0.0.as_ptr(), buf.as_ptr().cast(), buf.len()) };
        if n < 0 {
            Err(failure(self.0.0))
        } else {
            Ok(n as usize)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn create(
    output: &mut dyn Write,
    format: Format,
    level: Option<u32>,
    sources: &[InputSource],
    progress: &Progress,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    let appledouble = format == Format::Zip && crate::macos_metadata::enabled();
    #[cfg(target_os = "macos")]
    let mut metadata_file = appledouble.then(tempfile::tempfile).transpose()?;
    #[cfg(target_os = "macos")]
    let source_names: std::collections::HashSet<_> = if appledouble {
        sources
            .iter()
            .map(|source| source.entry.path.as_path())
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    create_members(output, format, level, progress, |emit| {
        for source in sources {
            crate::check_interrupt()?;
            #[cfg(unix)]
            let owner = Some((source.metadata.uid(), source.metadata.gid()));
            #[cfg(windows)]
            let owner = None;
            if matches!(source.entry.kind, Kind::File) {
                let mut file = source.open()?;
                emit(&source.entry, owner, &mut (&mut file as &mut dyn Read))?;
                #[cfg(target_os = "macos")]
                if let Some(output) = &mut metadata_file
                    && let Some(name) = crate::macos_metadata::sidecar_name(&source.entry.path)
                    && !source_names.contains(name.as_path())
                {
                    let size = crate::macos_metadata::pack(&file, output)?;
                    let sidecar = Entry {
                        path: name,
                        kind: Kind::File,
                        size,
                        mode: 0o644,
                        mtime: source.entry.mtime,
                    };
                    emit(&sidecar, None, &mut (&mut *output as &mut dyn Read))?;
                }
                source.check_file(&file)?;
            } else {
                emit(
                    &source.entry,
                    owner,
                    &mut (&mut io::empty() as &mut dyn Read),
                )?;
            }
        }
        Ok(())
    })
}

pub(crate) fn create_members(
    output: &mut dyn Write,
    format: Format,
    level: Option<u32>,
    progress: &Progress,
    feed: impl FnOnce(&mut crate::archive::MemberSink<'_>) -> Result<()>,
) -> Result<()> {
    if format == Format::SevenZip {
        return crate::seven_zip::create_members(output, level, progress, feed);
    }
    let _locale = Utf8Locale::select()?;
    let mut sink = Sink {
        writer: output,
        error: None,
    };
    let result = write_archive(&mut sink, format, level, progress, feed);
    if let Some(error) = sink.error {
        Err(error.into())
    } else {
        result
    }
}

fn write_archive(
    sink: &mut Sink<'_>,
    format: Format,
    level: Option<u32>,
    progress: &Progress,
    feed: impl FnOnce(&mut crate::archive::MemberSink<'_>) -> Result<()>,
) -> Result<()> {
    // SAFETY: The allocated archive handle is uniquely owned and the sink outlives it.
    let mut writer =
        Writer(NonNull::new(unsafe { archive_write_new() }).context("allocating archive writer")?);
    let a = writer.0;
    unsafe {
        match format {
            Format::Zip => status(a, archive_write_set_format_zip(a.as_ptr()))?,
            Format::SevenZip => unreachable!("crate::seven_zip writes these"),
            Format::ReadOnly => {
                return Err(Error::unsupported_format(
                    "this archive family is read-only",
                ));
            }
            Format::Rar => fail!(
                ErrorKind::HelperMissing { helper: "rar" },
                "RAR creation requires the external rar command"
            ),
        }
        // The Windows ZIP writer defaults to CP437 even with a UTF-8 CRT
        // locale. Set the header encoding so other readers see the UTF-8 flag.
        #[cfg(windows)]
        status(
            a,
            archive_write_set_format_option(
                a.as_ptr(),
                c"zip".as_ptr(),
                c"hdrcharset".as_ptr(),
                c"UTF-8".as_ptr(),
            ),
        )?;
        if let Some(encryption) = crate::archive_secret::writing() {
            let password = crate::archive_secret::current().ok_or_else(|| {
                Error::new(
                    ErrorKind::PasswordRequired,
                    "ZIP encryption needs a password",
                )
            })?;
            let method = if encryption == crate::archive_secret::ZipEncryption::Aes {
                c"aes256"
            } else {
                c"zipcrypt"
            };
            status(
                a,
                archive_write_set_passphrase(a.as_ptr(), password.as_ptr()),
            )?;
            status(
                a,
                archive_write_set_format_option(
                    a.as_ptr(),
                    c"zip".as_ptr(),
                    c"encryption".as_ptr(),
                    method.as_ptr(),
                ),
            )?;
        }
        if let Some(level) = level {
            require!(
                level <= 9,
                ErrorKind::InvalidRequest,
                "compression level must be between 0 and 9"
            );
            let level = CString::new(level.to_string())?;
            status(
                a,
                archive_write_set_format_option(
                    a.as_ptr(),
                    ptr::null(),
                    c"compression-level".as_ptr(),
                    level.as_ptr(),
                ),
            )?;
        }
        status(a, archive_write_set_bytes_per_block(a.as_ptr(), 0))?;
        status(
            a,
            archive_write_open2(
                a.as_ptr(),
                (sink as *mut Sink<'_>).cast(),
                None,
                send,
                None,
                None,
            ),
        )?;
    }
    feed(&mut |entry, owner, input| {
        crate::check_interrupt()?;
        if entry.path == Path::new(".") && matches!(entry.kind, Kind::Directory) {
            return Ok(());
        }
        let raw = OwnedEntry(
            NonNull::new(unsafe { archive_entry_new() }).context("allocating archive entry")?,
        );
        let e = raw.0.as_ptr();
        let member = crate::entry::stripped(&entry.path, 0)?.context("missing archive member")?;
        let name = CString::new(stored_member_bytes(&member).into_owned())?;
        // SAFETY: Setters copy strings, and e is not retained after writing the header.
        unsafe {
            // libarchive composes or decomposes names given as UTF-8. The locale is UTF-8, so it
            // takes the same bytes unchanged as a native name.
            archive_entry_set_pathname(e, name.as_ptr());
            let kind = match &entry.kind {
                Kind::File => MODE_FILE,
                Kind::Directory => MODE_DIR,
                Kind::Symlink(target) => {
                    let target = CString::new(stored_member_bytes(target).into_owned())?;
                    archive_entry_set_symlink(e, target.as_ptr());
                    MODE_LINK
                }
                _ => fail!(
                    ErrorKind::UnsupportedFormat,
                    "unsupported archive source {}",
                    entry.path.display()
                ),
            };
            archive_entry_set_filetype(e, kind);
            archive_entry_set_perm(e, entry.mode as Mode);
            if let Some((uid, gid)) = owner {
                archive_entry_set_uid(e, i64::from(uid));
                archive_entry_set_gid(e, i64::from(gid));
            }
            archive_entry_set_size(e, entry.size.try_into()?);
            if let Some(mtime) = entry.mtime {
                archive_entry_set_mtime(
                    e,
                    mtime.unix_seconds() as time_t,
                    mtime.nanoseconds() as c_long,
                );
            }
            status(a, archive_write_header(a.as_ptr(), e))
                .with_context(|| format!("writing {}", member.display()))?;
        }
        if matches!(entry.kind, Kind::File) {
            progress.file(&entry.path, Some(entry.size));
            let mut input = progress.reader(input.take(entry.size));
            let copied = crate::copy(&mut input, &mut EntryOutput(&mut writer))?;
            require!(
                copied == entry.size,
                ErrorKind::SourceChanged,
                "{} shrank while archiving",
                entry.path.display()
            );
            progress.file_done();
        }
        // SAFETY: This entry is open and all payload bytes have been written.
        status(a, unsafe { archive_write_finish_entry(a.as_ptr()) })?;
        Ok(())
    })?;
    progress.phase(crate::progress::Phase::FinalizingArchive);
    // SAFETY: The output callback remains valid while close writes the footer.
    status(a, unsafe { archive_write_close(a.as_ptr()) })?;
    Ok(())
}

#[cfg(feature = "rar-create")]
pub fn rar_create(
    output: &mut dyn Write,
    level: Option<u32>,
    sources: &[InputSource],
    progress: &Progress,
) -> Result<()> {
    require!(
        level.is_none_or(|n| n <= 5),
        ErrorKind::InvalidRequest,
        "RAR compression level must be between 0 and 5"
    );
    let program = crate::capabilities::rar_program()?;
    #[cfg(unix)]
    let locale = Utf8Locale::select()?;
    let workspace = tempfile::tempdir()?;
    let stage = workspace.path().join("input");
    let archive = workspace.path().join("archive.rar");
    fs::create_dir(&stage)?;
    progress.phase(crate::progress::Phase::StagingForRar);
    let mut bytes = 0u64;
    let mut directories = Vec::new();
    for source in sources {
        let member =
            crate::entry::stripped(&source.entry.path, 0)?.context("missing archive member")?;
        if member.as_os_str().is_empty() {
            continue;
        }
        let path = stage.join(member);
        progress.file(&source.entry.path, Some(source.entry.size));
        fs::create_dir_all(crate::parent_of(&path))?;
        match &source.entry.kind {
            Kind::Directory => {
                fs::create_dir_all(&path)?;
                directories.push((path, source));
            }
            Kind::File => {
                let mut input = source.open()?;
                let mut output = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&path)?;
                let count = crate::copy(&mut (&mut input).take(source.entry.size), &mut output)?;
                require!(
                    count == source.entry.size,
                    ErrorKind::SourceChanged,
                    "{} shrank while archiving",
                    source.disk.display()
                );
                source.check_file(&input)?;
                bytes = bytes.checked_add(count).context("input size overflow")?;
                #[cfg(unix)]
                output.set_permissions(fs::Permissions::from_mode(source.entry.mode & 0o777))?;
                crate::times::set_file_handle_times(&output, None, source.entry.mtime)?;
            }
            Kind::Symlink(_) => fail!(
                ErrorKind::UnsupportedFormat,
                "RAR creation does not currently accept symbolic links"
            ),
            _ => fail!(
                ErrorKind::UnsupportedFormat,
                "unsupported RAR input: {}",
                source.disk.display()
            ),
        }
        progress.file_done();
    }
    for (path, source) in directories.into_iter().rev() {
        if let Some(mtime) = source.entry.mtime {
            crate::times::set_file_mtime(&path, mtime)?;
        }
    }
    progress.phase(crate::progress::Phase::CompressingWithRar);
    let mut rar = crate::capabilities::rar_command(&program);
    #[cfg(unix)]
    rar.env("LC_ALL", locale.name);
    rar.current_dir(&stage)
        .args(["a", "-cfg-", "-idq", "-y", "-r", "-@", "-ep1"]);
    if let Some(level) = level {
        rar.arg(format!("-m{level}"));
    }
    rar.arg("--").arg(&archive).arg(".");
    run_rar(rar)?;
    progress.phase(crate::progress::Phase::VerifyingRar);
    let mut verify = crate::capabilities::rar_command(&program);
    #[cfg(unix)]
    verify.env("LC_ALL", locale.name);
    verify
        .args(["t", "-cfg-", "-idq", "-y", "--"])
        .arg(&archive);
    run_rar(verify)?;
    progress.external_input(bytes);
    progress.phase(crate::progress::Phase::FinalizingArchive);
    crate::copy(&mut std::fs::File::open(archive)?, output)?;
    Ok(())
}

#[cfg(feature = "rar-create")]
fn run_rar(mut command: Command) -> Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .context("starting RARLAB rar (install rar and put it on PATH to create RAR archives)")
        .map_err(|error| error.with_kind(ErrorKind::HelperMissing { helper: "rar" }))?;
    loop {
        if let Err(error) = crate::check_interrupt() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                require!(
                    exit.success(),
                    ErrorKind::HelperFailed { helper: "rar" },
                    "rar failed with {exit}"
                );
                return Ok(());
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).context("waiting for RARLAB rar");
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{Seek, SeekFrom};
    use std::process::Command;

    #[test]
    fn zip_writer_uses_zip64_when_member_count_exceeds_u16() {
        let scratch = tempfile::tempdir().unwrap();
        let archive = scratch.path().join("count.zip");
        let reference = crate::platform::metadata(scratch.path()).unwrap();
        let count = usize::from(u16::MAX) + 1;
        // Directory headers exercise the ZIP64 central-directory threshold
        // without allocating or reading 65,536 real inputs.
        let sources = (0..count)
            .map(|index| InputSource {
                follow_symlinks: false,
                disk: scratch.path().into(),
                metadata: reference.clone(),
                entry: Entry {
                    path: PathBuf::from(format!("entry-{index:05}")),
                    kind: Kind::Directory,
                    size: 0,
                    mode: 0o755,
                    mtime: None,
                },
            })
            .collect::<Vec<_>>();
        let mut file = File::create(&archive).unwrap();
        create(
            &mut file,
            Format::Zip,
            Some(0),
            &sources,
            &Progress::default(),
        )
        .unwrap();
        drop(file);
        let mut file = File::open(&archive).unwrap();
        file.seek(SeekFrom::End(-98)).unwrap();
        let mut footer = [0; 98];
        file.read_exact(&mut footer).unwrap();
        assert_eq!(&footer[..4], b"PK\x06\x06");
        assert_eq!(
            u64::from_le_bytes(footer[32..40].try_into().unwrap()),
            count as u64
        );
        assert_eq!(&footer[56..60], b"PK\x06\x07");
        assert_eq!(&footer[76..80], b"PK\x05\x06");

        if Command::new("python3").arg("--version").output().is_err() {
            eprintln!("skipping Python ZIP64 writer cross-check");
            return;
        }
        let output = Command::new("python3")
            .arg("-c")
            .arg("import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1]) as z:\n names=z.namelist()\n assert len(names)==65536 and names[0]=='entry-00000/' and names[-1]=='entry-65535/', (len(names), names[:1], names[-1:])")
            .arg(archive)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
