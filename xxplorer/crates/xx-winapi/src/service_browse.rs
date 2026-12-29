//! What computers nearby announce through DNS-SD (`_sftp-ssh._tcp.local`), as Windows' own DNS
//! service hears it. That service does the talking, so no port of this program is open and the
//! firewall has nothing to ask.

use std::ffi::c_void;
use std::io;
use std::net::Ipv4Addr;

use windows_sys::Win32::Foundation::DNS_REQUEST_PENDING;
use windows_sys::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST,
    DNS_SERVICE_BROWSE_REQUEST_0, DNS_SERVICE_CANCEL, DNS_TYPE_A, DNS_TYPE_PTR, DNS_TYPE_SRV,
    DNS_TYPE_TEXT, DnsFree, DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel,
};

/// One line of an announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// Whose it is: `_sftp-ssh._tcp.local`, `FREYA._sftp-ssh._tcp.local` or `freya.local`.
    pub name: String,
    /// For how many seconds it holds. 0 takes it back.
    pub seconds: u32,
    pub data: Data,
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
                seconds: one.dwTtl,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::NetworkManagement::Dns::*;

    unsafe extern "system" fn done(status: u32, context: *const c_void, _: *const DNS_SERVICE_INSTANCE) {
        let tx = unsafe { &*context.cast::<mpsc::Sender<u32>>() };
        let _ = tx.send(status);
    }

    #[test]
    fn probe() {
        let start = Instant::now();
        let show = move |what: &str, answer: io::Result<Vec<Record>>| println!("{:>6} ms {what} {answer:#?}", start.elapsed().as_millis());
        let first = browse("_sftp-ssh._tcp", move |a| show("sftp", a)).unwrap();
        let _smb = browse("_smb._tcp", move |a| show("smb", a)).unwrap();
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (tx, rx) = mpsc::channel::<u32>();
        let tx: &'static _ = Box::leak(Box::new(tx));
        let (name, host) = (wide("Sam's gr\u{fc}n v1.2._sftp-ssh._tcp.local"), wide("xx-test.local"));
        let ip = u32::from_ne_bytes([10, 1, 2, 3]);
        let (k, v) = (wide("path"), wide("/srv"));
        let (ks, vs) = ([k.as_ptr()], [v.as_ptr()]);
        let instance = unsafe { DnsServiceConstructInstance(name.as_ptr(), host.as_ptr(), &ip, std::ptr::null(), 2222, 0, 0, 1, ks.as_ptr(), vs.as_ptr()) };
        assert!(!instance.is_null());
        let request = DNS_SERVICE_REGISTER_REQUEST { Version: 1, pServiceInstance: instance, pRegisterCompletionCallback: Some(done), pQueryContext: (tx as *const mpsc::Sender<u32>).cast_mut().cast(), ..Default::default() };
        println!("register {}", unsafe { DnsServiceRegister(&request, std::ptr::null_mut()) });
        println!("registered {:?} at {:?}", rx.recv_timeout(Duration::from_secs(20)), start.elapsed());
        std::thread::sleep(Duration::from_secs(8));
        println!("---- second search at {:?}", start.elapsed());
        let second = browse("_sftp-ssh._tcp", move |a| show("sftp2", a)).unwrap();
        std::thread::sleep(Duration::from_secs(4));
        use std::net::ToSocketAddrs;
        println!("lookup {:?}", ("xx-test.local", 22).to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
        println!("deregister {} at {:?}", unsafe { DnsServiceDeRegister(&request, std::ptr::null_mut()) }, start.elapsed());
        println!("gone {:?}", rx.recv_timeout(Duration::from_secs(20)));
        std::thread::sleep(Duration::from_secs(5));
        println!("---- stop at {:?}", start.elapsed());
        drop((first, second));
        // From here the packets of another machine, sent by the script.
        std::thread::sleep(Duration::from_secs(2));
        let _third = browse("_sftp-ssh._tcp", move |a| show("sftp3", a)).unwrap();
        std::thread::sleep(Duration::from_secs(40));
    }
}
