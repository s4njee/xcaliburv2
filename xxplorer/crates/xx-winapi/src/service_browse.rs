//! What computers nearby announce through DNS-SD (`_sftp-ssh._tcp.local`), as Windows' own DNS
//! service hears it. That service does the talking, so no port of this program is open and the
//! firewall has nothing to ask.

use std::ffi::c_void;
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{DNS_REQUEST_PENDING, HANDLE};
use windows_sys::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST,
    DNS_SERVICE_BROWSE_REQUEST_0, DNS_SERVICE_CANCEL, DNS_TYPE_A, DNS_TYPE_PTR, DNS_TYPE_SRV,
    DNS_TYPE_TEXT, DnsFree, DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, MibParameterNotification,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW, GetTickCount64,
};

/// One line of an announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Whose it is: `_sftp-ssh._tcp.local`, `FREYA._sftp-ssh._tcp.local` or `freya.local`.
    pub name: String,
    pub holds: Holds,
    pub data: Data,
}

/// How long a line holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    For(Duration),
    /// It is taken back.
    Gone,
    /// It may have been taken back. Only another search tells.
    PerhapsGone,
}

/// What mDNS recommends, and the longest that is believed.
const LONGEST: u64 = 4500;

impl Holds {
    /// `seconds` is what Windows says, `uptime` how many seconds it has been running. When one
    /// packet announces several services, Windows adds the uptime to the time of all but one (seen
    /// on Windows Server 2025), so that 0 arrives as the uptime.
    fn new(seconds: u32, uptime: u64) -> Self {
        let seconds = u64::from(seconds);
        if seconds == 0 {
            Self::Gone
        } else if seconds.abs_diff(uptime) <= 2 {
            Self::PerhapsGone
        } else {
            Self::For(Duration::from_secs(seconds.min(LONGEST)))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Data {
    /// The service: `FREYA._sftp-ssh._tcp.local`.
    Service(String),
    /// Where the service is.
    At { host: String, port: u16 },
    /// Its `key=value` lines.
    Text(Vec<String>),
    /// The address of a host.
    Address(Ipv4Addr),
}

type Reply = Box<dyn Fn(io::Result<Vec<Record>>) + Send + Sync>;

/// A search. It goes on until this is dropped.
pub struct Browse {
    cancel: DNS_SERVICE_CANCEL,
}

// SAFETY: the handle isn't tied to a thread.
unsafe impl Send for Browse {}

/// Call `reply` with each announcement of `kind` (`_sftp-ssh._tcp`), from threads of Windows, and
/// with an error once the search has failed.
pub fn browse(
    kind: &str,
    reply: impl Fn(io::Result<Vec<Record>>) + Send + Sync + 'static,
) -> io::Result<Browse> {
    let name: Vec<u16> = format!("{kind}.local").encode_utf16().chain([0]).collect();
    let reply: Reply = Box::new(reply);
    // Windows may still answer while a search is being stopped, and doesn't say which answer is the
    // last. So this is never freed: some bytes for each search.
    let context: &'static Reply = Box::leak(Box::new(reply));
    let request = DNS_SERVICE_BROWSE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        InterfaceIndex: 0,
        QueryName: name.as_ptr(),
        Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 {
            pBrowseCallback: Some(answered),
        },
        pQueryContext: (context as *const Reply).cast_mut().cast(),
    };
    let mut cancel = DNS_SERVICE_CANCEL::default();
    // SAFETY: Windows copies the request; the context lives on.
    let status = unsafe { DnsServiceBrowse(&request, &mut cancel) };
    if status != DNS_REQUEST_PENDING {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(Browse { cancel })
}

impl Drop for Browse {
    fn drop(&mut self) {
        // SAFETY: the handle of a search that was started.
        unsafe { DnsServiceBrowseCancel(&self.cancel) };
    }
}

unsafe extern "system" fn answered(
    status: u32,
    context: *const c_void,
    records: *const DNS_RECORDW,
) {
    // SAFETY: the reply that `browse` leaked.
    let reply = unsafe { &*context.cast::<Reply>() };
    let answer = if status == 0 {
        // SAFETY: the list Windows gave, until it is freed below.
        Ok(unsafe { read(records) })
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    };
    if !records.is_null() {
        // SAFETY: the list belongs to this callback.
        unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
    }
    reply(answer);
}

/// # Safety
/// `record` is null or the first of a list from Windows.
unsafe fn read(mut record: *const DNS_RECORDW) -> Vec<Record> {
    let mut records = Vec::new();
    // SAFETY: only reads a clock.
    let uptime = unsafe { GetTickCount64() } / 1000;
    while !record.is_null() {
        // SAFETY: a record of the list; the type says which part of the union is there.
        let one = unsafe { &*record };
        let data = unsafe {
            match one.wType {
                DNS_TYPE_PTR => Some(Data::Service(text(one.Data.PTR.pNameHost))),
                DNS_TYPE_SRV => Some(Data::At {
                    host: text(one.Data.SRV.pNameTarget),
                    port: one.Data.SRV.wPort,
                }),
                DNS_TYPE_TEXT => {
                    let lines = (&raw const one.Data.TXT.pStringArray).cast::<*mut u16>();
                    let count = one.Data.TXT.dwStringCount as usize;
                    Some(Data::Text(
                        (0..count).map(|i| text(*lines.add(i))).collect(),
                    ))
                }
                DNS_TYPE_A => Some(Data::Address(Ipv4Addr::from(
                    one.Data.A.IpAddress.to_ne_bytes(),
                ))),
                _ => None,
            }
        };
        if let Some(data) = data {
            records.push(Record {
                // SAFETY: a text of Windows.
                name: unsafe { text(one.pName) },
                holds: Holds::new(one.dwTtl, uptime),
                data,
            });
        }
        record = one.pNext;
    }
    records
}

/// # Safety
/// `at` is null or a text that ends with 0.
unsafe fn text(at: *const u16) -> String {
    if at.is_null() {
        return String::new();
    }
    // SAFETY: as above.
    unsafe {
        let length = (0..).take_while(|&i| *at.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(at, length))
    }
}

/// Call `changed` whenever this computer gets or loses an address, for as long as the program runs.
pub fn when_addresses_change(changed: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
    type Changed = Box<dyn Fn() + Send + Sync>;
    unsafe extern "system" fn told(
        changed: *const c_void,
        _: *const MIB_UNICASTIPADDRESS_ROW,
        what: MIB_NOTIFICATION_TYPE,
    ) {
        // A lease that was only renewed is a changed parameter.
        if what != MibParameterNotification {
            // SAFETY: leaked below.
            unsafe { (*changed.cast::<Changed>())() };
        }
    }
    let changed: Changed = Box::new(changed);
    let changed: &'static Changed = Box::leak(Box::new(changed));
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: the callback's context lives on, and so does the notification.
    let error = unsafe {
        NotifyUnicastIpAddressChange(
            AF_UNSPEC,
            Some(told),
            (changed as *const Changed).cast(),
            false,
            &mut handle,
        )
    };
    match error {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// This computer's name, without its domain.
pub fn computer_name() -> Option<String> {
    let mut name = [0u16; 256];
    let mut length = name.len() as u32;
    // SAFETY: a buffer and its length.
    let ok = unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            name.as_mut_ptr(),
            &mut length,
        )
    };
    (ok != 0 && length > 0).then(|| String::from_utf16_lossy(&name[..length as usize]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_with_the_uptime_in_it_is_doubted() {
        let seconds = |seconds| Holds::For(Duration::from_secs(seconds));
        assert_eq!(Holds::new(0, 829), Holds::Gone);
        assert_eq!(Holds::new(829, 829), Holds::PerhapsGone);
        assert_eq!(Holds::new(828, 829), Holds::PerhapsGone);
        assert_eq!(Holds::new(120, 829), seconds(120));
        assert_eq!(Holds::new(4500 + 829, 829), seconds(4500));
        assert_eq!(Holds::new(120 + 900_000, 900_000), seconds(4500));
    }

    use windows_sys::Win32::NetworkManagement::Dns::*;

    struct Raw {
        handle: Box<MDNS_QUERY_HANDLE>,
        _name: Vec<u16>,
        _request: Box<MDNS_QUERY_REQUEST>,
    }
    unsafe extern "system" fn heard(context: *const c_void, _: *mut MDNS_QUERY_HANDLE, results: *mut DNS_QUERY_RESULT) {
        let tx = unsafe { &*context.cast::<std::sync::mpsc::Sender<(usize, i32, Vec<Record>)>>() };
        let results = unsafe { &*results };
        let records = results.pQueryRecords.cast::<DNS_RECORDW>();
        let list = unsafe { read(records) };
        if !records.is_null() && std::env::var_os("XX_FREE").is_some() {
            unsafe { DnsFree(records.cast(), DnsFreeRecordList) };
        }
        let _ = tx.send((context as usize, results.QueryStatus, list));
    }
    const KINDS: [&str; 6] = ["_smb._tcp", "_nfs._tcp", "_sftp-ssh._tcp", "_xs._tcp", "_xs._udp", "_device-info._tcp"];
    fn queries(tx: &'static std::sync::mpsc::Sender<(usize, i32, Vec<Record>)>) -> Vec<Raw> {
        KINDS.iter().map(|kind| {
            let name: Vec<u16> = format!("{kind}.local").encode_utf16().chain([0]).collect();
            let mut request = Box::new(MDNS_QUERY_REQUEST::default());
            request.Version = DNS_QUERY_REQUEST_VERSION1;
            request.Query = name.as_ptr();
            request.QueryType = DNS_TYPE_PTR;
            request.QueryOptions = DNS_QUERY_STANDARD as u64;
            request.pQueryCallback = Some(heard);
            request.pQueryContext = (tx as *const std::sync::mpsc::Sender<(usize, i32, Vec<Record>)>).cast_mut().cast();
            let mut handle = Box::new(MDNS_QUERY_HANDLE::default());
            let status = unsafe { DnsStartMulticastQuery(&*request, &mut *handle) };
            assert!(status == 0 || status == DNS_REQUEST_PENDING, "{status}");
            Raw { handle, _name: name, _request: request }
        }).collect()
    }
    fn announcer(name: &str) -> std::process::Child {
        std::process::Command::new("python").args(["xxplorer/scripts/announce-computer.py", name]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap()
    }
    fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    #[test]
    fn raw_browse() {
        for round in 0..3 {
            let mut s: Vec<Browse> = KINDS.iter().map(|k| browse(k, |_| {}).unwrap()).collect();
            let mut other = announcer("Raw");
            wait(3000);
            drop(other.stdin.take());
            wait(2200);
            println!("round {round}: stopping");
            s.clear();
            println!("round {round}: stopped");
            let _ = other.wait();
        }
    }
    #[test]
    fn raw_query() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx: &'static _ = Box::leak(Box::new(tx));
        for round in 0..3 {
            let mut s = queries(tx);
            let mut other = announcer("Raw");
            wait(3000);
            println!("---- bye");
            drop(other.stdin.take());
            wait(2200);
            println!("round {round}: stopping");
            for one in &mut s { println!("stop {}", unsafe { DnsStopMulticastQuery(&mut *one.handle) }); }
            drop(s);
            println!("round {round}: stopped");
            let _ = other.wait();
            let all: Vec<_> = rx.try_iter().collect();
            println!("{} answers", all.len());
            for one in all.iter().take(4).chain(all.iter().rev().take(6)) { println!("{one:?}"); }
        }
    }
}
