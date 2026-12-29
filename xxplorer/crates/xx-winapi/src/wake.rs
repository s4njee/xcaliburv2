//! When the computer has woken, and when it has joined a network.

use std::collections::HashSet;
use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;
use std::sync::Mutex;

use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIpInterfaceEntry, GetIpInterfaceTable, GetUnicastIpAddressEntry,
    MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
    MibAddInstance as MIB_ADD_INSTANCE, MibDeleteInstance as MIB_DELETE_INSTANCE,
    MibParameterNotification as MIB_PARAMETER_NOTIFICATION, NotifyIpInterfaceChange,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::{
    ADDRESS_FAMILY, AF_INET, AF_INET6, AF_UNSPEC, IpDadStatePreferred,
};
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wake {
    Resumed,
    /// An interface connected or an address became available.
    Online,
}

type Told = Box<dyn Fn(Wake) + Send + Sync>;
type Interface = (ADDRESS_FAMILY, u64);

struct InterfaceChanges {
    told: &'static Told,
    connected: Mutex<HashSet<Interface>>,
}

/// Call `on_wake` for each, on threads of Windows' own, for as long as the program runs. It must
/// not take long, or panic.
pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> io::Result<()> {
    // Never freed: Windows keeps the address.
    let told: Told = Box::new(on_wake);
    let told: &'static Told = Box::leak(Box::new(told));
    let interfaces = Box::leak(Box::new(InterfaceChanges {
        told,
        connected: Mutex::new(connected_interfaces()),
    }));
    let subscribe: &'static _ = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power),
        Context: std::ptr::from_ref(told).cast_mut().cast(),
    }));
    let (mut sleep, mut network, mut link) = (null_mut(), null_mut(), null_mut());
    // SAFETY: with this flag the recipient is the parameters, which stay, as does the context
    // that the callbacks read. The registrations are kept until the program ends.
    let registered = unsafe {
        [
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                std::ptr::from_ref(subscribe).cast_mut().cast(),
                &mut sleep,
            ),
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address),
                std::ptr::from_ref(told).cast(),
                false,
                &mut network,
            ),
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(interface_changed),
                std::ptr::from_ref(interfaces).cast(),
                false,
                &mut link,
            ),
        ]
    };
    // One of them is better than none.
    if registered.contains(&0) {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(registered[0] as i32))
    }
}

fn connected_interfaces() -> HashSet<Interface> {
    let mut table = null_mut();
    // SAFETY: Windows writes the pointer to its allocated table on success.
    if unsafe { GetIpInterfaceTable(AF_UNSPEC, &mut table) } != 0 || table.is_null() {
        return HashSet::new();
    }
    // SAFETY: the table contains NumEntries rows starting at the aligned trailing array.
    unsafe {
        let first = std::ptr::addr_of!((*table).Table).cast::<MIB_IPINTERFACE_ROW>();
        let rows = std::slice::from_raw_parts(first, (*table).NumEntries as usize);
        let connected = rows
            .iter()
            .filter(|row| row.Connected)
            .map(|row| (row.Family, row.InterfaceLuid.Value))
            .collect();
        FreeMibTable(table.cast());
        connected
    }
}

/// # Safety
/// `context` is what `watch` registered, and `row` is null or valid for the callback.
unsafe extern "system" fn interface_changed(
    context: *const c_void,
    row: *const MIB_IPINTERFACE_ROW,
    what: MIB_NOTIFICATION_TYPE,
) {
    if row.is_null() {
        return;
    }
    // SAFETY: the callback row supplies the key. GetIpInterfaceEntry fills the other fields.
    let (mut current, luid) = unsafe {
        (
            MIB_IPINTERFACE_ROW {
                Family: (*row).Family,
                InterfaceLuid: (*row).InterfaceLuid,
                InterfaceIndex: (*row).InterfaceIndex,
                ..Default::default()
            },
            (*row).InterfaceLuid.Value,
        )
    };
    let connected = match what {
        MIB_DELETE_INSTANCE => false,
        MIB_ADD_INSTANCE | MIB_PARAMETER_NOTIFICATION => {
            // SAFETY: the lookup row is writable and carries Windows' interface key.
            if unsafe { GetIpInterfaceEntry(&mut current) } != 0 {
                return;
            }
            current.Connected
        }
        _ => return,
    };
    // SAFETY: the registration keeps its context alive for this callback.
    let changes = unsafe { &*context.cast::<InterfaceChanges>() };
    if changes.update((current.Family, luid), connected) {
        (changes.told)(Wake::Online);
    }
}

impl InterfaceChanges {
    fn update(&self, interface: Interface, connected: bool) -> bool {
        self.connected.lock().is_ok_and(|mut seen| {
            if connected {
                seen.insert(interface)
            } else {
                seen.remove(&interface);
                false
            }
        })
    }
}

/// # Safety
/// `told` is what `watch` registered.
unsafe extern "system" fn power(told: *const c_void, event: u32, _: *const c_void) -> u32 {
    // Sent for every resume, whoever or whatever woke it.
    if event == PBT_APMRESUMEAUTOMATIC {
        // SAFETY: a `Told` that is never freed, by the caller's promise.
        let told = unsafe { &*told.cast::<Told>() };
        told(Wake::Resumed);
    }
    0
}

/// # Safety
/// `told` is what `watch` registered, and `row` is null or valid for the callback.
unsafe extern "system" fn address(
    told: *const c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    what: MIB_NOTIFICATION_TYPE,
) {
    if row.is_null() {
        return;
    }
    // SAFETY: Windows supplies the address in the callback row. Both variants start with its family.
    let family = unsafe { (*row).Address.si_family };
    if should_recheck(what, family, || {
        // SAFETY: the callback supplies these three fields for the lookup.
        let mut current = unsafe {
            MIB_UNICASTIPADDRESS_ROW {
                Address: (*row).Address,
                InterfaceLuid: (*row).InterfaceLuid,
                InterfaceIndex: (*row).InterfaceIndex,
                ..Default::default()
            }
        };
        // SAFETY: the lookup row is writable and carries Windows' address and interface key.
        let status = unsafe { GetUnicastIpAddressEntry(&mut current) };
        status == 0 && current.DadState == IpDadStatePreferred
    }) {
        // SAFETY: as above.
        let told = unsafe { &*told.cast::<Told>() };
        told(Wake::Online);
    }
}

fn should_recheck(
    what: MIB_NOTIFICATION_TYPE,
    family: ADDRESS_FAMILY,
    ipv6_preferred: impl FnOnce() -> bool,
) -> bool {
    match family {
        AF_INET => what == MIB_ADD_INSTANCE,
        // Duplicate address detection can finish after the add notification. The UI coalesces
        // notifications before probing shares, including when both families become usable.
        AF_INET6 => {
            (what == MIB_ADD_INSTANCE || what == MIB_PARAMETER_NOTIFICATION) && ipv6_preferred()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn reconnect_wakes_even_if_the_interface_kept_its_addresses() {
        let (tx, rx) = channel();
        let told: Told = Box::new(move |wake| tx.send(wake).unwrap());
        let mut row = MIB_IPINTERFACE_ROW {
            Family: AF_INET,
            InterfaceIndex: 1, // Windows loopback interface
            ..Default::default()
        };
        // SAFETY: the writable row identifies the IPv4 loopback interface.
        assert_eq!(unsafe { GetIpInterfaceEntry(&mut row) }, 0);
        // SAFETY: the successful lookup populated the interface LUID.
        let lan = (row.Family, unsafe { row.InterfaceLuid.Value });
        let connected = connected_interfaces();
        assert!(connected.contains(&lan));
        let changes = InterfaceChanges {
            told: Box::leak(Box::new(told)),
            connected: Mutex::new(connected),
        };
        let notify = |what| {
            // SAFETY: the row and context outlive the synchronous call.
            unsafe { interface_changed(std::ptr::from_ref(&changes).cast(), &row, what) };
        };
        notify(MIB_PARAMETER_NOTIFICATION);
        assert!(rx.try_recv().is_err());
        assert!(!changes.update(lan, false));
        notify(MIB_PARAMETER_NOTIFICATION);
        assert_eq!(rx.try_recv(), Ok(Wake::Online));
        notify(MIB_PARAMETER_NOTIFICATION);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_resume_wakes_and_going_to_sleep_does_not() {
        let (tx, rx) = channel();
        let told: Told = Box::new(move |wake| tx.send(wake).unwrap());
        let told = std::ptr::from_ref(&told).cast();
        // PBT_APMSUSPEND, then the resume.
        for event in [4, PBT_APMRESUMEAUTOMATIC] {
            // SAFETY: `told` outlives the calls.
            unsafe { power(told, event, null_mut()) };
        }
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Wake::Resumed]);
    }

    #[test]
    fn ipv4_additions_and_usable_ipv6_recheck_shares() {
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            MibDeleteInstance, MibInitialNotification,
        };

        assert!(should_recheck(MIB_ADD_INSTANCE, AF_INET, || unreachable!()));
        assert!(!should_recheck(
            MIB_PARAMETER_NOTIFICATION,
            AF_INET,
            || unreachable!()
        ));
        assert!(!should_recheck(MIB_ADD_INSTANCE, AF_INET6, || false));
        assert!(should_recheck(MIB_ADD_INSTANCE, AF_INET6, || true));
        assert!(should_recheck(MIB_PARAMETER_NOTIFICATION, AF_INET6, || {
            true
        }));
        assert!(!should_recheck(
            MIB_PARAMETER_NOTIFICATION,
            AF_INET6,
            || { false }
        ));
        assert!(!should_recheck(
            MibDeleteInstance,
            AF_INET6,
            || unreachable!()
        ));
        assert!(!should_recheck(
            MibInitialNotification,
            AF_INET6,
            || unreachable!()
        ));
    }

    /// It gives the computer another address of its own, for a moment.
    #[test]
    #[ignore = "changes the network settings, as an administrator"]
    fn an_address_that_arrives_wakes() {
        let (tx, rx) = channel();
        watch(move |wake| {
            let _ = tx.send(wake);
        })
        .unwrap();
        let netsh = |words: &[&str]| {
            let status = (std::process::Command::new("netsh"))
                .args(["interface", "ipv4"])
                .args(words)
                .status();
            assert!(status.unwrap().success());
        };
        netsh(&["add", "address", "1", "127.77.0.1", "255.0.0.0"]);
        let woke = rx.recv_timeout(Duration::from_secs(20));
        netsh(&["delete", "address", "1", "127.77.0.1"]);
        assert_eq!(woke, Ok(Wake::Online));
    }

    #[test]
    #[ignore = "adds a temporary IPv6 address on the test runner as an administrator"]
    fn an_ipv6_address_that_becomes_usable_wakes() {
        use std::net::Ipv6Addr;
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, CreateUnicastIpAddressEntry, DeleteUnicastIpAddressEntry,
            InitializeUnicastIpAddressEntry,
        };
        use windows_sys::Win32::Networking::WinSock::{IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6};

        struct Fixture {
            ip: [u8; 16],
            told: Told,
        }

        unsafe extern "system" fn test_address(
            context: *const c_void,
            row: *const MIB_UNICASTIPADDRESS_ROW,
            what: MIB_NOTIFICATION_TYPE,
        ) {
            // SAFETY: the fixture lives for the process and the callback is registered for
            // IPv6 only. Windows supplies a valid row for the duration of the callback.
            unsafe {
                let fixture = &*context.cast::<Fixture>();
                if !row.is_null() && (*row).Address.Ipv6.sin6_addr.u.Byte == fixture.ip {
                    address(std::ptr::from_ref(&fixture.told).cast(), row, what);
                }
            }
        }

        let (tx, rx) = channel();
        let pid = std::process::id();
        let ip = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, (pid >> 16) as u16, pid as u16);
        let fixture = Box::leak(Box::new(Fixture {
            ip: ip.octets(),
            told: Box::new(move |wake| {
                let _ = tx.send(wake);
            }),
        }));
        let mut registration = null_mut();
        let mut row = MIB_UNICASTIPADDRESS_ROW::default();
        // SAFETY: the writable row and notification handle are local, and the callback has a
        // process-lifetime context. An owned address is removed even if the notification times out.
        unsafe {
            assert_eq!(
                NotifyUnicastIpAddressChange(
                    AF_INET6,
                    Some(test_address),
                    std::ptr::from_ref(fixture).cast(),
                    false,
                    &mut registration,
                ),
                0
            );
            InitializeUnicastIpAddressEntry(&mut row);
            row.Address.Ipv6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: fixture.ip },
                },
                ..Default::default()
            };
            row.InterfaceIndex = 1; // Windows loopback interface
            row.OnLinkPrefixLength = 128;
            row.SkipAsSource = true;
            row.ValidLifetime = 60;
            row.PreferredLifetime = 60;
            let added = CreateUnicastIpAddressEntry(&row);
            let observed = (added == 0).then(|| rx.recv_timeout(Duration::from_secs(20)));
            let removed = (added == 0).then(|| DeleteUnicastIpAddressEntry(&row));
            assert_eq!(CancelMibChangeNotify2(registration), 0);
            assert_eq!(added, 0, "adding temporary IPv6 address {ip}");
            assert_eq!(removed, Some(0), "removing temporary IPv6 address {ip}");
            assert_eq!(observed, Some(Ok(Wake::Online)));
        }
    }
}
