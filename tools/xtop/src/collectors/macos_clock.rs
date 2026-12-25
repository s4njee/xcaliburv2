//! The clock of Apple Silicon's performance cores while they work, from the time the kernel says
//! each core spent at each of its speeds. This is IOReport, which `powermetrics` reads too. It
//! needs no privileges but is not documented, so its functions are looked up at run time, and
//! whatever is not as expected leaves the clock unavailable.
use super::macos::*;
use std::{
    ffi::{CStr, c_void},
    mem, ptr,
};

type Cf = *const c_void;
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceNameMatching(name: *const std::ffi::c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: Cf) -> u32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: Cf, allocator: Cf, options: u32) -> Cf;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetLength(data: Cf) -> isize;
    fn CFDataGetBytePtr(data: Cf) -> *const u8;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: Cf, key: Cf) -> Cf;
    fn CFArrayGetTypeID() -> usize;
}

/// The speeds of the performance cores in MHz, slowest first.
fn speeds(data: &[u8]) -> Vec<f64> {
    let speeds: Vec<f64> = data
        .as_chunks::<8>()
        .0
        .iter()
        .map(|entry| u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]))
        .take_while(|speed| *speed > 0)
        // In Hz, and in kHz since the M4.
        .map(|speed| match f64::from(speed) {
            hz if hz >= 1e8 => hz / 1e6,
            khz => khz / 1e3,
        })
        .collect();
    let plausible = speeds.is_sorted() && speeds.iter().all(|mhz| (100.0..10_000.0).contains(mhz));
    if plausible { speeds } else { Vec::new() }
}

/// The mean clock over the time at work. `states` are a core's: a few it rests in, then one for
/// each speed.
fn mean<'a>(cores: impl Iterator<Item = &'a [i64]>, speeds: &[f64]) -> Option<f64> {
    let (mut time, mut sum) = (0.0, 0.0);
    for states in cores {
        let resting = states.len().checked_sub(speeds.len())?;
        for (spent, mhz) in states[resting..].iter().zip(speeds) {
            let spent = (*spent).max(0) as f64;
            time += spent;
            sum += spent * mhz;
        }
    }
    (time > 0.0).then(|| sum / time)
}

struct Report {
    channels: OwnedCf,
    subscription: OwnedCf,
    last: OwnedCf,
    speeds: Vec<f64>,
    take: unsafe extern "C" fn(Cf, Cf, Cf) -> Cf,
    compare: unsafe extern "C" fn(Cf, Cf, Cf) -> Cf,
    name: unsafe extern "C" fn(Cf) -> Cf,
    states: unsafe extern "C" fn(Cf) -> i32,
    residency: unsafe extern "C" fn(Cf, i32) -> i64,
}

impl Report {
    fn new() -> Option<Self> {
        let speeds = read_speeds()?;
        // SAFETY: the functions have IOReport's own signatures. Everything created here is owned
        // by the wrappers, and the library is part of the system and stays loaded.
        unsafe {
            let library = libc::dlopen(c"/usr/lib/libIOReport.dylib".as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return None;
            }
            let symbol = |name: &CStr| {
                let found = libc::dlsym(library, name.as_ptr());
                (!found.is_null()).then_some(found)
            };
            let copy: unsafe extern "C" fn(Cf, Cf, u64, u64, u64) -> Cf =
                mem::transmute(symbol(c"IOReportCopyChannelsInGroup")?);
            let subscribe: unsafe extern "C" fn(Cf, Cf, *mut Cf, u64, Cf) -> Cf =
                mem::transmute(symbol(c"IOReportCreateSubscription")?);
            let take: unsafe extern "C" fn(Cf, Cf, Cf) -> Cf =
                mem::transmute(symbol(c"IOReportCreateSamples")?);
            let compare = mem::transmute::<*mut c_void, unsafe extern "C" fn(Cf, Cf, Cf) -> Cf>(
                symbol(c"IOReportCreateSamplesDelta")?,
            );
            let name = mem::transmute::<*mut c_void, unsafe extern "C" fn(Cf) -> Cf>(symbol(
                c"IOReportChannelGetChannelName",
            )?);
            let states = mem::transmute::<*mut c_void, unsafe extern "C" fn(Cf) -> i32>(symbol(
                c"IOReportStateGetCount",
            )?);
            let residency = mem::transmute::<*mut c_void, unsafe extern "C" fn(Cf, i32) -> i64>(
                symbol(c"IOReportStateGetResidency")?,
            );
            let group = cf_key(c"CPU Stats")?;
            let subgroup = cf_key(c"CPU Core Performance States")?;
            let wanted = OwnedCf(copy(group.0, subgroup.0, 0, 0, 0));
            if wanted.0.is_null() {
                return None;
            }
            let mut channels = ptr::null();
            let subscription = OwnedCf(subscribe(
                ptr::null(),
                wanted.0,
                &mut channels,
                0,
                ptr::null(),
            ));
            let channels = OwnedCf(channels);
            if subscription.0.is_null() || channels.0.is_null() {
                return None;
            }
            let last = OwnedCf(take(subscription.0, channels.0, ptr::null()));
            (!last.0.is_null()).then_some(Self {
                channels,
                subscription,
                last,
                speeds,
                take,
                compare,
                name,
                states,
                residency,
            })
        }
    }

    /// The mean since the last call.
    fn clock(&mut self) -> Option<f64> {
        // SAFETY: as above; borrowed objects are used only while their owners live, and each is
        // checked for its type.
        unsafe {
            let now = OwnedCf((self.take)(
                self.subscription.0,
                self.channels.0,
                ptr::null(),
            ));
            if now.0.is_null() {
                return None;
            }
            let change = OwnedCf((self.compare)(self.last.0, now.0, ptr::null()));
            self.last = now;
            if change.0.is_null() || CFGetTypeID(change.0) != CFDictionaryGetTypeID() {
                return None;
            }
            let key = cf_key(c"IOReportChannels")?;
            let list = CFDictionaryGetValue(change.0, key.0);
            if list.is_null() || CFGetTypeID(list) != CFArrayGetTypeID() {
                return None;
            }
            let mut cores = Vec::new();
            for i in 0..CFArrayGetCount(list) {
                let channel = CFArrayGetValueAtIndex(list, i);
                let name = (self.name)(channel);
                let mut text = [0i8; 64];
                if name.is_null()
                    || !CFStringGetCString(name, text.as_mut_ptr(), 64, 0x08000100)
                    || !CStr::from_ptr(text.as_ptr())
                        .to_bytes()
                        .starts_with(b"PCPU")
                {
                    continue;
                }
                let states = (self.states)(channel).clamp(0, 256);
                cores.push(
                    (0..states)
                        .map(|state| (self.residency)(channel, state))
                        .collect::<Vec<_>>(),
                );
            }
            mean(cores.iter().map(Vec::as_slice), &self.speeds)
        }
    }
}

fn read_speeds() -> Option<Vec<f64>> {
    // SAFETY: matching consumes its dictionary; the service and the property are owned here.
    unsafe {
        let matching = IOServiceNameMatching(c"pmgr".as_ptr());
        if matching.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return None;
        }
        let service = Object(service);
        let key = cf_key(c"voltage-states5-sram")?;
        let data = OwnedCf(IORegistryEntryCreateCFProperty(
            service.0,
            key.0,
            ptr::null(),
            0,
        ));
        if data.0.is_null() || CFGetTypeID(data.0) != CFDataGetTypeID() {
            return None;
        }
        let length = usize::try_from(CFDataGetLength(data.0)).ok()?;
        let bytes = CFDataGetBytePtr(data.0);
        if bytes.is_null() {
            return None;
        }
        let speeds = speeds(std::slice::from_raw_parts(bytes, length));
        (!speeds.is_empty()).then_some(speeds)
    }
}

/// In MHz, since the last sample. None at the first, while no performance core works, and on a Mac
/// that doesn't say.
pub(super) fn clock() -> Option<u64> {
    use std::cell::RefCell;
    thread_local! {static REPORT: RefCell<Option<Option<Report>>> = const { RefCell::new(None) };}
    REPORT.with_borrow_mut(|report| match report {
        Some(report) => report.as_mut()?.clock().map(|mhz| mhz.round() as u64),
        None => {
            *report = Some(Report::new());
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(speeds: &[u32]) -> Vec<u8> {
        speeds
            .iter()
            .flat_map(|speed| [speed.to_le_bytes(), 800u32.to_le_bytes()].concat())
            .collect()
    }

    #[test]
    fn speeds_are_read_in_either_unit_or_not_at_all() {
        let hz = table(&[600_000_000, 3_228_000_000, 0, 5]);
        assert_eq!(speeds(&hz), [600.0, 3228.0]);
        assert_eq!(speeds(&table(&[1_260_000, 4_512_000])), [1260.0, 4512.0]);
        assert!(speeds(&table(&[3_000_000_000, 600_000_000])).is_empty());
        assert!(speeds(&table(&[7, 9])).is_empty());
    }

    #[test]
    fn rest_does_not_count_for_the_clock() {
        let speeds = [600.0, 1000.0, 3000.0];
        let busy = [900, 50, 10, 0, 30];
        let asleep = [1000, 0, 0, 0, 0];
        let clock = |cores: &[&[i64]]| mean(cores.iter().copied(), &speeds);
        assert_eq!(clock(&[&busy, &asleep]), Some((6000.0 + 90_000.0) / 40.0));
        assert_eq!(clock(&[&asleep]), None);
        assert_eq!(clock(&[&[1, 2]]), None, "fewer states than speeds");
    }

    /// Each step of a chain of additions needs the one before, which takes one cycle. So counting
    /// them measures the clock without asking anybody.
    #[test]
    #[ignore = "explicit check of the live clock against counted cycles, on an Apple Silicon Mac"]
    fn the_clock_agrees_with_counted_cycles() {
        #[cfg(target_arch = "aarch64")]
        {
            assert!(clock().is_none());
            for _ in 0..5 {
                // SAFETY: only registers named here change.
                let counted = unsafe {
                    libc::pthread_set_qos_class_self_np(
                        libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                        0,
                    );
                    let mut best = 0.0f64;
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
                    while std::time::Instant::now() < end {
                        let rounds = 1_000_000u64;
                        let began = std::time::Instant::now();
                        std::arch::asm!(
                            "2:",
                            "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                            "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                            "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                            "add {x}, {x}, #1",
                            "subs {n}, {n}, #1",
                            "b.ne 2b",
                            x = inout(reg) 0u64 => _,
                            n = inout(reg) rounds => _,
                        );
                        let mhz = rounds as f64 * 10.0 / began.elapsed().as_secs_f64() / 1e6;
                        best = best.max(mhz);
                    }
                    best
                };
                eprintln!("counted at best {counted:.0} MHz, reported {:?}", clock());
            }
        }
    }
}
