//! Moments when network shares may have dropped (share backlog N9, MAC-N3): the machine resumed
//! from sleep or the network came back. Shells then check their shares and reload in place.
//!
//! Linux: logind's `PrepareForSleep(false)` and NetworkManager's `StateChanged` to connected.
//! Mac: `NSWorkspaceDidWakeNotification`, and an IPv4 address arriving on an `en` interface
//! (Wi-Fi or Ethernet joined a network), as the kernel's routing socket reports it.
//! Windows: its resume notification, or an IPv4 or usable IPv6 address arriving.

#[cfg(target_os = "linux")]
use zbus::blocking::{Connection, MessageIterator};
#[cfg(target_os = "linux")]
use zbus::message::Type;
#[cfg(target_os = "linux")]
use zbus::{MatchRule, Message};

#[cfg(target_os = "macos")]
pub use macos::{new_ipv4_address, watch};

#[cfg(target_os = "linux")]
const LOGIND: &str = "org.freedesktop.login1.Manager";
#[cfg(target_os = "linux")]
const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
/// `NM_STATE_CONNECTED_GLOBAL`.
#[cfg(target_os = "linux")]
const CONNECTED: u32 = 70;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Resumed,
    Online,
}

/// `on_wake` runs on threads of Windows' own.
#[cfg(windows)]
pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> std::io::Result<()> {
    xx_winapi::wake::watch(move |wake| {
        on_wake(match wake {
            xx_winapi::wake::Wake::Resumed => Wake::Resumed,
            xx_winapi::wake::Wake::Online => Wake::Online,
        });
    })
}

#[cfg(target_os = "linux")]
/// Watch the system bus; `on_wake` runs on listener threads. Errors if the system bus or the
/// match rules aren't available; a missing logind or NetworkManager just never signals.
pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> zbus::Result<()> {
    watch_on(&Connection::system()?, on_wake)
}

#[cfg(target_os = "linux")]
pub fn watch_on(
    conn: &Connection,
    on_wake: impl Fn(Wake) + Send + Sync + 'static,
) -> zbus::Result<()> {
    let on_wake = std::sync::Arc::new(on_wake);
    for (interface, member) in [
        (LOGIND, "PrepareForSleep"),
        (NETWORK_MANAGER, "StateChanged"),
    ] {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(interface)?
            .member(member)?
            .build();
        let messages = MessageIterator::for_match_rule(rule, conn, Some(16))?;
        let on_wake = on_wake.clone();
        std::thread::Builder::new()
            .name(format!("xxplorer-wake-{member}"))
            .spawn(move || {
                for message in messages.flatten() {
                    if let Some(wake) = wake_for(&message) {
                        on_wake(wake);
                    }
                }
            })?;
    }
    Ok(())
}

/// What a signal means for shares, if anything.
#[cfg(target_os = "linux")]
pub fn wake_for(message: &Message) -> Option<Wake> {
    let header = message.header();
    let interface = header.interface()?.as_str();
    match (interface, header.member()?.as_str()) {
        (LOGIND, "PrepareForSleep") => {
            let going_to_sleep: bool = message.body().deserialize().ok()?;
            (!going_to_sleep).then_some(Wake::Resumed)
        }
        (NETWORK_MANAGER, "StateChanged") => {
            let state: u32 = message.body().deserialize().ok()?;
            (state == CONNECTED).then_some(Wake::Online)
        }
        _ => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn signal<B>(interface: &str, member: &str, body: &B) -> Message
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        Message::signal("/org/example", interface, member)
            .unwrap()
            .build(body)
            .unwrap()
    }

    #[test]
    fn resume_and_reconnection_wake_shares() {
        let resumed = signal(LOGIND, "PrepareForSleep", &false);
        assert_eq!(wake_for(&resumed), Some(Wake::Resumed));
        let sleeping = signal(LOGIND, "PrepareForSleep", &true);
        assert_eq!(wake_for(&sleeping), None);
        let online = signal(NETWORK_MANAGER, "StateChanged", &CONNECTED);
        assert_eq!(wake_for(&online), Some(Wake::Online));
        let connecting = signal(NETWORK_MANAGER, "StateChanged", &40u32);
        assert_eq!(wake_for(&connecting), None);
        assert_eq!(
            wake_for(&signal("org.example", "StateChanged", &CONNECTED)),
            None
        );
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
    use objc2_foundation::NSNotification;

    use super::Wake;

    /// `rt_msghdr` address bits, in the order the addresses follow the header (`net/route.h`).
    const RTA_IFA: i32 = 0x20;
    const RTAX_MAX: u32 = 8;

    /// Watch for resume and for the network coming back; `on_wake` runs on the main thread
    /// (resume) or a listener thread (network).
    pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> std::io::Result<()> {
        let on_wake = Arc::new(on_wake);
        // SAFETY: a routing socket takes no address; the descriptor is owned from here.
        let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: just opened above and not used elsewhere.
        let socket = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        let network = on_wake.clone();
        std::thread::Builder::new()
            .name("xxplorer-wake-network".into())
            .spawn(move || {
                use std::io::Read;
                let mut socket = socket;
                let mut buffer = vec![0u8; 8192];
                while let Ok(read) = socket.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    if let Some(index) = new_ipv4_address(&buffer[..read])
                        && interface_name(index).is_some_and(|name| name.starts_with("en"))
                    {
                        network(Wake::Online);
                    }
                }
            })?;
        let block = RcBlock::new(move |_: NonNull<NSNotification>| on_wake(Wake::Resumed));
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: no object filter, and the block only sends on: any thread may run it.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                None,
                &block,
            )
        };
        // Watched for as long as the app runs.
        std::mem::forget(observer);
        Ok(())
    }

    fn interface_name(index: u16) -> Option<String> {
        let mut name = [0 as libc::c_char; libc::IF_NAMESIZE];
        // SAFETY: the buffer holds IF_NAMESIZE bytes, as if_indextoname needs.
        let found = unsafe { libc::if_indextoname(u32::from(index), name.as_mut_ptr()) };
        if found.is_null() {
            return None;
        }
        // SAFETY: if_indextoname wrote a NUL-terminated name into the buffer.
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        Some(name.to_string_lossy().into_owned())
    }

    /// The interface index, if `message` is a routing message saying an IPv4 address was added.
    pub fn new_ipv4_address(message: &[u8]) -> Option<u16> {
        let header = std::mem::size_of::<libc::ifa_msghdr>();
        if message.len() < header
            || i32::from(message[2]) != libc::RTM_VERSION
            || i32::from(message[3]) != libc::RTM_NEWADDR
        {
            return None;
        }
        let length = usize::from(u16::from_ne_bytes([message[0], message[1]])).min(message.len());
        let addrs = i32::from_ne_bytes(message[4..8].try_into().ok()?);
        let index = u16::from_ne_bytes(message[12..14].try_into().ok()?);
        // The addresses present follow the header in bit order, each padded to 4 bytes.
        let mut at = header;
        for bit in 0..RTAX_MAX {
            let flag = 1 << bit;
            if addrs & flag == 0 {
                continue;
            }
            let len = usize::from(*message.get(at)?);
            if flag == RTA_IFA {
                let family = *message.get(at + 1)?;
                return (i32::from(family) == libc::AF_INET).then_some(index);
            }
            at += if len == 0 { 4 } else { 1 + ((len - 1) | 3) };
            if at > length {
                return None;
            }
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A routing message: header, then sockaddrs of the given families and lengths.
        fn message(kind: i32, addrs: i32, index: u16, sockaddrs: &[(u8, u8)]) -> Vec<u8> {
            let mut bytes = vec![0u8; std::mem::size_of::<libc::ifa_msghdr>()];
            bytes[2] = libc::RTM_VERSION as u8;
            bytes[3] = kind as u8;
            bytes[4..8].copy_from_slice(&addrs.to_ne_bytes());
            bytes[12..14].copy_from_slice(&index.to_ne_bytes());
            for &(len, family) in sockaddrs {
                let mut sockaddr = vec![0u8; usize::from(len).max(1).next_multiple_of(4)];
                sockaddr[0] = len;
                if sockaddr.len() > 1 {
                    sockaddr[1] = family;
                }
                bytes.extend(sockaddr);
            }
            let total = bytes.len() as u16;
            bytes[0..2].copy_from_slice(&total.to_ne_bytes());
            bytes
        }

        #[test]
        fn an_ipv4_address_arriving_is_the_network_coming_back() {
            let inet = libc::AF_INET as u8;
            let inet6 = libc::AF_INET6 as u8;
            let link = libc::AF_LINK as u8;
            // Netmask, interface (link-level), address: the usual RTM_NEWADDR.
            let added = message(
                libc::RTM_NEWADDR,
                0x4 | 0x10 | 0x20,
                7,
                &[(8, inet), (20, link), (16, inet)],
            );
            assert_eq!(new_ipv4_address(&added), Some(7));
            let six = message(
                libc::RTM_NEWADDR,
                0x4 | 0x10 | 0x20,
                7,
                &[(28, inet6), (20, link), (28, inet6)],
            );
            assert_eq!(
                new_ipv4_address(&six),
                None,
                "IPv6 addresses come and go on their own"
            );
            let gone = message(libc::RTM_DELADDR, 0x20, 7, &[(16, inet)]);
            assert_eq!(new_ipv4_address(&gone), None);
            // A zero-length sockaddr still takes four bytes.
            let empty_mask = message(libc::RTM_NEWADDR, 0x4 | 0x20, 3, &[(0, 0), (16, inet)]);
            assert_eq!(new_ipv4_address(&empty_mask), Some(3));
            assert_eq!(new_ipv4_address(&added[..10]), None, "too short");
            let mut truncated = added.clone();
            truncated.truncate(truncated.len() - 16);
            assert_eq!(new_ipv4_address(&truncated), None);
        }

        /// A resume, simulated: the wake notification posted where macOS posts it.
        #[test]
        fn a_wake_notification_wakes_shares() {
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = std::sync::Mutex::new(tx);
            watch(move |wake| {
                let _ = tx.lock().unwrap().send(wake);
            })
            .unwrap();
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            // SAFETY: a notification name and no object, as macOS posts it.
            unsafe {
                center.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
            }
            // A network change may arrive too; the resume must.
            while rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap() != Wake::Resumed {}
        }
    }
}
