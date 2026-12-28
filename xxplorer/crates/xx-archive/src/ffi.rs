//! The dozen libarchive calls xxplorer uses, declared by hand against the system
//! `libarchive.so` (3.x; pacman depends on it, so it is always present on Arch), or on macOS and
//! Windows the 3.8 that `build.rs` compiles in. This is the
//! only unsafe code in the crate; [`crate::reader`] wraps it.

#![allow(non_camel_case_types)]

use libc::{c_char, c_int, c_void, size_t, time_t};

/// `mode_t`, as libarchive has it.
#[cfg(windows)]
pub type Mode = u16;
#[cfg(unix)]
pub type Mode = libc::mode_t;

#[repr(C)]
pub struct archive {
    _private: [u8; 0],
}

#[repr(C)]
pub struct archive_entry {
    _private: [u8; 0],
}

pub const ARCHIVE_EOF: c_int = 1;
pub const ARCHIVE_OK: c_int = 0;
pub const ARCHIVE_WARN: c_int = -20;

pub const AE_IFMT: Mode = 0o170000;
pub const AE_IFREG: Mode = 0o100000;
pub const AE_IFLNK: Mode = 0o120000;
pub const AE_IFDIR: Mode = 0o040000;

pub const ARCHIVE_FORMAT_BASE_MASK: c_int = 0xff0000;
pub const ARCHIVE_FORMAT_CPIO: c_int = 0x10000;
pub const ARCHIVE_FORMAT_TAR: c_int = 0x30000;
pub const ARCHIVE_FORMAT_ISO9660: c_int = 0x40000;
pub const ARCHIVE_FORMAT_ZIP: c_int = 0x50000;
pub const ARCHIVE_FORMAT_AR: c_int = 0x70000;
pub const ARCHIVE_FORMAT_RAW: c_int = 0x90000;
pub const ARCHIVE_FORMAT_XAR: c_int = 0xA0000;
pub const ARCHIVE_FORMAT_LHA: c_int = 0xB0000;
pub const ARCHIVE_FORMAT_CAB: c_int = 0xC0000;
pub const ARCHIVE_FORMAT_RAR: c_int = 0xD0000;
pub const ARCHIVE_FORMAT_7ZIP: c_int = 0xE0000;
pub const ARCHIVE_FORMAT_RAR_V5: c_int = 0x100000;

// On macOS and Windows build.rs links libarchive: the bundled 3.8, or on a Mac the system's when
// it isn't fetched.
#[cfg_attr(not(any(target_os = "macos", windows)), link(name = "archive"))]
unsafe extern "C" {
    pub fn archive_version_string() -> *const c_char;

    pub fn archive_read_new() -> *mut archive;
    pub fn archive_read_support_filter_all(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_7zip(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_ar(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_cab(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_cpio(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_iso9660(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_lha(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_rar(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_rar5(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_tar(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_xar(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_zip(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_raw(a: *mut archive) -> c_int;
    pub fn archive_read_support_format_empty(a: *mut archive) -> c_int;
    pub fn archive_read_add_passphrase(a: *mut archive, passphrase: *const c_char) -> c_int;
    pub fn archive_read_set_options(a: *mut archive, options: *const c_char) -> c_int;
    pub fn archive_read_open_fd(a: *mut archive, fd: c_int, block_size: size_t) -> c_int;
    #[cfg(unix)]
    pub fn archive_read_open_filenames(
        a: *mut archive,
        filenames: *mut *const c_char,
        block_size: size_t,
    ) -> c_int;
    #[cfg(windows)]
    pub fn archive_read_open_filenames_w(
        a: *mut archive,
        filenames: *mut *const u16,
        block_size: size_t,
    ) -> c_int;
    pub fn archive_read_next_header(a: *mut archive, entry: *mut *mut archive_entry) -> c_int;
    pub fn archive_read_data(a: *mut archive, buf: *mut c_void, size: size_t) -> isize;
    pub fn archive_read_data_skip(a: *mut archive) -> c_int;
    pub fn archive_read_free(a: *mut archive) -> c_int;
    pub fn archive_read_has_encrypted_entries(a: *mut archive) -> c_int;

    pub fn archive_error_string(a: *mut archive) -> *const c_char;
    pub fn archive_errno(a: *mut archive) -> c_int;
    pub fn archive_format(a: *mut archive) -> c_int;
    pub fn archive_format_name(a: *mut archive) -> *const c_char;
    pub fn archive_filter_count(a: *mut archive) -> c_int;
    pub fn archive_filter_name(a: *mut archive, n: c_int) -> *const c_char;
    pub fn archive_filter_bytes(a: *mut archive, n: c_int) -> i64;

    pub fn archive_entry_pathname(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_pathname_utf8(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_filetype(e: *mut archive_entry) -> Mode;
    pub fn archive_entry_perm(e: *mut archive_entry) -> Mode;
    pub fn archive_entry_size(e: *mut archive_entry) -> i64;
    pub fn archive_entry_size_is_set(e: *mut archive_entry) -> c_int;
    pub fn archive_entry_mtime(e: *mut archive_entry) -> time_t;
    pub fn archive_entry_mtime_is_set(e: *mut archive_entry) -> c_int;
    pub fn archive_entry_symlink(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_symlink_utf8(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_hardlink(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_hardlink_utf8(e: *mut archive_entry) -> *const c_char;
    pub fn archive_entry_is_encrypted(e: *mut archive_entry) -> c_int;
    pub fn archive_entry_mac_metadata(e: *mut archive_entry, size: *mut size_t) -> *const c_void;
    pub fn archive_entry_xattr_reset(e: *mut archive_entry) -> c_int;
    pub fn archive_entry_xattr_next(
        e: *mut archive_entry,
        name: *mut *const c_char,
        value: *mut *const c_void,
        size: *mut size_t,
    ) -> c_int;
}
