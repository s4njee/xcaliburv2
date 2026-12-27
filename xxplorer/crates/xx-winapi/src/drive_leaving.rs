//! Hear that a drive is about to go, from whichever program ejects it, while a folder on it is held
//! open. Windows asks first, and one open folder is enough to refuse: without this, Explorer says
//! that a drive xxplorer shows is in use.

use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    ptr,
    sync::{Condvar, Mutex, PoisonError},
    time::Duration,
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICECUSTOMEVENT, CM_NOTIFY_ACTION_DEVICEQUERYREMOVE,
        CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED, CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE,
        CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_1,
        CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE, CM_Register_Notification, CM_Unregister_Notification,
        CR_SUCCESS, HCMNOTIFICATION,
    },
    System::Threading::SetEvent,
    UI::WindowsAndMessaging::{
        GUID_IO_VOLUME_LOCK, GUID_IO_VOLUME_LOCK_FAILED, GUID_IO_VOLUME_UNLOCK,
    },
};

/// The longest that whoever ejects the drive is kept waiting for the folder to be closed.
const CLOSING: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Drive {
    /// Nobody asks for it.
    Stays,
    /// Whatever is open on it must be closed, and then [`Leaving::closed`] called.
    Asked,
    /// It is closed.
    Closed,
    /// It went.
    Gone,
}

struct State {
    drive: Mutex<Drive>,
    changed: Condvar,
    /// Set at each change, for a thread that waits for other things too.
    wake: OwnedHandle,
}

impl State {
    fn set(&self, to: impl FnOnce(Drive) -> Drive) {
        let mut drive = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
        *drive = to(*drive);
        self.changed.notify_all();
        // SAFETY: the event is open for as long as this exists.
        unsafe { SetEvent(self.wake.as_raw_handle()) };
    }

    fn ask(&self) {
        self.set(|drive| match drive {
            Drive::Stays => Drive::Asked,
            other => other,
        });
        let drive = self.drive.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = (self.changed).wait_timeout_while(drive, CLOSING, |drive| *drive == Drive::Asked);
    }
}

/// It is heard until this is dropped, also after the folder was closed. Don't drop it while
/// [`Drive::Asked`]: that would wait for the one who asks.
pub(crate) struct Leaving {
    state: Box<State>,
    heard: HCMNOTIFICATION,
}

impl Leaving {
    /// `wake` is an event that is set whenever [`Leaving::drive`] may say something new.
    pub(crate) fn new(folder: &File, wake: OwnedHandle) -> io::Result<Self> {
        let state = Box::new(State {
            drive: Mutex::new(Drive::Stays),
            changed: Condvar::new(),
            wake,
        });
        let filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
            u: CM_NOTIFY_FILTER_0 {
                DeviceHandle: CM_NOTIFY_FILTER_0_1 {
                    hTarget: folder.as_raw_handle(),
                },
            },
            ..Default::default()
        };
        let mut heard = ptr::null_mut();
        // SAFETY: the filter and the result outlive the call. The state has an address of its own
        // and is freed only after `CM_Unregister_Notification`, which waits for running callbacks.
        let done = unsafe {
            CM_Register_Notification(&filter, (&raw const *state).cast(), Some(tell), &mut heard)
        };
        if done != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "Windows won't say when the drive goes (error {done})"
            )));
        }
        Ok(Self { state, heard })
    }

    pub(crate) fn wake(&self) -> BorrowedHandle<'_> {
        use std::os::windows::io::AsHandle;
        self.state.wake.as_handle()
    }

    pub(crate) fn drive(&self) -> Drive {
        *(self.state.drive.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn closed(&self) {
        self.state.set(|drive| match drive {
            Drive::Asked => Drive::Closed,
            other => other,
        });
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        self.closed();
        // SAFETY: registered once, and never from inside its own callback.
        unsafe { CM_Unregister_Notification(self.heard) };
    }
}

/// Called on a thread of Windows' own.
unsafe extern "system" fn tell(
    _: HCMNOTIFICATION,
    state: *const c_void,
    action: CM_NOTIFY_ACTION,
    event: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: the address given at registration, which stays valid until that ends.
    let state = unsafe { &*state.cast::<State>() };
    let stays = |drive| match drive {
        Drive::Gone => Drive::Gone,
        _ => Drive::Stays,
    };
    match action {
        CM_NOTIFY_ACTION_DEVICEQUERYREMOVE => state.ask(),
        CM_NOTIFY_ACTION_DEVICEQUERYREMOVEFAILED => state.set(stays),
        CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE => state.set(|_| Drive::Gone),
        // A card, a disc or a disk image: its volume is locked first, by whoever ejects it.
        CM_NOTIFY_ACTION_DEVICECUSTOMEVENT => {
            // SAFETY: for this action Windows passes such an event. It may not be aligned.
            let what = unsafe { (&raw const (*event).u.DeviceHandle.EventGuid).read_unaligned() };
            let is = |id: windows_sys::core::GUID| {
                (what.data1, what.data2, what.data3, what.data4)
                    == (id.data1, id.data2, id.data3, id.data4)
            };
            if is(GUID_IO_VOLUME_LOCK) {
                state.ask();
            } else if is(GUID_IO_VOLUME_LOCK_FAILED) || is(GUID_IO_VOLUME_UNLOCK) {
                state.set(stays);
            }
        }
        _ => {}
    }
    0 // ERROR_SUCCESS: nothing here refuses.
}
