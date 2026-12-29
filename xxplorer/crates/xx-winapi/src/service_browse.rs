//! What computers nearby announce through DNS-SD (`_sftp-ssh._tcp.local`), as Windows' own DNS
//! service hears it. That service does the talking, so no port of this program is open and the
//! firewall has nothing to ask.

use std::ffi::c_void;
use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{DNS_REQUEST_PENDING, HANDLE};
use windows_sys::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST_VERSION1, DNS_QUERY_RESULT, DNS_QUERY_STANDARD, DNS_RECORDW, DNS_TYPE_A,
    DNS_TYPE_PTR, DNS_TYPE_SRV, DNS_TYPE_TEXT, DnsFree, DnsFreeRecordList, DnsStartMulticastQuery,
    DnsStopMulticastQuery, MDNS_QUERY_HANDLE, MDNS_QUERY_REQUEST,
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
///
/// `DnsServiceBrowse` would be the newer call for this, but `DnsServiceBrowseCancel` crashed on
/// Windows Server 2025 when a computer had just left: Windows had already freed the search. Here
/// the memory is this program's own.
pub struct Browse {
    handle: *mut MDNS_QUERY_HANDLE,
}

// SAFETY: the handle isn't tied to a thread.
unsafe impl Send for Browse {}

/// Call `reply` with each announcement of `kind` (`_sftp-ssh._tcp`), from threads of Windows, and
/// with an error once the search has failed or was stopped.
pub fn browse(
    kind: &str,
    reply: impl Fn(io::Result<Vec<Record>>) + Send + Sync + 'static,
) -> io::Result<Browse> {
    // Windows may still answer while a search is being stopped, and doesn't say which answer is the
    // last. So what it was given is never freed: under a kilobyte for each search.
    let name: &'static [u16] = format!("{kind}.local")
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>()
        .leak();
    let reply: Reply = Box::new(reply);
    let context: &'static Reply = Box::leak(Box::new(reply));
    let request: &'static MDNS_QUERY_REQUEST = Box::leak(Box::new(MDNS_QUERY_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        Query: name.as_ptr(),
        QueryType: DNS_TYPE_PTR,
        QueryOptions: DNS_QUERY_STANDARD.into(),
        pQueryCallback: Some(answered),
        pQueryContext: (context as *const Reply).cast_mut().cast(),
        ..Default::default()
    }));
    let handle: *mut MDNS_QUERY_HANDLE = Box::leak(Box::default());
    // SAFETY: the request, its name, the context and the handle live on.
    let status = unsafe { DnsStartMulticastQuery(request, handle) };
    if status != 0 && status != DNS_REQUEST_PENDING {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(Browse { handle })
}

impl Drop for Browse {
    fn drop(&mut self) {
        // SAFETY: the handle of a search that was started, stopped only here.
        unsafe { DnsStopMulticastQuery(self.handle) };
    }
}

unsafe extern "system" fn answered(
    context: *const c_void,
    _: *mut MDNS_QUERY_HANDLE,
    result: *mut DNS_QUERY_RESULT,
) {
    // SAFETY: the reply that `browse` leaked, and the result Windows gave for this call.
    let (reply, result) = unsafe { (&*context.cast::<Reply>(), &*result) };
    let records = result.pQueryRecords.cast::<DNS_RECORDW>();
    let answer = if result.QueryStatus == 0 {
        // SAFETY: the list Windows gave, until it is freed below.
        Ok(unsafe { read(records) })
    } else {
        Err(io::Error::from_raw_os_error(result.QueryStatus))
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
}
