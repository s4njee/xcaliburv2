//! What Windows' own management (WMI) says, a row at a time. It needs no administrator to read.

use std::io;
use std::time::Duration;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
};
use windows::core::{BSTR, IUnknown, Interface, PCWSTR, Param};

use crate::openers::{failed, own_apartment};

/// Where the disks, their partitions and their health are.
pub(crate) const STORAGE: &str = r"ROOT\Microsoft\Windows\Storage";

/// Have Windows make its answers in this user's name.
fn as_the_user<T: Interface>(proxy: &T) -> io::Result<()>
where
    for<'a> &'a T: Param<IUnknown>,
{
    // SAFETY: a live proxy. 10 and 0: Windows' own sign-in, and no authorization service.
    unsafe {
        CoSetProxyBlanket(
            proxy,
            10,
            0,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    }
    .map_err(failed)
}

/// How long Windows may take for a row.
const WAIT: Duration = Duration::from_secs(20);

pub(crate) struct Row(IWbemClassObject);

impl Row {
    fn value(&self, name: PCWSTR) -> Option<VARIANT> {
        let mut value = VARIANT::default();
        // SAFETY: a live object, name and output.
        unsafe { self.0.Get(name, 0, &mut value, None, None) }.ok()?;
        Some(value)
    }

    pub fn text(&self, name: PCWSTR) -> Option<String> {
        let text = BSTR::try_from(&self.value(name)?).ok()?;
        Some(text.to_string().trim().to_owned())
    }

    pub fn number(&self, name: PCWSTR) -> Option<i32> {
        i32::try_from(&self.value(name)?).ok()
    }

    pub fn flag(&self, name: PCWSTR) -> Option<bool> {
        bool::try_from(&self.value(name)?).ok()
    }

    /// WMI gives numbers of 64 bits as text.
    pub fn size(&self, name: PCWSTR) -> Option<u64> {
        self.text(name)?.parse().ok()
    }
}

/// What `each` makes of the rows that `query` finds.
pub(crate) fn rows<T>(
    namespace: &str,
    query: &str,
    mut each: impl FnMut(&Row) -> Option<T>,
) -> io::Result<Vec<T>> {
    let _apartment = own_apartment();
    // SAFETY: COM is there for this thread, all strings are live, and the interfaces are dropped
    // before the apartment.
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(failed)?;
        let none = BSTR::new();
        let services = locator
            .ConnectServer(
                &BSTR::from(namespace),
                &none,
                &none,
                &none,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &none,
                None,
            )
            .map_err(failed)?;
        as_the_user(&services)?;
        let found = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .map_err(failed)?;
        as_the_user(&found)?;
        let mut rows = Vec::new();
        loop {
            let (mut next, mut count) = ([None], 0);
            let said = found.Next(WAIT.as_millis() as i32, &mut next, &mut count);
            said.ok().map_err(failed)?;
            match next {
                [Some(object)] => rows.extend(each(&Row(object))),
                // WBEM_S_TIMEDOUT: there may be more, and half a list is none.
                _ if said.0 == 0x4_0004 => return Err(io::ErrorKind::TimedOut.into()),
                _ => return Ok(rows),
            }
        }
    }
}
