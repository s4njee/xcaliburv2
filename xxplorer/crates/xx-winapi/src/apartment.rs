//! Observe the current COM thread without changing its initialization.

use windows_sys::Win32::System::Com::{APTTYPE_MAINSTA, APTTYPE_STA, CoGetApartmentType};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Apartment {
    pub kind: i32,
    pub qualifier: i32,
    pub hresult: i32,
}

impl Apartment {
    pub fn is_sta(self) -> bool {
        self.hresult >= 0 && matches!(self.kind, APTTYPE_STA | APTTYPE_MAINSTA)
    }
}

pub fn current() -> Apartment {
    let (mut kind, mut qualifier) = (-1, -1);
    // SAFETY: both out pointers name live i32s. The call only inspects the current thread.
    let hresult = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) };
    Apartment {
        kind,
        qualifier,
        hresult,
    }
}
