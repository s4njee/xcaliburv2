//! Kernel-level checks for the local WIN-S01 pipe on disposable names.
#![cfg(windows)]

use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
use xx_winapi::instance_pipe::{Endpoint, MAX_FRAME, Service};

/// The tests run side by side, and Windows' clock can tell two of them the same time.
fn key() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    now / 100 * 100 + NEXT.fetch_add(1, Ordering::Relaxed)
}

#[test]
fn the_first_listener_owns_the_name_and_services_multiple_clients() -> io::Result<()> {
    let key = key();
    let app = Endpoint::isolated(Service::Browser, key)?;
    let mut server = app.listen()?;
    assert!(app.listen().is_err());
    let du = Endpoint::isolated(Service::DiskUsage, key)?;
    let _other = du.listen()?;
    let work = thread::spawn(move || -> io::Result<()> {
        for _ in 0..2 {
            loop {
                if server.serve_next(
                    Duration::from_millis(100),
                    Duration::from_secs(2),
                    |request| Ok(request.iter().rev().copied().collect()),
                )? {
                    break;
                }
            }
        }
        Ok(())
    });
    let long: Vec<_> = (0..250_000).map(|i| (i % 253) as u8).collect();
    for data in [b"request".as_slice(), &long] {
        assert_eq!(
            app.request(data, Duration::from_secs(2), false)?,
            data.iter().rev().copied().collect::<Vec<_>>()
        );
    }
    work.join().unwrap()?;
    // Closing the primary releases the name for the next process. Windows may take a moment.
    let start = Instant::now();
    while let Err(error) = app.listen() {
        let busy = error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32);
        if !busy || start.elapsed() > Duration::from_secs(2) {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn timeout_cancellation_and_oversize_frames_do_not_leak_the_listener() -> io::Result<()> {
    let endpoint = Endpoint::isolated(Service::Browser, key())?;
    let mut listener = endpoint.listen()?;
    let guard = Duration::from_millis(25);
    assert!(!listener.serve_next(guard, guard, |_| unreachable!())?);
    assert!(
        endpoint
            .request(&vec![1; MAX_FRAME + 1], guard, false)
            .is_err()
    );
    assert_eq!(
        endpoint
            .request(b"no-server-reply", guard, false)
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    // The abandoned client can race the next connection. Drain it without stopping the service.
    let work = thread::spawn(move || -> io::Result<()> {
        loop {
            if let Ok(true) =
                listener.serve_next(Duration::from_millis(300), guard, |data| Ok(data.to_vec()))
            {
                return Ok(());
            }
        }
    });
    let reply = endpoint.request(b"next", Duration::from_secs(2), true)?;
    assert_eq!(reply, b"next");
    work.join().unwrap()
}

#[test]
fn effective_token_with_ungranted_restricting_sid_cannot_connect() -> io::Result<()> {
    use std::{
        mem::size_of_val,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Security::{
            CreateRestrictedToken, CreateWellKnownSid, ImpersonateLoggedOnUser, RevertToSelf,
            SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY, WinWorldSid,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    let endpoint = Endpoint::isolated(Service::Browser, key())?;
    let _listener = endpoint.listen()?;
    let mut current = ptr::null_mut();
    // SAFETY: current is a writable output and the process pseudo handle remains valid.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY,
            &mut current,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful OpenProcessToken transferred a new handle.
    let current = unsafe { OwnedHandle::from_raw_handle(current) };
    let mut sid = [0usize; 16];
    let mut len = size_of_val(&sid) as u32;
    // SAFETY: sid is an aligned writable buffer with len bytes.
    if unsafe {
        CreateWellKnownSid(
            WinWorldSid,
            ptr::null_mut(),
            sid.as_mut_ptr().cast(),
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let restricting = SID_AND_ATTRIBUTES {
        Sid: sid.as_mut_ptr().cast(),
        Attributes: 0,
    };
    let mut token = ptr::null_mut();
    // SAFETY: the single restricting SID and the token output are live. No privileges
    // are added. Windows must allow this SID as well as the original token.
    if unsafe {
        CreateRestrictedToken(
            current.as_raw_handle(),
            0,
            0,
            ptr::null(),
            0,
            ptr::null(),
            1,
            &restricting,
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateRestrictedToken transferred a new handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            // SAFETY: this is the same test thread on which impersonation succeeded.
            assert_ne!(unsafe { RevertToSelf() }, 0);
        }
    }
    // SAFETY: the token is live and held through impersonation.
    if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let guard = Revert;
    let failure = endpoint
        .request(b"unauthorized", Duration::from_millis(200), false)
        .unwrap_err();
    drop(guard);
    assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}
