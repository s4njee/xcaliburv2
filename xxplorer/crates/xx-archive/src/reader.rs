//! A safe streaming reader over libarchive: open, then `next_header()`, `read()` its data,
//! repeat. Headers are copied out (path bytes, kind, size, mode, mtime, link target), so nothing
//! borrowed from libarchive outlives the call.

use std::ffi::{CStr, CString};
#[cfg(windows)]
use std::fs::File;
#[cfg(unix)]
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::ptr;

use crate::ffi::*;
#[cfg(windows)]
use crate::locale_windows::Utf8Locale;
#[cfg(unix)]
use locale::Utf8Locale;

#[cfg(windows)]
#[path = "descriptor.rs"]
mod descriptor;
#[cfg(unix)]
#[path = "locale.rs"]
mod locale;

/// What kind of member a header describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// A hard link to an earlier member (`Header::link` names it).
    Hardlink,
    /// Devices, FIFOs, sockets.
    Special,
}

/// One member's header, copied out of libarchive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The path as stored, as bytes (`/` separated; not yet checked for safety).
    pub path: Vec<u8>,
    pub kind: Kind,
    /// Declared size, when the format records it before the data.
    pub size: Option<u64>,
    /// Permission bits (no file type), when recorded.
    pub perm: u32,
    /// Seconds since the Unix epoch.
    pub mtime: Option<i64>,
    /// Symlink target, or the member a hard link points at.
    pub link: Option<Vec<u8>>,
    pub encrypted: bool,
    /// The member's Mac metadata as an AppleDouble file: what a Mac zip keeps for it under
    /// `__MACOSX`, which libarchive's zip reader takes in and leaves out of the listing.
    pub mac_metadata: Option<Vec<u8>>,
    /// Extended attributes stored with the member, as (name, value): pax headers in a tar
    /// (macOS's tar keeps them there), for instance.
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

/// Why reading failed, sorted so the UI can respond: ask for a password, say what's missing,
/// or report damage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The archive (or a member) is encrypted and no password was given.
    PasswordRequired,
    /// A password was given and it's wrong.
    WrongPassword,
    /// libarchive can't read this (an encrypted 7z or RAR, an unsupported method).
    Unsupported(String),
    /// Not an archive libarchive recognises.
    NotAnArchive(String),
    /// Damaged data: CRC mismatch, truncation, bad headers.
    Corrupt(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::PasswordRequired => f.write_str("This archive needs a password"),
            Error::WrongPassword => f.write_str("The password is wrong"),
            Error::Unsupported(m) => write!(f, "Not supported by libarchive: {m}"),
            Error::NotAnArchive(m) => write!(f, "Not an archive: {m}"),
            Error::Corrupt(m) => write!(f, "Damaged archive: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// The archive's container and compression, as libarchive named them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatInfo {
    pub code: i32,
    /// "RAR5", "ZIP 2.0 (deflation)", "GNU tar format", "7-Zip", "raw"…
    pub name: String,
    /// Outermost first, without libarchive's "none": ["zstd"], ["gzip"], [].
    pub filters: Vec<String>,
}

/// The container family, for naming and for choosing how to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Zip,
    SevenZip,
    Rar,
    Tar,
    Cpio,
    Iso,
    Ar,
    Cab,
    Lha,
    Xar,
    /// One compressed file (`.gz`, `.zst`…).
    Raw,
    Other,
}

impl FormatInfo {
    pub fn family(&self) -> Family {
        match self.code & ARCHIVE_FORMAT_BASE_MASK {
            ARCHIVE_FORMAT_ZIP => Family::Zip,
            ARCHIVE_FORMAT_7ZIP => Family::SevenZip,
            ARCHIVE_FORMAT_RAR | ARCHIVE_FORMAT_RAR_V5 => Family::Rar,
            ARCHIVE_FORMAT_TAR => Family::Tar,
            ARCHIVE_FORMAT_CPIO => Family::Cpio,
            ARCHIVE_FORMAT_ISO9660 => Family::Iso,
            ARCHIVE_FORMAT_AR => Family::Ar,
            ARCHIVE_FORMAT_CAB => Family::Cab,
            ARCHIVE_FORMAT_LHA => Family::Lha,
            ARCHIVE_FORMAT_XAR => Family::Xar,
            ARCHIVE_FORMAT_RAW => Family::Raw,
            _ => Family::Other,
        }
    }

    /// A single compressed file (`.gz`, `.zst`…) rather than an archive of members.
    pub fn is_raw(&self) -> bool {
        self.code & ARCHIVE_FORMAT_BASE_MASK == ARCHIVE_FORMAT_RAW
    }

    /// Whether skipping a member's data is cheap (seeks), so listing before extracting costs
    /// little: true for indexed formats and uncompressed tars; false when everything must be
    /// decompressed to move on (`.tar.zst`, `.tar.gz`…).
    pub fn cheap_listing(&self) -> bool {
        self.filters.is_empty()
    }
}

/// How to open an archive.
#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    /// For encrypted zip members (ZipCrypto and AES) and other formats libarchive decrypts.
    pub password: Option<Vec<u8>>,
    /// The character set of zip names stored without the UTF-8 flag ("CP437", "SHIFT_JIS",
    /// "CP1251"…); `None` reads the bytes as stored.
    pub zip_charset: Option<String>,
}

pub struct Reader {
    a: *mut archive,
    entry: *mut archive_entry,
    /// Warnings libarchive returned with headers or data (kept for the console).
    pub warnings: Vec<String>,
    password_given: bool,
    /// What libarchive reads from, closed after the handle is freed.
    #[cfg(windows)]
    _file: Option<descriptor::Descriptor>,
}

// The handle is only used from the thread that owns the Reader.
unsafe impl Send for Reader {}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: `a` came from archive_read_new and is freed once, here.
        unsafe {
            archive_read_free(self.a);
        }
    }
}

/// libarchive's version, for the console's first line.
pub fn version() -> String {
    // SAFETY: returns a static string.
    unsafe { cstr(archive_version_string()) }.unwrap_or_default()
}

unsafe fn cstr(p: *const libc::c_char) -> Option<String> {
    // SAFETY: the caller passes a NUL-terminated string from libarchive, or null.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

unsafe fn cbytes(p: *const libc::c_char) -> Option<Vec<u8>> {
    // SAFETY: as `cstr`.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
}

#[cfg(unix)]
fn volume_name(path: &Path) -> Option<CString> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(path.as_os_str().as_bytes()).ok()
}

#[cfg(windows)]
fn volume_name(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return None;
    }
    name.push(0);
    Some(name)
}

impl Reader {
    fn new(opts: &OpenOptions) -> Result<Self, Error> {
        // SAFETY: plain constructor and configuration calls on a fresh handle.
        unsafe {
            let a = archive_read_new();
            if a.is_null() {
                return Err(Error::Unsupported(
                    "libarchive could not allocate a reader".into(),
                ));
            }
            archive_read_support_filter_all(a);
            // Named formats, not `format_all`: that includes mtree, which reads any text file
            // (a gzipped log, say) as a manifest of thousands of bogus entries (E0).
            archive_read_support_format_7zip(a);
            archive_read_support_format_ar(a);
            archive_read_support_format_cab(a);
            archive_read_support_format_cpio(a);
            archive_read_support_format_iso9660(a);
            archive_read_support_format_lha(a);
            archive_read_support_format_rar(a);
            archive_read_support_format_rar5(a);
            archive_read_support_format_tar(a);
            archive_read_support_format_xar(a);
            archive_read_support_format_zip(a);
            // Single compressed files (.gz, .zst…); only accepted when a filter decoded them
            // (see `next_header`).
            archive_read_support_format_raw(a);
            archive_read_support_format_empty(a);
            let mut r = Reader {
                a,
                entry: ptr::null_mut(),
                warnings: Vec::new(),
                password_given: false,
                #[cfg(windows)]
                _file: None,
            };
            // On a Mac, libarchive takes any tar member named "._x" as metadata for whatever
            // member follows, so a file of that name vanishes. Read them as members: xx-ops
            // folds a real AppleDouble file into its item and keeps anything else (MAC-Z2).
            #[cfg(target_os = "macos")]
            archive_read_set_options(a, c"tar:!mac-ext".as_ptr());
            // Windows' libarchive takes these names to be in the computer's old code page. They
            // are bytes, and in practice UTF-8. A tar that says what it uses is still believed.
            #[cfg(windows)]
            {
                let _locale = Utf8Locale::enter();
                let names = c"tar:hdrcharset=UTF-8,cpio:hdrcharset=UTF-8";
                if archive_read_set_options(a, names.as_ptr()) != ARCHIVE_OK {
                    return Err(Error::Unsupported("reading names as UTF-8".into()));
                }
            }
            if let Some(pw) = &opts.password {
                let pw = CString::new(pw.as_slice()).map_err(|_| Error::WrongPassword)?;
                archive_read_add_passphrase(a, pw.as_ptr());
                r.password_given = true;
            }
            if let Some(cs) = &opts.zip_charset {
                let opt = CString::new(format!("zip:hdrcharset={cs}"))
                    .map_err(|_| Error::Unsupported("bad charset name".into()))?;
                // libarchive builds the converter now, to the thread's locale: it must be
                // UTF-8 here too, or every converted name fails (found by the E5 test).
                let _locale = Utf8Locale::enter();
                if archive_read_set_options(a, opt.as_ptr()) != ARCHIVE_OK {
                    return Err(Error::Unsupported(format!(
                        "unknown filename encoding “{cs}”"
                    )));
                }
            }
            Ok(r)
        }
    }

    /// Read an archive from an open file descriptor (the caller pinned and checked it). The
    /// descriptor must stay open while the reader is used.
    #[cfg(unix)]
    pub fn open_fd(fd: RawFd, opts: &OpenOptions) -> Result<Self, Error> {
        let r = Self::new(opts)?;
        // SAFETY: `fd` is a valid open descriptor for the reader's lifetime (caller's contract).
        let rc = unsafe { archive_read_open_fd(r.a, fd, 128 * 1024) };
        r.check_open(rc)?;
        Ok(r)
    }

    /// Read an archive from an open file (the caller pinned and checked it), from its start.
    #[cfg(windows)]
    pub fn open_file(file: File, opts: &OpenOptions) -> Result<Self, Error> {
        let mut r = Self::new(opts)?;
        let file = descriptor::Descriptor::new(file)
            .ok_or_else(|| Error::Unsupported("too many files are open".into()))?;
        // SAFETY: the descriptor is kept until the handle is freed.
        let rc = unsafe { archive_read_open_fd(r.a, file.number(), 128 * 1024) };
        r._file = Some(file);
        r.check_open(rc)?;
        Ok(r)
    }

    /// Read a split archive (volumes in order: `.7z.001`, `.7z.002`…).
    pub fn open_volumes(paths: &[PathBuf], opts: &OpenOptions) -> Result<Self, Error> {
        let r = Self::new(opts)?;
        let names = (paths.iter().map(|p| volume_name(p)))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Error::NotAnArchive("a volume path contains a NUL byte".into()))?;
        let mut ptrs: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
        ptrs.push(ptr::null());
        // SAFETY: a NULL-terminated array of strings that live until the call returns;
        // libarchive copies the names.
        #[cfg(unix)]
        let rc = unsafe { archive_read_open_filenames(r.a, ptrs.as_mut_ptr(), 128 * 1024) };
        // SAFETY: as above.
        #[cfg(windows)]
        let rc = unsafe { archive_read_open_filenames_w(r.a, ptrs.as_mut_ptr(), 128 * 1024) };
        r.check_open(rc)?;
        Ok(r)
    }

    fn check_open(&self, rc: libc::c_int) -> Result<(), Error> {
        if rc == ARCHIVE_OK || rc == ARCHIVE_WARN {
            Ok(())
        } else {
            Err(self.error(rc))
        }
    }

    fn message(&self) -> String {
        // SAFETY: the handle is live; the string is owned by it.
        unsafe { cstr(archive_error_string(self.a)) }.unwrap_or_else(|| "unknown error".into())
    }

    /// Turn a failed return into a typed error, from libarchive's message.
    fn error(&self, _rc: libc::c_int) -> Error {
        let m = self.message();
        let lower = m.to_lowercase();
        if lower.contains("passphrase") || lower.contains("password") {
            if lower.contains("incorrect") || lower.contains("wrong") || self.password_given {
                Error::WrongPassword
            } else {
                Error::PasswordRequired
            }
        } else if !self.password_given && lower.contains("link entry (99:") {
            // A symlink in an AES-encrypted zip, whose target libarchive never decrypts. It
            // doesn't ask for the password either, which 7-Zip will need.
            Error::PasswordRequired
        } else if lower.contains("encrypt")
            || lower.contains("not supported")
            || lower.contains("unsupported")
        {
            Error::Unsupported(m)
        } else if lower.contains("unrecognized archive format") || lower.contains("empty") {
            Error::NotAnArchive(m)
        } else {
            Error::Corrupt(m)
        }
    }

    /// The next member's header, or `None` at the end.
    pub fn next_header(&mut self) -> Result<Option<Header>, Error> {
        // Names are converted through the thread's locale; Rust programs run in "C", where
        // libarchive gives up on any non-ASCII name (E0). Use UTF-8 for this thread, for this
        // call only.
        let _locale = Utf8Locale::enter();
        let first = self.entry.is_null();
        let mut e: *mut archive_entry = ptr::null_mut();
        // SAFETY: live handle; `e` is set to an entry owned by the handle.
        let rc = unsafe { archive_read_next_header(self.a, &mut e) };
        if first && rc != ARCHIVE_EOF {
            let f = self.format();
            if f.is_raw() && f.filters.is_empty() {
                return Err(Error::NotAnArchive(
                    "not an archive or a compressed file".into(),
                ));
            }
        }
        match rc {
            ARCHIVE_EOF => return Ok(None),
            ARCHIVE_OK => {}
            ARCHIVE_WARN => self.warnings.push(self.message()),
            _ => return Err(self.error(rc)),
        }
        self.entry = e;
        // SAFETY: `e` is valid until the next call to archive_read_next_header.
        unsafe {
            // The stored bytes: the locale conversion can fail in the "C" locale for non-ASCII
            // names, so fall back to the UTF-8 form, which every format can give.
            let path = cbytes(archive_entry_pathname(e))
                .or_else(|| cbytes(archive_entry_pathname_utf8(e)))
                .ok_or_else(|| Error::Corrupt("a member has no name".into()))?;
            let ft = archive_entry_filetype(e) & AE_IFMT;
            let hard = cbytes(archive_entry_hardlink(e))
                .or_else(|| cbytes(archive_entry_hardlink_utf8(e)));
            let sym =
                cbytes(archive_entry_symlink(e)).or_else(|| cbytes(archive_entry_symlink_utf8(e)));
            let kind = if hard.is_some() {
                Kind::Hardlink
            } else {
                match ft {
                    AE_IFREG | 0 => Kind::File,
                    AE_IFDIR => Kind::Dir,
                    AE_IFLNK => Kind::Symlink,
                    _ => Kind::Special,
                }
            };
            Ok(Some(Header {
                path,
                kind,
                size: (archive_entry_size_is_set(e) != 0)
                    .then(|| archive_entry_size(e).max(0) as u64),
                #[allow(clippy::useless_conversion, reason = "`mode_t` has 16 bits elsewhere")]
                perm: u32::from(archive_entry_perm(e)) & 0o7777,
                mtime: (archive_entry_mtime_is_set(e) != 0).then(|| archive_entry_mtime(e) as i64),
                link: if kind == Kind::Hardlink { hard } else { sym },
                encrypted: archive_entry_is_encrypted(e) != 0,
                mac_metadata: {
                    let mut size = 0;
                    let data = archive_entry_mac_metadata(e, &mut size);
                    // SAFETY: libarchive owns `size` bytes at `data` until the next header.
                    (!data.is_null() && size > 0)
                        .then(|| std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec())
                },
                xattrs: {
                    let mut xattrs = Vec::new();
                    archive_entry_xattr_reset(e);
                    let (mut name, mut value, mut size) = (ptr::null(), ptr::null(), 0);
                    while archive_entry_xattr_next(e, &mut name, &mut value, &mut size)
                        == ARCHIVE_OK
                    {
                        // SAFETY: libarchive owns both until the next header.
                        let Some(name) = cbytes(name) else { continue };
                        let value = if value.is_null() {
                            Vec::new()
                        } else {
                            std::slice::from_raw_parts(value.cast::<u8>(), size).to_vec()
                        };
                        xattrs.push((name, value));
                    }
                    xattrs
                },
            }))
        }
    }

    /// Read the current member's data; 0 at its end.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        // SAFETY: live handle; `buf` is writable for its length.
        let n = unsafe { archive_read_data(self.a, buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            Ok(n as usize)
        } else if n as libc::c_int == ARCHIVE_WARN {
            self.warnings.push(self.message());
            Ok(0)
        } else {
            Err(self.error(n as libc::c_int))
        }
    }

    /// Skip the current member's data (cheap for indexed formats).
    pub fn skip(&mut self) -> Result<(), Error> {
        // SAFETY: live handle.
        let rc = unsafe { archive_read_data_skip(self.a) };
        if rc == ARCHIVE_OK || rc == ARCHIVE_WARN || rc == ARCHIVE_EOF {
            Ok(())
        } else {
            Err(self.error(rc))
        }
    }

    /// Container and filters. Known after the first `next_header()`.
    pub fn format(&self) -> FormatInfo {
        // SAFETY: live handle; returned strings are owned by it.
        unsafe {
            let n = archive_filter_count(self.a);
            let filters = (0..n)
                .filter_map(|i| cstr(archive_filter_name(self.a, i)))
                .filter(|f| f != "none")
                .collect();
            FormatInfo {
                code: archive_format(self.a),
                name: cstr(archive_format_name(self.a)).unwrap_or_default(),
                filters,
            }
        }
    }

    /// Bytes read from the archive file so far (compressed), for progress on streams.
    pub fn packed_position(&self) -> u64 {
        // SAFETY: live handle; -1 asks for the outermost (raw file) filter.
        unsafe { archive_filter_bytes(self.a, -1) }.max(0) as u64
    }

    /// Whether the archive has encrypted members: `Some(true/false)`, or `None` when the
    /// format can't tell yet.
    pub fn has_encrypted(&self) -> Option<bool> {
        // SAFETY: live handle.
        match unsafe { archive_read_has_encrypted_entries(self.a) } {
            1.. => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    /// libarchive's errno for the last failure (EIO, ENOMEM…), 0 if none.
    pub fn errno(&self) -> i32 {
        // SAFETY: live handle.
        unsafe { archive_errno(self.a) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAC-Z1: a Mac build with the fetched source carries libarchive 3.8, not the system's.
    #[test]
    fn the_library_is_one_xxplorer_can_use() {
        let v = version();
        assert!(v.starts_with("libarchive 3."), "{v}");
        if cfg!(xx_bundled_libarchive) {
            assert!(v.starts_with("libarchive 3.8."), "{v}");
        }
    }

    /// A gzip-compressed tar with a name outside ASCII, a stored zip with one in UTF-8 and one
    /// in code page 437, and what isn't an archive.
    #[test]
    fn names_are_the_bytes_that_were_stored() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str, data: &[u8], opts: &OpenOptions| {
            let path = folder.path().join(name);
            std::fs::write(&path, data).unwrap();
            let mut reader = open(&path, opts)?;
            let mut found = Vec::new();
            while let Some(header) = reader.next_header()? {
                let mut data = vec![0; 64];
                let length = reader.read(&mut data)?;
                data.truncate(length);
                found.push((header.path, data));
            }
            Ok::<_, Error>(found)
        };
        let plain = OpenOptions::default();
        let zip = [
            stored("Gro\u{df}e \u{65e5}.txt".as_bytes(), 0x800),
            stored(b"caf\x82.txt", 0),
        ];
        let zip = zipped(&zip);
        let said = |name: &[u8]| (name.to_vec(), b"hello".to_vec());
        let mut names = read("names \u{65e5}.zip", &zip, &plain).unwrap();
        if cfg!(windows) {
            // An old name is read in the computer's own code page, as Explorer does.
            let old = String::from_utf8(names.pop().unwrap().0).unwrap();
            assert!(old.starts_with("caf") && old.ends_with(".txt"), "{old}");
            names.push(said(b"caf\x82.txt"));
        }
        assert_eq!(
            names,
            [
                said("Gro\u{df}e \u{65e5}.txt".as_bytes()),
                said(b"caf\x82.txt")
            ]
        );
        let dos = OpenOptions {
            zip_charset: Some("CP437".into()),
            ..Default::default()
        };
        // Macs take the accent apart.
        let cafe = String::from_utf8(read("names.zip", &zip, &dos).unwrap()[1].0.clone()).unwrap();
        assert!(
            ["caf\u{e9}.txt", "cafe\u{301}.txt"].contains(&&cafe[..]),
            "{cafe}"
        );
        assert!(matches!(
            read("no.zip", b"just some words", &plain),
            Err(Error::NotAnArchive(_))
        ));
    }

    /// A tar from Linux: its names are UTF-8, and nothing in it says so.
    #[test]
    fn names_in_a_plain_tar_are_utf8() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("x.tar");
        let (name, target) = ("S\u{f6}mmar \u{2014} \u{65e5}.txt", "\u{fc}ber/\u{672c}");
        let mut tar = [0; 512 * 3];
        let mut put = |at: usize, bytes: &[u8]| tar[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, name.as_bytes());
        put(100, b"0000777\0");
        put(108, b"0000000\0");
        put(116, b"0000000\0");
        put(124, b"00000000000\0");
        put(136, b"00000000000\0");
        put(148, b"        ");
        put(156, b"2");
        put(157, target.as_bytes());
        put(257, b"ustar\x0000");
        let sum: u32 = tar[..512].iter().map(|&b| u32::from(b)).sum();
        tar[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        std::fs::write(&path, tar).unwrap();
        let mut reader = open(&path, &OpenOptions::default()).unwrap();
        let header = reader.next_header().unwrap().unwrap();
        assert_eq!(String::from_utf8(header.path).unwrap(), name);
        assert_eq!(String::from_utf8(header.link.unwrap()).unwrap(), target);
    }

    /// A volume set is read as one, from folders whose names aren't ASCII.
    #[test]
    fn volumes_are_read_as_one() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("Gr\u{fc}\u{df}e \u{65e5}");
        std::fs::create_dir(&folder).unwrap();
        let zip = zipped(&[stored(b"a.txt", 0)]);
        let paths = [folder.join("x.zip.001"), folder.join("x.zip.002")];
        std::fs::write(&paths[0], &zip[..40]).unwrap();
        std::fs::write(&paths[1], &zip[40..]).unwrap();
        let mut reader = Reader::open_volumes(&paths, &OpenOptions::default()).unwrap();
        assert_eq!(reader.next_header().unwrap().unwrap().path, b"a.txt");
        let mut data = [0; 16];
        assert_eq!(reader.read(&mut data).unwrap(), 5);
        assert_eq!(&data[..5], b"hello");
    }

    fn open(path: &Path, opts: &OpenOptions) -> Result<Reader, Error> {
        let file = std::fs::File::open(path).unwrap();
        #[cfg(windows)]
        return Reader::open_file(file, opts);
        #[cfg(unix)]
        {
            use std::os::fd::IntoRawFd;
            // Left open: the reader uses it.
            Reader::open_fd(file.into_raw_fd(), opts)
        }
    }

    /// One stored member that says hello: its local header with data, and its central header.
    fn stored(name: &[u8], flags: u16) -> (Vec<u8>, Vec<u8>) {
        let mut common = Vec::new();
        for short in [20, flags, 0, 0, 0x5c21] {
            common.extend(short.to_le_bytes());
        }
        for long in [0x3610_a686_u32, 5, 5] {
            common.extend(long.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        let local = [b"PK\x03\x04", &common[..], name, b"hello"].concat();
        let central = [b"PK\x01\x02\x14\0", &common[..], &[0; 10]].concat();
        (local, [&central[..], &[0; 4], name].concat())
    }

    fn zipped(members: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let (mut data, mut directory) = (Vec::new(), Vec::new());
        for (local, central) in members {
            let mut central = central.clone();
            central[42..46].copy_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend(central);
            data.extend(local);
        }
        let start = data.len() as u32;
        data.extend(&directory);
        data.extend(b"PK\x05\x06\0\0\0\0");
        data.extend((members.len() as u16).to_le_bytes());
        data.extend((members.len() as u16).to_le_bytes());
        data.extend((directory.len() as u32).to_le_bytes());
        data.extend(start.to_le_bytes());
        data.extend([0, 0]);
        data
    }
}
