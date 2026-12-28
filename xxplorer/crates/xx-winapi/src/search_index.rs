//! Windows' own search index (WIN-Q02): whether it runs and knows a folder, and what it finds.

use std::ffi::{OsString, c_void};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance};
use windows::Win32::System::Search::{
    CATALOG_STATUS_FULL_CRAWL, CATALOG_STATUS_PAUSED, CATALOG_STATUS_RECOVERING,
    CATALOG_STATUS_SHUTTING_DOWN, CSearchManager, CatalogPausedReason, CatalogStatus,
    DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPART_LENGTH, DBPART_STATUS,
    DBPART_VALUE, DBSTATUS_S_OK, DBTYPE_WSTR, HACCESSOR, IAccessor, ICommandText, IDBCreateCommand,
    IDBCreateSession, IDBInitialize, IRowset, ISearchCatalogManager, ISearchManager,
};
use windows::core::{GUID, Interface, PCWSTR, w};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_HANDLE,
    SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
};

use crate::openers::{Apartment, failed, own_apartment, wide};

/// Windows Search's OLE DB provider, "Search.CollatorDSO".
const PROVIDER: GUID = GUID::from_u128(0x9e175b8b_f52a_11d8_b9a5_505054503030);
/// DBGUID_DEFAULT: the provider's own language, which is SQL.
const SQL: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);
/// Rows fetched at a time.
const ROWS: usize = 64;
/// Longer addresses don't fit an NTFS path.
const LONGEST: usize = 32_768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Turned off, or not installed.
    Off,
    /// It knows what it covers, but for the few changes it is reading in.
    Ready,
    /// It doesn't know everything yet; about so many items are waiting.
    Building(u64),
    /// Windows holds it back, as on battery.
    Paused,
}

struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: opened here, closed once.
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

/// Asked first, as asking the index itself would start a stopped service.
fn running() -> bool {
    // SAFETY: the names end with a NUL, and `Service` closes both handles.
    unsafe {
        let manager = Service(OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_CONNECT,
        ));
        if manager.0.is_null() {
            return false;
        }
        let name = windows_sys::w!("WSearch");
        let service = Service(OpenServiceW(manager.0, name, SERVICE_QUERY_STATUS));
        let mut status: SERVICE_STATUS = std::mem::zeroed();
        !service.0.is_null()
            && QueryServiceStatus(service.0, &mut status) != 0
            && status.dwCurrentState == SERVICE_RUNNING
    }
}

/// The index of everyone's files. The apartment outlives it.
struct Catalog(ISearchCatalogManager, #[allow(dead_code)] Option<Apartment>);

fn catalog() -> io::Result<Catalog> {
    if !running() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Windows Search is turned off",
        ));
    }
    let apartment = own_apartment();
    // SAFETY: COM is there for this thread, and the name ends with a NUL.
    let catalog = unsafe {
        let manager: ISearchManager =
            CoCreateInstance(&CSearchManager, None, CLSCTX_LOCAL_SERVER).map_err(failed)?;
        manager.GetCatalog(w!("SystemIndex")).map_err(failed)?
    };
    Ok(Catalog(catalog, apartment))
}

pub fn state() -> State {
    let Ok(catalog) = catalog() else {
        return State::Off;
    };
    let mut status = CatalogStatus::default();
    let mut reason = CatalogPausedReason::default();
    let [mut changed, mut told, mut urgent] = [0; 3];
    // SAFETY: every output is writable.
    unsafe {
        if (catalog.0.GetCatalogStatus(&mut status, &mut reason)).is_err() {
            return State::Off;
        }
        let _ = (catalog.0).NumberOfItemsToIndex(&mut changed, &mut told, &mut urgent);
    }
    let waiting: u64 = [changed, told, urgent]
        .into_iter()
        .map(|count| u64::try_from(count).unwrap_or(0))
        .sum();
    match status {
        CATALOG_STATUS_SHUTTING_DOWN => State::Off,
        CATALOG_STATUS_PAUSED => State::Paused,
        CATALOG_STATUS_FULL_CRAWL | CATALOG_STATUS_RECOVERING => State::Building(waiting),
        _ if waiting > MANY => State::Building(waiting),
        _ => State::Ready,
    }
}

/// More items waiting than everyday changes leave.
const MANY: u64 = 1_000;

/// Whether the folder at `path` is among those the index covers. Folders below it may still be
/// left out, as AppData is.
pub fn covers(path: &Path) -> io::Result<bool> {
    let catalog = catalog()?;
    let mut address = OsString::from("file:///");
    address.push(ordinary(path)?);
    if !address.as_encoded_bytes().ends_with(b"\\") {
        address.push("\\");
    }
    let address = wide(&address);
    // SAFETY: a live interface, and the address ends with a NUL.
    unsafe {
        let scope = catalog.0.GetCrawlScopeManager().map_err(failed)?;
        let included = scope.IncludedInCrawlScope(PCWSTR(address.as_ptr()));
        Ok(included.map_err(failed)?.as_bool())
    }
}

/// `path` on a drive, without `\\?\`.
fn ordinary(path: &Path) -> io::Result<PathBuf> {
    let path = crate::shell_recycle::drive_path(path)?;
    match path.as_os_str().as_encoded_bytes() {
        [_, b':', ..] => Ok(path),
        _ => Err(io::Error::other("The index is only asked about drives")),
    }
}

/// The start of a query for what is below `folder`, to which conditions are added with `AND`.
pub fn below(folder: &Path) -> io::Result<String> {
    let folder = ordinary(folder)?;
    let folder = folder.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The index can't look in a folder whose name isn't text",
        )
    })?;
    Ok(format!(
        "SELECT System.ItemUrl FROM SystemIndex WHERE SCOPE='file:{}'",
        folder.replace('\\', "/").replace('\'', "''")
    ))
}

/// One row's address, as the provider writes it.
#[repr(C)]
struct Row {
    status: u32,
    /// In bytes.
    length: usize,
    text: [u16; LONGEST],
}

/// Run `query`, which starts as [`below`] makes it, and send the paths it finds in batches. It
/// ends early once `cancel` is set.
pub fn find(
    query: &str,
    cancel: &AtomicBool,
    found: &mut dyn FnMut(Vec<PathBuf>),
) -> io::Result<()> {
    if !running() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Windows Search is turned off",
        ));
    }
    let _apartment = own_apartment();
    let query = wide(query.as_ref());
    // SAFETY: COM is there for this thread, the query ends with a NUL, and all interfaces are
    // dropped before the apartment.
    let rows: IRowset = unsafe {
        let source: IDBInitialize =
            CoCreateInstance(&PROVIDER, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
        source.Initialize().map_err(failed)?;
        let session: IDBCreateSession = source.cast().map_err(failed)?;
        let commands: IDBCreateCommand = session
            .CreateSession(None, &IDBCreateCommand::IID)
            .and_then(|session| session.cast())
            .map_err(failed)?;
        let command: ICommandText = commands
            .CreateCommand(None, &ICommandText::IID)
            .and_then(|command| command.cast())
            .map_err(failed)?;
        command
            .SetCommandText(&SQL, PCWSTR(query.as_ptr()))
            .map_err(failed)?;
        let mut rows = None;
        command
            .Execute(None, &IRowset::IID, None, None, Some(&mut rows))
            .map_err(failed)?;
        let rows = rows.ok_or_else(|| io::Error::other("The index gave no answer"))?;
        rows.cast().map_err(failed)?
    };
    let accessor: IAccessor = rows.cast().map_err(failed)?;
    let binding = DBBINDING {
        iOrdinal: 1,
        obValue: offset_of!(Row, text),
        obLength: offset_of!(Row, length),
        obStatus: offset_of!(Row, status),
        dwPart: (DBPART_VALUE.0 | DBPART_LENGTH.0 | DBPART_STATUS.0) as u32,
        dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
        cbMaxLen: LONGEST * 2,
        wType: DBTYPE_WSTR.0 as u16,
        ..Default::default()
    };
    let mut address = HACCESSOR::default();
    // SAFETY: one binding, which describes `Row`.
    unsafe {
        accessor.CreateAccessor(
            DBACCESSOR_ROWDATA.0 as u32,
            1,
            &binding,
            size_of::<Row>(),
            &mut address,
            None,
        )
    }
    .map_err(failed)?;
    let result = read(&rows, address, cancel, found);
    // SAFETY: made above, released once.
    let _ = unsafe { accessor.ReleaseAccessor(address, None) };
    result
}

fn read(
    rows: &IRowset,
    address: HACCESSOR,
    cancel: &AtomicBool,
    found: &mut dyn FnMut(Vec<PathBuf>),
) -> io::Result<()> {
    // On the heap: it is large.
    let mut row: Box<Row> = {
        let layout = std::alloc::Layout::new::<Row>();
        // SAFETY: the layout isn't empty, zeros are a valid `Row`, and the box frees it with the
        // same layout.
        unsafe {
            let memory = std::alloc::alloc_zeroed(layout);
            if memory.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(memory.cast())
        }
    };
    while !cancel.load(Ordering::Relaxed) {
        let mut handles = [0_usize; ROWS];
        let mut count = 0;
        // One pointer to room for all of the handles; the binding asks for a slice of pointers,
        // of which the provider reads the first.
        let mut place = [std::ptr::null_mut(); ROWS];
        place[0] = handles.as_mut_ptr();
        // SAFETY: the provider writes up to `ROWS` handles there, as it says in `count`.
        unsafe { rows.GetNextRows(0, 0, &mut count, &mut place) }.map_err(failed)?;
        if count == 0 {
            return Ok(());
        }
        let count = count.min(ROWS);
        let mut paths = Vec::with_capacity(count);
        for handle in &handles[..count] {
            // SAFETY: a live row, and `row` is what the accessor describes.
            let read = unsafe { rows.GetData(*handle, address, (&raw mut *row).cast::<c_void>()) };
            if read.is_ok() && row.status == DBSTATUS_S_OK.0 as u32 {
                let length = (row.length / 2).min(LONGEST);
                paths.extend(path(&row.text[..length]));
            }
        }
        // SAFETY: the rows fetched above, released once.
        let released = unsafe {
            rows.ReleaseRows(
                count,
                handles.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        found(paths);
        released.map_err(failed)?;
    }
    Ok(())
}

/// `file:C:/a folder/file.txt` as a path. None: something else, as a message.
fn path(address: &[u16]) -> Option<PathBuf> {
    let start: Vec<u16> = "file:".encode_utf16().collect();
    let path: Vec<u16> = (address.strip_prefix(start.as_slice())?.iter())
        .map(|&unit| {
            if unit == u16::from(b'/') {
                u16::from(b'\\')
            } else {
                unit
            }
        })
        .collect();
    (path.get(1) == Some(&u16::from(b':'))).then(|| OsString::from_wide(&path).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn addresses_and_queries() {
        let wide = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        assert_eq!(
            path(&wide("file:C:/a b/100% ü.txt")),
            Some(r"C:\a b\100% ü.txt".into())
        );
        assert_eq!(path(&wide("file://server/share/a")), None);
        assert_eq!(path(&wide("mapi://a")), None);
        assert_eq!(
            below(Path::new(r"\\?\C:\Ann's files")).unwrap(),
            "SELECT System.ItemUrl FROM SystemIndex WHERE SCOPE='file:C:/Ann''s files'"
        );
        assert!(below(Path::new(r"\\server\share\a")).is_err());
        println!("the index here is {:?}", state());
    }

    /// Windows Search has to run, and to cover the home folder.
    #[test]
    #[ignore = "writes in the home folder and needs Windows Search"]
    fn the_index_finds_new_files() {
        println!("{:?}", state());
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(covers(&home).unwrap());
        assert!(!covers(Path::new(r"C:\Windows\System32")).unwrap());
        let folder = tempfile::Builder::new()
            .prefix("xx index's ")
            .tempdir_in(&home)
            .unwrap();
        let mut made: Vec<PathBuf> = (0..150)
            .map(|n| folder.path().join(format!("my zebra {n} ü.txt")))
            .collect();
        for file in &made {
            std::fs::write(file, "quagga").unwrap();
        }
        made.sort();
        let run = Instant::now();
        let query = below(folder.path()).unwrap();
        for wanted in [
            "System.FileName LIKE '%ebra%'",
            "CONTAINS(System.Search.Contents, '\"quag*\"')",
        ] {
            let query = format!("{query} AND {wanted}");
            loop {
                let mut found = Vec::new();
                let asked = Instant::now();
                find(&query, &AtomicBool::new(false), &mut |paths| {
                    found.extend(paths)
                })
                .unwrap();
                found.sort();
                if found == made {
                    println!(
                        "{wanted}: after {:?}, asked for {:?}",
                        run.elapsed(),
                        asked.elapsed()
                    );
                    break;
                }
                assert!(
                    run.elapsed() < Duration::from_secs(300),
                    "{} of them, {:?}, {:?}",
                    found.len(),
                    found.first(),
                    state()
                );
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}
