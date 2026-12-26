//! When the computer has woken, and when it has joined a network.

use std::ffi::c_void;
use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::NetworkManagement::IpHelper::{
    MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, MibAddInstance, NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wake {
    Resumed,
    /// An IPv4 address arrived. IPv6 ones come and go on their own.
    Online,
}

type Told = Box<dyn Fn(Wake) + Send + Sync>;

/// Call `on_wake` for each, on threads of Windows' own, for as long as the program runs. It must
/// not take long, or panic.
pub fn watch(on_wake: impl Fn(Wake) + Send + Sync + 'static) -> io::Result<()> {
    // Never freed: Windows keeps the address.
    let told: Told = Box::new(on_wake);
    let told: *const Told = Box::leak(Box::new(told));
    let subscribe: &'static _ = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(power),
        Context: told.cast_mut().cast(),
    }));
    let (mut sleep, mut network) = (null_mut(), null_mut());
    // SAFETY: with this flag the recipient is the parameters, which stay, as does the context
    // that both callbacks read. The registrations are kept until the program ends.
    let registered = unsafe {
        [
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                std::ptr::from_ref(subscribe).cast_mut().cast(),
                &mut sleep,
            ),
            NotifyUnicastIpAddressChange(AF_INET, Some(address), told.cast(), false, &mut network),
        ]
    };
    // One of them is better than none.
    match registered {
        [0, _] | [_, 0] => Ok(()),
        [code, _] => Err(io::Error::from_raw_os_error(code as i32)),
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
/// `told` is what `watch` registered.
unsafe extern "system" fn address(
    told: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    what: MIB_NOTIFICATION_TYPE,
) {
    if what == MibAddInstance {
        // SAFETY: as above.
        let told = unsafe { &*told.cast::<Told>() };
        told(Wake::Online);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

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
}
