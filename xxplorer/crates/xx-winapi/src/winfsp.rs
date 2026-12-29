//! WIN-N06: a folder that this program serves, as a network drive, through WinFsp.
//!
//! WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos,
//! <https://github.com/winfsp/winfsp>. Its driver and library are installed by the person and
//! loaded when a drive is first shown; nothing of it comes with xxplorer. The declarations here
//! are written after its documented interface.
//!
//! Only the account that runs this program may open anything on the drive. WinFsp checks that
//! against the descriptor from here, also for the drive's `\\` name, which other accounts on the
//! computer can type.

use std::ffi::c_void;
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStringExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr::{self, null, null_mut};
use std::sync::OnceLock;

use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, FreeLibrary, HMODULE, NTSTATUS, RtlNtStatusToDosError,
    STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INTERNAL_ERROR, STATUS_SUCCESS,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::GetSecurityDescriptorLength;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_SYMLINK;
use windows_sys::{s, w};

use crate::instance_pipe::{LocalAllocation, current_user, wide};

/// The oldest WinFsp that is used: earlier ones let any account become an administrator
/// (CVE-2026-3006, CVE-2026-7162).
const OLDEST: (u32, u32) = (2, 2);

/// Threads that answer Windows. Each waits for the far side, so more than there are processors.
const THREADS: u32 = 16;

/// Why there can't be a drive.
#[derive(Debug)]
pub enum Unavailable {
    NotInstalled,
    /// Its version.
    TooOld(String),
    Failed(io::Error),
}

/// What Windows is told about a file or folder. Times are FILETIMEs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Item {
    /// Different for every item, and never used again for another.
    pub id: u64,
    pub folder: bool,
    pub link: bool,
    pub hidden: bool,
    pub read_only: bool,
    pub size: u64,
    pub accessed: u64,
    pub modified: u64,
}

/// What to change; `None` leaves it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Change {
    pub read_only: Option<bool>,
    pub accessed: Option<u64>,
    pub modified: Option<u64>,
}

type Answer<T> = Result<T, NTSTATUS>;

/// The folder behind a drive. Names start with `\` and come from any program; the calls come from
/// several threads at once.
pub trait Served: Send + Sync + 'static {
    /// One open handle.
    type Open: Send + Sync + 'static;

    /// The size of the disk and what is free, in bytes.
    fn space(&self) -> Answer<(u64, u64)>;
    fn look(&self, name: &[u16]) -> Answer<Item>;
    /// With `itself` a link is opened and not what it points at.
    fn open(&self, name: &[u16], itself: bool) -> Answer<(Self::Open, Item)>;
    fn create(&self, name: &[u16], folder: bool, read_only: bool) -> Answer<(Self::Open, Item)>;
    /// Bytes read; the status for the end of the file if there are none.
    fn read(&self, open: &Self::Open, offset: u64, buffer: &mut [u8]) -> Answer<usize>;
    /// `offset` is `None` for the end of the file. `within_size` leaves out what would make it
    /// longer.
    fn write(
        &self,
        open: &Self::Open,
        offset: Option<u64>,
        within_size: bool,
        data: &[u8],
    ) -> Answer<(usize, Item)>;
    fn flush(&self, open: &Self::Open) -> Answer<Item>;
    fn info(&self, open: &Self::Open) -> Answer<Item>;
    fn set_basic(&self, open: &Self::Open, change: Change) -> Answer<Item>;
    /// With `reserve` the space set aside for the file, which can only make it shorter.
    fn set_size(&self, open: &Self::Open, size: u64, reserve: bool) -> Answer<Item>;
    fn can_delete(&self, open: &Self::Open) -> Answer<()>;
    /// The last handle is closing, and the item is to go. Windows hears of no failure.
    fn delete(&self, open: &Self::Open);
    fn rename(&self, open: &Self::Open, to: &[u16], replace: bool) -> Answer<()>;
    /// Give `next` every entry after the one named `after`, always in the same order, until it
    /// has no room and answers `false`.
    fn list(
        &self,
        open: &Self::Open,
        after: Option<&[u16]>,
        next: &mut dyn FnMut(&[u16], &Item) -> bool,
    ) -> Answer<()>;
    /// Where a link leads, from the folder it is in.
    fn link_target(&self, open: &Self::Open) -> Answer<Vec<u16>>;
    fn close(&self, open: Self::Open);
}

/// What the drive is called.
pub struct Names<'a> {
    /// The two parts of its name, `\\server\share`. A number is added to the second if there is
    /// such a drive already.
    pub server: &'a str,
    pub share: &'a str,
    /// At most 32 characters are kept.
    pub label: &'a str,
    /// The kind of file system.
    pub kind: &'a str,
}

/// A drive, until it is dropped or this program ends.
pub struct Drive {
    api: &'static Api,
    raw: *mut RawFileSystem,
    // Both are used by WinFsp until the drive is gone.
    _context: Box<dyn Send + Sync>,
    _table: Box<Interface>,
    root: PathBuf,
}

// SAFETY: WinFsp's calls on a file system may come from any thread, and only `drop` makes one.
unsafe impl Send for Drive {}
unsafe impl Sync for Drive {}

struct Context<T> {
    served: T,
    descriptor: Vec<u64>,
    /// Its length in bytes.
    descriptor_size: usize,
    label: Vec<u16>,
    api: &'static Api,
}

#[repr(C)]
struct RawFileSystem {
    version: u16,
    user_context: *mut c_void,
    // More follows, of no use here.
}

#[repr(C)]
struct VolumeParams {
    version: u16,
    sector_size: u16,
    sectors_per_unit: u16,
    longest_name: u16,
    created: u64,
    serial: u32,
    transact_timeout: u32,
    irp_timeout: u32,
    irp_capacity: u32,
    file_info_timeout: u32,
    flags: u32,
    prefix: [u16; 192],
    kind: [u16; 16],
    more_flags: u32,
    more_timeouts: [u32; 5],
    control_code: u32,
    reserved: u32,
    reserved_wide: [u64; 2],
}
const _: () = assert!(size_of::<VolumeParams>() == 504);

const CASE_SENSITIVE: u32 = 1;
const CASE_PRESERVED: u32 = 1 << 1;
const UNICODE: u32 = 1 << 2;
const REPARSE_POINTS: u32 = 1 << 4;
/// Tell us of a closed handle only if something was done with it.
const CLEANUP_WHEN_MODIFIED: u32 = 1 << 10;
/// Each handle has a context of its own.
const CONTEXT_PER_HANDLE: u32 = 1 << 16;

#[repr(C)]
struct VolumeInfo {
    total: u64,
    free: u64,
    label_bytes: u16,
    label: [u16; 32],
}
const _: () = assert!(size_of::<VolumeInfo>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
struct FileInfo {
    attributes: u32,
    reparse_tag: u32,
    allocated: u64,
    size: u64,
    created: u64,
    accessed: u64,
    written: u64,
    changed: u64,
    id: u64,
    hard_links: u32,
    ea_size: u32,
}
const _: () = assert!(size_of::<FileInfo>() == 72);

const LONGEST_NAME: usize = 255;

#[repr(C)]
struct DirInfo {
    size: u16,
    info: FileInfo,
    padding: [u64; 3],
    name: [u16; LONGEST_NAME],
}
const DIR_INFO_HEAD: usize = std::mem::offset_of!(DirInfo, name);
const _: () = assert!(DIR_INFO_HEAD == 104);

type Fs = *mut RawFileSystem;
type Handle = *mut c_void;
type Unused = Option<unsafe extern "C" fn()>;

/// WinFsp's table of callbacks: 64 of them, in its order.
#[repr(C)]
struct Interface {
    volume_info: unsafe extern "C" fn(Fs, *mut VolumeInfo) -> NTSTATUS,
    set_label: Unused,
    security_by_name:
        unsafe extern "C" fn(Fs, *const u16, *mut u32, *mut c_void, *mut usize) -> NTSTATUS,
    create: unsafe extern "C" fn(
        Fs,
        *const u16,
        u32,
        u32,
        u32,
        *mut c_void,
        u64,
        *mut Handle,
        *mut FileInfo,
    ) -> NTSTATUS,
    open: unsafe extern "C" fn(Fs, *const u16, u32, u32, *mut Handle, *mut FileInfo) -> NTSTATUS,
    overwrite: unsafe extern "C" fn(Fs, Handle, u32, u8, u64, *mut FileInfo) -> NTSTATUS,
    cleanup: unsafe extern "C" fn(Fs, Handle, *const u16, u32),
    close: unsafe extern "C" fn(Fs, Handle),
    read: unsafe extern "C" fn(Fs, Handle, *mut u8, u64, u32, *mut u32) -> NTSTATUS,
    write: unsafe extern "C" fn(
        Fs,
        Handle,
        *const u8,
        u64,
        u32,
        u8,
        u8,
        *mut u32,
        *mut FileInfo,
    ) -> NTSTATUS,
    flush: unsafe extern "C" fn(Fs, Handle, *mut FileInfo) -> NTSTATUS,
    file_info: unsafe extern "C" fn(Fs, Handle, *mut FileInfo) -> NTSTATUS,
    set_basic: unsafe extern "C" fn(Fs, Handle, u32, u64, u64, u64, u64, *mut FileInfo) -> NTSTATUS,
    set_size: unsafe extern "C" fn(Fs, Handle, u64, u8, *mut FileInfo) -> NTSTATUS,
    can_delete: unsafe extern "C" fn(Fs, Handle, *const u16) -> NTSTATUS,
    rename: unsafe extern "C" fn(Fs, Handle, *const u16, *const u16, u8) -> NTSTATUS,
    security: unsafe extern "C" fn(Fs, Handle, *mut c_void, *mut usize) -> NTSTATUS,
    set_security: Unused,
    read_directory: unsafe extern "C" fn(
        Fs,
        Handle,
        *const u16,
        *const u16,
        *mut c_void,
        u32,
        *mut u32,
    ) -> NTSTATUS,
    resolve_reparse_points: Unused,
    reparse_point:
        unsafe extern "C" fn(Fs, Handle, *const u16, *mut c_void, *mut usize) -> NTSTATUS,
    /// From `SetReparsePoint` to the last reserved one.
    rest: [Unused; 43],
}
const _: () = assert!(size_of::<Interface>() == 64 * size_of::<usize>());

struct Api {
    create: unsafe extern "C" fn(
        *const u16,
        *const VolumeParams,
        *const Interface,
        *mut Fs,
    ) -> NTSTATUS,
    delete: unsafe extern "C" fn(Fs),
    set_mount_point: unsafe extern "C" fn(Fs, *const u16) -> NTSTATUS,
    mount_point: unsafe extern "C" fn(Fs) -> *const u16,
    start: unsafe extern "C" fn(Fs, u32) -> NTSTATUS,
    stop: unsafe extern "C" fn(Fs),
    add_dir_info: unsafe extern "C" fn(*const DirInfo, *mut c_void, u32, *mut u32) -> u8,
}

impl Api {
    /// WinFsp's library, loaded once and kept. Until it could be loaded, each call looks again:
    /// the person may have installed it meanwhile.
    fn get() -> Result<&'static Self, Unavailable> {
        static LOADED: OnceLock<Api> = OnceLock::new();
        if let Some(api) = LOADED.get() {
            return Ok(api);
        }
        let api = Self::load()?;
        Ok(LOADED.get_or_init(|| api))
    }

    fn load() -> Result<Self, Unavailable> {
        let folder = install_folder().ok_or(Unavailable::NotInstalled)?;
        let file = if cfg!(target_arch = "aarch64") {
            "winfsp-a64.dll"
        } else {
            "winfsp-x64.dll"
        };
        let path = folder.join("bin").join(file);
        if !path.is_absolute() || !path.is_file() {
            return Err(Unavailable::NotInstalled);
        }
        let name = crate::openers::wide(path.as_os_str());
        // SAFETY: a NUL-terminated full path, in a folder that only administrators set and
        // change. What it needs itself comes from Windows' own folder.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return Err(Unavailable::Failed(io::Error::last_os_error()));
        }
        let loaded = Self::from(module);
        if loaded.is_err() {
            // SAFETY: loaded above, and nothing of it is kept.
            unsafe { FreeLibrary(module) };
        }
        loaded
    }

    #[expect(
        clippy::missing_transmute_annotations,
        reason = "the fields' types say it"
    )]
    fn from(module: HMODULE) -> Result<Self, Unavailable> {
        macro_rules! symbol {
            ($name:literal) => {{
                // SAFETY: the module is loaded, and the name ends in NUL.
                let found = unsafe { GetProcAddress(module, s!($name)) };
                let found = found.ok_or_else(|| Unavailable::Failed(io::Error::last_os_error()))?;
                // SAFETY: WinFsp's own function of that name, declared as in its header.
                unsafe { std::mem::transmute(found) }
            }};
        }
        let version: unsafe extern "C" fn(*mut u32) -> NTSTATUS = symbol!("FspVersion");
        let mut found = 0;
        // SAFETY: a writable number.
        check(unsafe { version(&mut found) })?;
        let found = (found >> 16, found & 0xffff);
        if found < OLDEST {
            return Err(Unavailable::TooOld(format!("{}.{}", found.0, found.1)));
        }
        Ok(Self {
            create: symbol!("FspFileSystemCreate"),
            delete: symbol!("FspFileSystemDelete"),
            set_mount_point: symbol!("FspFileSystemSetMountPoint"),
            mount_point: symbol!("FspFileSystemMountPointF"),
            start: symbol!("FspFileSystemStartDispatcher"),
            stop: symbol!("FspFileSystemStopDispatcher"),
            add_dir_info: symbol!("FspFileSystemAddDirInfo"),
        })
    }
}

/// Where WinFsp's setup put it.
fn install_folder() -> Option<PathBuf> {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: NUL-terminated names, and a buffer as long as it says. Windows ends it with NUL.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("Software\\WOW6432Node\\WinFsp"),
            w!("InstallDir"),
            RRF_RT_REG_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let end = text.iter().position(|&c| c == 0)?;
    (status == 0 && end > 0).then(|| std::ffi::OsString::from_wide(&text[..end]).into())
}

fn check(status: NTSTATUS) -> Result<(), Unavailable> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: turns one number into another.
    let code = unsafe { RtlNtStatusToDosError(status) };
    Err(Unavailable::Failed(io::Error::from_raw_os_error(
        code as i32,
    )))
}

/// Whether a drive can be shown at all.
pub fn available() -> Result<(), Unavailable> {
    Api::get().map(drop)
}

/// Show `served` as a drive, with the last letter that is free.
pub fn mount<T: Served>(served: T, names: &Names<'_>) -> Result<Drive, Unavailable> {
    let api = Api::get()?;
    let (descriptor, descriptor_size) = only_me().map_err(Unavailable::Failed)?;
    let context = Box::new(Context {
        served,
        descriptor,
        descriptor_size,
        label: names.label.encode_utf16().take(32).collect(),
        api,
    });
    let mut params = VolumeParams {
        version: size_of::<VolumeParams>() as u16,
        sector_size: 4096,
        sectors_per_unit: 1,
        longest_name: LONGEST_NAME as u16,
        created: 0,
        // So that no two drives look like the same one to programs that compare files.
        serial: serial(),
        transact_timeout: 0,
        irp_timeout: 0,
        irp_capacity: 0,
        file_info_timeout: 1000,
        flags: CASE_SENSITIVE
            | CASE_PRESERVED
            | UNICODE
            | REPARSE_POINTS
            | CLEANUP_WHEN_MODIFIED
            | CONTEXT_PER_HANDLE,
        prefix: [0; 192],
        kind: [0; 16],
        more_flags: 0,
        more_timeouts: [0; 5],
        control_code: 0,
        reserved: 0,
        reserved_wide: [0; 2],
    };
    let too_long = || Unavailable::Failed(io::ErrorKind::InvalidInput.into());
    copy_text(names.kind, &mut params.kind).ok_or_else(too_long)?;

    let table = Box::new(Callbacks::<T>::TABLE);
    let mut raw = null_mut();
    // SAFETY: the names end in NUL, and the table lives until the drive is gone.
    let mut create = |params| unsafe { (api.create)(w!("WinFsp.Net"), params, &*table, &mut raw) };
    let mut created = STATUS_SUCCESS;
    for number in 1..100 {
        let prefix = match number {
            1 => format!(r"\{}\{}", names.server, names.share),
            _ => format!(r"\{}\{} {number}", names.server, names.share),
        };
        params.prefix.fill(0);
        copy_text(&prefix, &mut params.prefix).ok_or_else(too_long)?;
        created = create(&params);
        // SAFETY: turns one number into another.
        let code = unsafe { RtlNtStatusToDosError(created) };
        // Another drive has the name, of this xxplorer or of another one.
        if !matches!(code, ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS) {
            break;
        }
    }
    check(created)?;
    // SAFETY: made above and not started, so nothing else uses it yet.
    unsafe { (*raw).user_context = ptr::from_ref(&*context).cast_mut().cast() };
    let mut drive = Drive {
        api,
        raw,
        _context: context,
        _table: table,
        root: PathBuf::new(),
    };
    // SAFETY: a live file system, and WinFsp chooses the letter. It answers from the start: some
    // programs look at a new drive at once.
    unsafe {
        check((api.start)(raw, THREADS))?;
        check((api.set_mount_point)(raw, null()))?;
        let letter = (api.mount_point)(raw);
        let mut root = text(letter).to_vec();
        root.push(u16::from(b'\\'));
        drive.root = std::ffi::OsString::from_wide(&root).into();
    }
    Ok(drive)
}

impl Drive {
    /// Its folder, such as `Z:\`.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        // SAFETY: the file system is live, and nothing here uses it afterwards. Once it is
        // stopped no callback runs, so the context and the table can go.
        unsafe {
            (self.api.stop)(self.raw);
            (self.api.delete)(self.raw);
        }
    }
}

fn serial() -> u32 {
    use std::hash::{BuildHasher, RandomState};
    // Not 0, which means that there is none.
    RandomState::new().hash_one(std::process::id()) as u32 | 1
}

fn copy_text(from: &str, to: &mut [u16]) -> Option<()> {
    let text = wide(from);
    to.get_mut(..text.len())?.copy_from_slice(&text);
    Some(())
}

/// A descriptor that lets this account do everything and nobody else anything, and its length.
fn only_me() -> io::Result<(Vec<u64>, usize)> {
    let me = current_user()?;
    let text = wide(&format!("O:{me}G:{me}D:P(A;;FA;;;{me})"));
    let mut made = null_mut();
    // SAFETY: NUL-terminated text and a writable pointer.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut made,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let made = LocalAllocation(made);
    // SAFETY: the descriptor Windows just made, in one piece and as long as it says.
    unsafe {
        let size = GetSecurityDescriptorLength(made.0) as usize;
        let mut copy = vec![0u64; size.div_ceil(8)];
        ptr::copy_nonoverlapping(made.0.cast::<u8>(), copy.as_mut_ptr().cast(), size);
        Ok((copy, size))
    }
}

/// # Safety
/// `text` is null or ends in NUL, and lives as long as the answer is used.
unsafe fn text<'a>(text: *const u16) -> &'a [u16] {
    if text.is_null() {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe {
        let length = (0..).find(|&at| *text.add(at) == 0).unwrap_or(0);
        std::slice::from_raw_parts(text, length)
    }
}

impl Item {
    fn attributes(&self) -> u32 {
        let mut attributes = 0;
        for (set, attribute) in [
            (self.folder, FILE_ATTRIBUTE_DIRECTORY),
            (self.link, FILE_ATTRIBUTE_REPARSE_POINT),
            (self.hidden, FILE_ATTRIBUTE_HIDDEN),
            (self.read_only, FILE_ATTRIBUTE_READONLY),
            // Windows gives it to every new file, and a copy without it would seem to have lost it.
            (!self.folder && !self.link, FILE_ATTRIBUTE_ARCHIVE),
        ] {
            if set {
                attributes |= attribute;
            }
        }
        attributes
    }

    fn info(&self) -> FileInfo {
        FileInfo {
            attributes: self.attributes(),
            reparse_tag: if self.link { IO_REPARSE_TAG_SYMLINK } else { 0 },
            allocated: self.size.next_multiple_of(4096),
            size: self.size,
            // Not every server knows when a file was made.
            created: self.modified,
            accessed: self.accessed,
            written: self.modified,
            changed: self.modified,
            id: self.id,
            hard_links: 0,
            ea_size: 0,
        }
    }
}

/// `IO_REPARSE_TAG_SYMLINK` with a relative target.
fn symlink_data(target: &[u16]) -> Option<Vec<u8>> {
    let bytes = u16::try_from(size_of_val(target)).ok()?;
    let length = 12 + u32::from(bytes) * 2;
    let mut data = Vec::with_capacity(8 + length as usize);
    data.extend(IO_REPARSE_TAG_SYMLINK.to_le_bytes());
    data.extend(u16::try_from(length).ok()?.to_le_bytes());
    data.extend([0; 2]);
    // The name to use, and the one to show.
    for number in [0, bytes, bytes, bytes] {
        data.extend(number.to_le_bytes());
    }
    // SYMLINK_FLAG_RELATIVE
    data.extend(1u32.to_le_bytes());
    for _ in 0..2 {
        data.extend(target.iter().flat_map(|c| c.to_le_bytes()));
    }
    Some(data)
}

struct Callbacks<T>(PhantomData<T>);

/// Run a callback. A panic must not reach WinFsp's code.
fn guarded(work: impl FnOnce() -> Answer<()>) -> NTSTATUS {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(Ok(())) => STATUS_SUCCESS,
        Ok(Err(status)) => status,
        Err(_) => STATUS_INTERNAL_ERROR,
    }
}

// SAFETY, for every callback: WinFsp calls them between `start` and the end of `stop`, with the
// file system that `mount` made and pointers that are good for the length of the call. A handle is
// a `Box` from `opened`, used until `close` takes it back.
impl<T: Served> Callbacks<T> {
    const TABLE: Interface = Interface {
        volume_info: Self::volume_info,
        set_label: None,
        security_by_name: Self::security_by_name,
        create: Self::create,
        open: Self::open,
        overwrite: Self::overwrite,
        cleanup: Self::cleanup,
        close: Self::close,
        read: Self::read,
        write: Self::write,
        flush: Self::flush,
        file_info: Self::file_info,
        set_basic: Self::set_basic,
        set_size: Self::set_size,
        can_delete: Self::can_delete,
        rename: Self::rename,
        security: Self::security,
        set_security: None,
        read_directory: Self::read_directory,
        resolve_reparse_points: None,
        reparse_point: Self::reparse_point,
        rest: [None; 43],
    };

    unsafe fn context<'a>(fs: Fs) -> &'a Context<T> {
        unsafe { &*(*fs).user_context.cast::<Context<T>>() }
    }

    unsafe fn handle<'a>(handle: Handle) -> &'a T::Open {
        unsafe { &*handle.cast::<T::Open>() }
    }

    unsafe fn opened(answer: (T::Open, Item), handle: *mut Handle, info: *mut FileInfo) {
        unsafe {
            handle.write(Box::into_raw(Box::new(answer.0)).cast());
            info.write(answer.1.info());
        }
    }

    unsafe extern "C" fn volume_info(fs: Fs, info: *mut VolumeInfo) -> NTSTATUS {
        guarded(|| unsafe {
            let context = Self::context(fs);
            let (total, free) = context.served.space()?;
            let mut label = [0; 32];
            label[..context.label.len()].copy_from_slice(&context.label);
            info.write(VolumeInfo {
                total,
                free,
                label_bytes: size_of_val(&context.label[..]) as u16,
                label,
            });
            Ok(())
        })
    }

    unsafe fn copy_descriptor(
        context: &Context<T>,
        descriptor: *mut c_void,
        size: *mut usize,
    ) -> Answer<()> {
        unsafe {
            if size.is_null() {
                return Ok(());
            }
            let room = size.replace(context.descriptor_size);
            if room < context.descriptor_size {
                return Err(STATUS_BUFFER_OVERFLOW);
            }
            if !descriptor.is_null() {
                let from = context.descriptor.as_ptr().cast::<u8>();
                ptr::copy_nonoverlapping(from, descriptor.cast(), context.descriptor_size);
            }
            Ok(())
        }
    }

    unsafe extern "C" fn security_by_name(
        fs: Fs,
        name: *const u16,
        attributes: *mut u32,
        descriptor: *mut c_void,
        size: *mut usize,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let context = Self::context(fs);
            let item = context.served.look(text(name))?;
            if !attributes.is_null() {
                // Links are followed by `served`, so Windows isn't told here that this is one.
                attributes.write(item.attributes() & !FILE_ATTRIBUTE_REPARSE_POINT);
            }
            Self::copy_descriptor(context, descriptor, size)
        })
    }

    unsafe extern "C" fn security(
        fs: Fs,
        _handle: Handle,
        descriptor: *mut c_void,
        size: *mut usize,
    ) -> NTSTATUS {
        guarded(|| unsafe { Self::copy_descriptor(Self::context(fs), descriptor, size) })
    }

    unsafe extern "C" fn create(
        fs: Fs,
        name: *const u16,
        options: u32,
        _access: u32,
        attributes: u32,
        _descriptor: *mut c_void,
        _allocation: u64,
        handle: *mut Handle,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let folder = options & FILE_DIRECTORY_FILE != 0;
            let read_only = attributes & FILE_ATTRIBUTE_READONLY != 0;
            let made = Self::context(fs)
                .served
                .create(text(name), folder, read_only)?;
            Self::opened(made, handle, info);
            Ok(())
        })
    }

    unsafe extern "C" fn open(
        fs: Fs,
        name: *const u16,
        options: u32,
        _access: u32,
        handle: *mut Handle,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let itself = options & FILE_OPEN_REPARSE_POINT != 0;
            let opened = Self::context(fs).served.open(text(name), itself)?;
            Self::opened(opened, handle, info);
            Ok(())
        })
    }

    unsafe extern "C" fn overwrite(
        fs: Fs,
        handle: Handle,
        _attributes: u32,
        _replace: u8,
        _allocation: u64,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let item = (Self::context(fs).served).set_size(Self::handle(handle), 0, false)?;
            info.write(item.info());
            Ok(())
        })
    }

    unsafe extern "C" fn cleanup(fs: Fs, handle: Handle, _name: *const u16, flags: u32) {
        const DELETE: u32 = 1;
        guarded(|| unsafe {
            if flags & DELETE != 0 {
                Self::context(fs).served.delete(Self::handle(handle));
            }
            Ok(())
        });
    }

    unsafe extern "C" fn close(fs: Fs, handle: Handle) {
        guarded(|| unsafe {
            let open = Box::from_raw(handle.cast::<T::Open>());
            Self::context(fs).served.close(*open);
            Ok(())
        });
    }

    unsafe extern "C" fn read(
        fs: Fs,
        handle: Handle,
        buffer: *mut u8,
        offset: u64,
        length: u32,
        done: *mut u32,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            if length > 0 {
                let buffer = std::slice::from_raw_parts_mut(buffer, length as usize);
                let served = &Self::context(fs).served;
                done.write(served.read(Self::handle(handle), offset, buffer)? as u32);
            }
            Ok(())
        })
    }

    unsafe extern "C" fn write(
        fs: Fs,
        handle: Handle,
        data: *const u8,
        offset: u64,
        length: u32,
        at_end: u8,
        within_size: u8,
        done: *mut u32,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let data = match length {
                0 => &[],
                _ => std::slice::from_raw_parts(data, length as usize),
            };
            let offset = (at_end == 0).then_some(offset);
            let served = &Self::context(fs).served;
            let (written, item) =
                served.write(Self::handle(handle), offset, within_size != 0, data)?;
            done.write(written as u32);
            info.write(item.info());
            Ok(())
        })
    }

    unsafe extern "C" fn flush(fs: Fs, handle: Handle, info: *mut FileInfo) -> NTSTATUS {
        guarded(|| unsafe {
            // Without a handle the whole drive is meant; nothing waits here to be written.
            if !handle.is_null() {
                info.write(
                    (Self::context(fs).served)
                        .flush(Self::handle(handle))?
                        .info(),
                );
            }
            Ok(())
        })
    }

    unsafe extern "C" fn file_info(fs: Fs, handle: Handle, info: *mut FileInfo) -> NTSTATUS {
        guarded(|| unsafe {
            info.write(
                (Self::context(fs).served)
                    .info(Self::handle(handle))?
                    .info(),
            );
            Ok(())
        })
    }

    unsafe extern "C" fn set_basic(
        fs: Fs,
        handle: Handle,
        attributes: u32,
        _created: u64,
        accessed: u64,
        written: u64,
        _changed: u64,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let given = |time: u64| (time != 0).then_some(time);
            let change = Change {
                read_only: (attributes != INVALID_FILE_ATTRIBUTES)
                    .then_some(attributes & FILE_ATTRIBUTE_READONLY != 0),
                accessed: given(accessed),
                modified: given(written),
            };
            let item = (Self::context(fs).served).set_basic(Self::handle(handle), change)?;
            info.write(item.info());
            Ok(())
        })
    }

    unsafe extern "C" fn set_size(
        fs: Fs,
        handle: Handle,
        size: u64,
        reserve: u8,
        info: *mut FileInfo,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let served = &Self::context(fs).served;
            let item = served.set_size(Self::handle(handle), size, reserve != 0)?;
            info.write(item.info());
            Ok(())
        })
    }

    unsafe extern "C" fn can_delete(fs: Fs, handle: Handle, _name: *const u16) -> NTSTATUS {
        guarded(|| unsafe { (Self::context(fs).served).can_delete(Self::handle(handle)) })
    }

    unsafe extern "C" fn rename(
        fs: Fs,
        handle: Handle,
        _name: *const u16,
        to: *const u16,
        replace: u8,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            (Self::context(fs).served).rename(Self::handle(handle), text(to), replace != 0)
        })
    }

    unsafe extern "C" fn read_directory(
        fs: Fs,
        handle: Handle,
        _pattern: *const u16,
        after: *const u16,
        buffer: *mut c_void,
        length: u32,
        done: *mut u32,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let context = Self::context(fs);
            let add = |entry: *const DirInfo| {
                (context.api.add_dir_info)(entry, buffer, length, done) != 0
            };
            let after = (!after.is_null()).then(|| text(after));
            let mut all = true;
            let mut next = |name: &[u16], item: &Item| {
                if name.len() > LONGEST_NAME {
                    return true;
                }
                let mut entry = DirInfo {
                    size: (DIR_INFO_HEAD + size_of_val(name)) as u16,
                    info: item.info(),
                    padding: [0; 3],
                    name: [0; LONGEST_NAME],
                };
                entry.name[..name.len()].copy_from_slice(name);
                all = add(&entry);
                all
            };
            (context.served).list(Self::handle(handle), after, &mut next)?;
            if all {
                // The end of the folder.
                add(null());
            }
            Ok(())
        })
    }

    unsafe extern "C" fn reparse_point(
        fs: Fs,
        handle: Handle,
        _name: *const u16,
        buffer: *mut c_void,
        size: *mut usize,
    ) -> NTSTATUS {
        guarded(|| unsafe {
            let target = (Self::context(fs).served).link_target(Self::handle(handle))?;
            let data = symlink_data(&target).ok_or(STATUS_BUFFER_TOO_SMALL)?;
            if size.replace(data.len()) < data.len() {
                return Err(STATUS_BUFFER_TOO_SMALL);
            }
            ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast(), data.len());
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_reads_as_a_relative_one() {
        let target: Vec<u16> = r"..\a".encode_utf16().collect();
        let data = symlink_data(&target).unwrap();
        assert_eq!(data[..4], IO_REPARSE_TAG_SYMLINK.to_le_bytes());
        assert_eq!(
            data.len(),
            8 + usize::from(u16::from_le_bytes([data[4], data[5]]))
        );
        assert_eq!(data[8..20], [0, 0, 8, 0, 8, 0, 8, 0, 1, 0, 0, 0]);
        assert_eq!(data[20..28], data[28..]);
        assert!(symlink_data(&vec![0x61; 20_000]).is_none());
    }

    #[test]
    fn the_descriptor_names_this_account_alone() {
        let (descriptor, size) = only_me().unwrap();
        assert!(size > 20 && size <= size_of_val(&descriptor[..]));
    }
}
