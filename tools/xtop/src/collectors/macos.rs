//! Small read-only native adapters. No subprocesses or privileged helpers.
use std::{
    ffi::{c_char, c_void},
    mem::{MaybeUninit, size_of},
    ptr,
};

pub struct ProcessCounters {
    pub started: u64,
    pub cpu_ns: u64,
    pub resident: u64,
    pub read: u64,
    pub write: u64,
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}
unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> i32;
    fn mach_continuous_time() -> u64;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
}

/// Unlike macOS uptime clocks, this monotonic clock includes time asleep.
pub fn continuous_time() -> Option<std::time::Duration> {
    // SAFETY: this clock has no arguments or ownership requirements.
    ticks_to_ns(unsafe { mach_continuous_time() }).map(std::time::Duration::from_nanos)
}

pub fn process(pid: u32) -> Option<ProcessCounters> {
    let mut info = MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: the flavor selects exactly rusage_info_v2; libproc initializes it
    // on success. Despite its typedef, this API expects the buffer's address.
    if unsafe { libc::proc_pid_rusage(pid as i32, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) }
        != 0
    {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some(ProcessCounters {
        started: info.ri_proc_start_abstime,
        cpu_ns: ticks_to_ns(info.ri_user_time.saturating_add(info.ri_system_time))?,
        resident: info.ri_resident_size,
        read: info.ri_diskio_bytesread,
        write: info.ri_diskio_byteswritten,
    })
}

fn ticks_to_ns(ticks: u64) -> Option<u64> {
    static TIMEBASE: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    let (numer, denom) = (*TIMEBASE.get_or_init(|| {
        let mut info = MaybeUninit::<Timebase>::uninit();
        // SAFETY: mach_timebase_info initializes its fixed-size output on success.
        if unsafe { mach_timebase_info(info.as_mut_ptr()) } != 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        (info.denom > 0).then_some((info.numer as u64, info.denom as u64))
    }))?;
    Some((ticks as u128 * numer as u128 / denom as u128).min(u64::MAX as u128) as u64)
}

type Cf = *const c_void;
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    pub(super) fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(port: u32, matching: Cf, iterator: *mut u32) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: Cf, allocator: Cf, options: u32) -> Cf;
    fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, parent: *mut u32) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: Cf, text: *const c_char, encoding: u32) -> Cf;
    fn CFRelease(value: Cf);
    pub(super) fn CFGetTypeID(value: Cf) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetLength(data: Cf) -> isize;
    fn CFDataGetBytePtr(data: Cf) -> *const u8;
    fn CFDictionaryGetValue(dict: Cf, key: Cf) -> Cf;
    fn CFNumberGetValue(number: Cf, kind: i32, value: *mut c_void) -> bool;
}

pub(super) struct Object(pub(super) u32);
impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}
pub(super) struct OwnedCf(pub(super) Cf);
impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

/// One accelerator. It keeps the send right as long as it can be read.
struct Card {
    service: Object,
    /// The registry's number for it, which no other device gets until a restart.
    key: String,
    name: String,
    memory_total: Option<u64>,
}

/// How long to wait before looking for accelerators again: an external one can come and go.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Every accelerator that says how busy it is.
#[derive(Default)]
pub struct GpuProbe {
    cards: Vec<Card>,
    looked: Option<std::time::Instant>,
    #[cfg(test)]
    discoveries: usize,
}

impl GpuProbe {
    pub fn sample(&mut self) -> Result<Vec<(String, crate::model::Gpu)>, String> {
        let now = std::time::Instant::now();
        let mut problem = None;
        if self.looked.is_none_or(|at| now - at >= LOOK_AGAIN) {
            self.looked = Some(now);
            #[cfg(test)]
            {
                self.discoveries += 1;
            }
            match accelerators() {
                Ok(found) => {
                    // The known ones stay, so that only new ones are asked for their names.
                    self.cards
                        .retain(|card| found.iter().any(|(key, _)| *key == card.key));
                    for (key, service) in found {
                        if !self.cards.iter().any(|card| card.key == key) {
                            self.cards.push(describe(key, service));
                        }
                    }
                    order(&mut self.cards, |card| {
                        (card.memory_total, card.key.as_str())
                    });
                }
                Err(error) => problem = Some(error),
            }
        }
        // One that cannot be read now is left out, and asked again next time.
        let readings: Vec<_> = (self.cards.iter())
            .filter_map(|card| {
                let mut gpu = gpu_statistics(&card.service)?;
                gpu.name = card.name.clone();
                gpu.memory_total = card.memory_total;
                Some((card.key.clone(), gpu))
            })
            .collect();
        if readings.is_empty() {
            return Err(problem.unwrap_or_else(|| "GPU utilization unavailable via IOKit".into()));
        }
        Ok(readings)
    }
}

/// The card with the most memory of its own first, as on Linux, and then as they were attached.
fn order<T>(cards: &mut [T], by: impl Fn(&T) -> (Option<u64>, &str)) {
    cards.sort_by(|a, b| {
        let ((a_memory, a_key), (b_memory, b_key)) = (by(a), by(b));
        (b_memory.cmp(&a_memory)).then_with(|| a_key.cmp(b_key))
    });
}

fn accelerators() -> Result<Vec<(String, Object)>, String> {
    // SAFETY: matching consumes its dictionary; iterator and services are
    // owned send rights released by Object, including on error paths.
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return Err("IOKit matching failed".into());
        }
        let mut iterator = 0;
        let result = IOServiceGetMatchingServices(0, matching, &mut iterator);
        if result != 0 {
            return Err(format!("IOKit error {result:#x}"));
        }
        let iterator = Object(iterator);
        let mut found = Vec::new();
        loop {
            let service = IOIteratorNext(iterator.0);
            if service == 0 {
                return Ok(found);
            }
            let service = Object(service);
            let mut id = 0;
            if IORegistryEntryGetRegistryEntryID(service.0, &mut id) == 0 {
                found.push((format!("iokit-{id:016x}"), service));
            }
        }
    }
}

/// Its name and memory, from the accelerator itself or the device it belongs to. No further up:
/// there `model` is the name of the Mac.
fn describe(key: String, service: Object) -> Card {
    let mut parent = 0;
    // SAFETY: the plane is a NUL-terminated name; a parent that is returned is owned.
    let parent = unsafe {
        (IORegistryEntryGetParentEntry(service.0, c"IOService".as_ptr(), &mut parent) == 0)
            .then(|| Object(parent))
    };
    let entries = || [Some(&service), parent.as_ref()].into_iter().flatten();
    let name = entries()
        .find_map(|entry| cf_text(&property(entry, c"model")?))
        .unwrap_or_else(|| "GPU".into());
    let megabytes = entries().find_map(|entry| cf_number(&property(entry, c"VRAM,totalMB")?));
    Card {
        name,
        memory_total: megabytes.map(|megabytes| megabytes << 20),
        key,
        service,
    }
}

fn property(entry: &Object, key: &std::ffi::CStr) -> Option<OwnedCf> {
    let key = cf_key(key)?;
    // SAFETY: the live entry and CF key are owned; the property is a new reference.
    let value = OwnedCf(unsafe { IORegistryEntryCreateCFProperty(entry.0, key.0, ptr::null(), 0) });
    (!value.0.is_null()).then_some(value)
}

/// Text, which drivers write as a string and the firmware as bytes that end in a zero.
fn cf_text(value: &OwnedCf) -> Option<String> {
    // SAFETY: the type is checked before each use; the buffer's real size is passed, and the
    // bytes are copied while the data is owned.
    let bytes = unsafe {
        if CFGetTypeID(value.0) == CFStringGetTypeID() {
            let mut buffer = [0u8; 256];
            if !CFStringGetCString(
                value.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as isize,
                0x08000100,
            ) {
                return None;
            }
            buffer.to_vec()
        } else if CFGetTypeID(value.0) == CFDataGetTypeID() {
            let length = usize::try_from(CFDataGetLength(value.0)).ok()?.min(256);
            let start = CFDataGetBytePtr(value.0);
            if length == 0 || start.is_null() {
                return None;
            }
            std::slice::from_raw_parts(start, length).to_vec()
        } else {
            return None;
        }
    };
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).ok()?.trim();
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

pub(super) fn cf_key(text: &std::ffi::CStr) -> Option<OwnedCf> {
    // SAFETY: the input is NUL-terminated UTF-8, the result is owned.
    let key = OwnedCf(unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), 0x08000100) });
    (!key.0.is_null()).then_some(key)
}

fn gpu_statistics(service: &Object) -> Option<crate::model::Gpu> {
    parse_gpu_statistics(&property(service, c"PerformanceStatistics")?)
}

fn parse_gpu_statistics(stats: &OwnedCf) -> Option<crate::model::Gpu> {
    // SAFETY: non-null CF references are valid, and the type is checked before
    // calling CFDictionaryGetValue in dictionary_number.
    if stats.0.is_null() || unsafe { CFGetTypeID(stats.0) != CFDictionaryGetTypeID() } {
        return None;
    }
    let utilization = dictionary_number(stats, c"Device Utilization %")?;
    if utilization > 100 {
        return None;
    }
    // Apple Silicon reports GPU allocations in shared system memory. There is
    // no dedicated VRAM capacity, so leave the total unknown rather than using
    // all system RAM as a fictitious VRAM total. AMD uses different byte keys.
    let memory_used = dictionary_number(stats, c"In use system memory")
        .or_else(|| dictionary_number(stats, c"inUseVidMemoryBytes"));
    Some(crate::model::Gpu {
        utilization: Some(utilization),
        memory_used,
        temperature_c: dictionary_number(stats, c"Temperature(C)").map(|v| v as f64),
        power_w: dictionary_number(stats, c"Total Power(W)").map(|v| v as f64),
        clock_mhz: dictionary_number(stats, c"Core Clock(MHz)"),
        encoder: dictionary_number(stats, c"Video Encoder Utilization %").filter(|v| *v <= 100),
        decoder: dictionary_number(stats, c"Video Decoder Utilization %").filter(|v| *v <= 100),
        status: "IOKit Device Utilization %".into(),
        ..Default::default()
    })
}

fn dictionary_number(dictionary: &OwnedCf, key: &std::ffi::CStr) -> Option<u64> {
    let key = cf_key(key)?;
    // SAFETY: caller verified the dictionary type. Values are borrowed for no
    // longer than the owned dictionary; only nonnegative CFNumbers are read.
    unsafe {
        let number = CFDictionaryGetValue(dictionary.0, key.0);
        (!number.is_null()).then(|| number_of(number)).flatten()
    }
}

fn cf_number(value: &OwnedCf) -> Option<u64> {
    // SAFETY: an owned value that is not null.
    (!value.0.is_null())
        .then(|| unsafe { number_of(value.0) })
        .flatten()
}

/// # Safety
/// `value` has to be a live CF value.
unsafe fn number_of(value: Cf) -> Option<u64> {
    let mut number = 0i64;
    // SAFETY: the type is checked first, and kind 4 is a signed 64-bit number.
    unsafe {
        (CFGetTypeID(value) == CFNumberGetTypeID()
            && CFNumberGetValue(value, 4, (&mut number as *mut i64).cast())
            && number >= 0)
            .then_some(number as u64)
    }
}

/// Per-sample process metadata; protected processes use SHORTBSDINFO instead
/// of the full BSD flavor, which macOS restricts to inspectable processes.
pub struct BsdInfo {
    pub parent: Option<u32>,
    pub uid: u32,
    pub status: &'static str,
    pub name: String,
    pub started: u64,
    pub elapsed: Option<u64>,
    pub nice: Option<i32>,
}

/// Lists every PID with one syscall pair and a reused buffer.
pub fn list_pids(buffer: &mut Vec<i32>) {
    // SAFETY: a null buffer asks for the current count; the second call writes at
    // most `buffer.capacity()` PIDs and returns the number written.
    unsafe {
        let count = libc::proc_listallpids(ptr::null_mut(), 0).max(0) as usize;
        buffer.clear();
        buffer.reserve(count + 64);
        let bytes = (buffer.capacity() * size_of::<i32>()).min(i32::MAX as usize) as i32;
        let filled = libc::proc_listallpids(buffer.as_mut_ptr().cast(), bytes);
        buffer.set_len((filled.max(0) as usize).min(buffer.capacity()));
    }
    buffer.retain(|pid| *pid >= 0);
}

pub fn bsd_info(pid: u32) -> Option<BsdInfo> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the flavor selects exactly proc_bsdinfo; success fills `size` bytes.
    if unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return short_bsd_info(pid);
    }
    let info = unsafe { info.assume_init() };
    let name = c_text(&info.pbi_name);
    Some(BsdInfo {
        parent: (info.pbi_ppid > 0 || pid == 1).then_some(info.pbi_ppid),
        uid: info.pbi_ruid,
        status: process_status(info.pbi_status),
        elapsed: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|now| now.as_secs().saturating_sub(info.pbi_start_tvsec)),
        nice: Some(info.pbi_nice),
        name: if name.is_empty() {
            c_text(&info.pbi_comm)
        } else {
            name
        },
        started: info
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
    })
}

// XNU's PROC_PIDUNIQIDENTIFIERINFO ABI, also used for identity-safe actions.
#[repr(C)]
pub(crate) struct UniqueInfo {
    uuid: [u8; 16],
    pub unique_id: u64,
    parent_unique_id: u64,
    pub version: i32,
    parent_version: i32,
    reserved: [u64; 2],
}

pub(crate) fn unique_info(pid: u32) -> Option<UniqueInfo> {
    const _: () = assert!(size_of::<UniqueInfo>() == 56);
    let mut info = MaybeUninit::<UniqueInfo>::uninit();
    // SAFETY: flavor 17 fills this exact-sized XNU structure on success.
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            17,
            0,
            info.as_mut_ptr().cast(),
            size_of::<UniqueInfo>() as i32,
        )
    };
    (read == size_of::<UniqueInfo>() as i32).then(|| unsafe { info.assume_init() })
}

fn short_bsd_info(pid: u32) -> Option<BsdInfo> {
    let mut info = MaybeUninit::<libc::proc_bsdshortinfo>::uninit();
    let size = size_of::<libc::proc_bsdshortinfo>() as i32;
    // SAFETY: SHORTBSDINFO initializes this exact structure on success.
    if unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return None;
    }
    let info = unsafe { info.assume_init() };
    if info.pbsi_pid != pid {
        return None;
    }
    // Unlike a PID alone, the kernel unique ID survives exec and changes on
    // reuse. Tag this fallback identity separately from start timestamps; it
    // cannot authorize an action because actions require a readable rusage.
    let started = unique_info(pid)?.unique_id | (1 << 63);
    Some(BsdInfo {
        parent: (info.pbsi_ppid > 0 || pid == 1).then_some(info.pbsi_ppid),
        uid: info.pbsi_ruid,
        status: process_status(info.pbsi_status),
        elapsed: None,
        nice: None,
        name: c_text(&info.pbsi_comm),
        started,
    })
}

fn process_status(status: u32) -> &'static str {
    match status {
        1 => "Idle",
        2 => "Runnable",
        3 => "Sleeping",
        4 => "Stopped",
        5 => "Zombie",
        _ => "Unknown",
    }
}

/// Thread count; only readable for processes we may inspect.
pub fn threads(pid: u32) -> Option<u32> {
    let mut info = MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: the flavor selects exactly proc_taskinfo; success fills `size` bytes.
    if unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return None;
    }
    let info = unsafe { info.assume_init() };
    u32::try_from(info.pti_threadnum).ok()
}

pub fn path(pid: u32) -> Option<String> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer has the documented maximum size; the result is its length.
    let len =
        unsafe { libc::proc_pidpath(pid as i32, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    (len > 0).then(|| String::from_utf8_lossy(&buffer[..len as usize]).into_owned())
}

/// Command-line arguments via `KERN_PROCARGS2`, using a caller-owned buffer so no
/// per-call `ARG_MAX` allocation happens. Fails for other users' processes.
pub fn arguments(pid: u32, buffer: &mut Vec<u8>) -> Option<Vec<String>> {
    static ARG_MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let arg_max = *ARG_MAX.get_or_init(|| {
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let mut value: libc::c_int = 0;
        let mut size = size_of::<libc::c_int>();
        // SAFETY: kern.argmax is a fixed-size int.
        let ok = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                2,
                (&mut value as *mut libc::c_int).cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        } == 0;
        if ok && value > 0 {
            value as usize
        } else {
            1 << 20
        }
    });
    buffer.resize(arg_max, 0);
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let mut size = buffer.len();
    // SAFETY: the kernel writes at most `size` bytes and updates it to the length.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    parse_procargs(&buffer[..size.min(buffer.len())])
}

/// Layout: `argc: i32`, exec path, NUL padding, then `argc` NUL-terminated arguments.
pub fn parse_procargs(data: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(data.get(..4)?.try_into().ok()?);
    let mut rest = &data[4..];
    let exec_end = rest.iter().position(|b| *b == 0)?;
    rest = &rest[exec_end..];
    let mut args = Vec::new();
    for _ in 0..argc.max(0) {
        while rest.first() == Some(&0) {
            rest = &rest[1..];
        }
        if rest.is_empty() {
            break;
        }
        let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        args.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end..];
    }
    Some(args)
}

fn c_text(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn CFDataCreate(allocator: Cf, bytes: *const u8, length: isize) -> Cf;
        fn CFRetain(value: Cf) -> Cf;
        fn CFPropertyListCreateWithData(
            allocator: Cf,
            data: Cf,
            options: usize,
            format: *mut isize,
            error: *mut Cf,
        ) -> Cf;
    }

    fn statistics(entries: &str) -> OwnedCf {
        let xml = format!("<plist version=\"1.0\"><dict>{entries}</dict></plist>");
        // SAFETY: CFData copies valid bytes; property-list parsing produces a
        // new immutable owned object and does not retain the source buffer.
        unsafe {
            let data = OwnedCf(CFDataCreate(ptr::null(), xml.as_ptr(), xml.len() as isize));
            assert!(!data.0.is_null());
            let value = OwnedCf(CFPropertyListCreateWithData(
                ptr::null(),
                data.0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            ));
            assert!(!value.0.is_null());
            value
        }
    }

    #[test]
    fn gpu_statistics_read_shared_memory_without_inventing_a_capacity() {
        let stats = statistics(
            "<key>Device Utilization %</key><integer>42</integer><key>In use system memory</key><integer>1073741824</integer>",
        );
        let gpu = parse_gpu_statistics(&stats).unwrap();
        assert_eq!(gpu.utilization, Some(42));
        assert_eq!(gpu.memory_used, Some(1073741824));
        assert_eq!(gpu.memory_total, None);
        let stats = statistics(
            "<key>Device Utilization %</key><integer>0</integer><key>inUseVidMemoryBytes</key><integer>4096</integer>",
        );
        assert_eq!(
            parse_gpu_statistics(&stats).unwrap().memory_used,
            Some(4096)
        );
    }

    #[test]
    fn gpu_statistics_reject_invalid_utilization_and_optional_memory() {
        for value in [
            "<integer>-1</integer>",
            "<integer>101</integer>",
            "<string>50</string>",
        ] {
            let stats = statistics(&format!("<key>Device Utilization %</key>{value}"));
            assert!(parse_gpu_statistics(&stats).is_none());
        }
        for memory in [
            "",
            "<key>In use system memory</key><integer>-1</integer>",
            "<key>In use system memory</key><string>4096</string>",
        ] {
            let stats = statistics(&format!(
                "<key>Device Utilization %</key><integer>100</integer>{memory}"
            ));
            assert_eq!(parse_gpu_statistics(&stats).unwrap().memory_used, None);
        }
    }

    #[test]
    fn names_are_read_from_text_and_from_bytes() {
        let name = |value: &str| {
            let card = statistics(&format!("<key>model</key>{value}"));
            let key = cf_key(c"model").unwrap();
            // SAFETY: the dictionary owns the value, so it is retained for its own owner.
            cf_text(&unsafe { OwnedCf(CFRetain(CFDictionaryGetValue(card.0, key.0))) })
        };
        assert_eq!(
            name("<string>Apple M1 Max</string>").as_deref(),
            Some("Apple M1 Max")
        );
        // "AMD Radeon" and a zero, as the firmware writes it.
        assert_eq!(
            name("<data>QU1EIFJhZGVvbgA=</data>").as_deref(),
            Some("AMD Radeon")
        );
        assert_eq!(name("<data></data>"), None);
        assert_eq!(name("<integer>4</integer>"), None);
        assert_eq!(name("<string>a&#10;b</string>"), None);
    }

    #[test]
    fn the_card_with_the_most_memory_comes_first() {
        let mut cards = [
            (None, "iokit-1"),
            (Some(8), "iokit-9"),
            (Some(8), "iokit-2"),
        ];
        order(&mut cards, |card| *card);
        assert_eq!(cards.map(|card| card.1), ["iokit-2", "iokit-9", "iokit-1"]);
    }

    #[test]
    fn live_gpu_probe_keeps_its_cards() {
        let mut probe = GpuProbe::default();
        let first = probe.sample();
        let services: Vec<_> = probe.cards.iter().map(|card| card.service.0).collect();
        let second = probe.sample();
        assert_eq!(probe.discoveries, 1);
        // Looking again finds the same ones and does not replace them.
        probe.looked = None;
        let third = probe.sample();
        assert_eq!(probe.discoveries, 2);
        assert_eq!(
            services,
            probe
                .cards
                .iter()
                .map(|card| card.service.0)
                .collect::<Vec<_>>()
        );
        assert_eq!(first.is_ok(), second.is_ok());
        assert_eq!(first.is_ok(), third.is_ok());
        for (key, gpu) in third.unwrap_or_default() {
            eprintln!(
                "{key}: {:?} utilization={:?} memory_used={:?} of {:?}",
                gpu.name, gpu.utilization, gpu.memory_used, gpu.memory_total
            );
            assert!(gpu.utilization.is_some_and(|value| value <= 100));
            assert!(!gpu.name.is_empty());
        }
    }
}

/// Aggregate and per-core ticks, VM accounting and physical storage counters.
pub(super) fn resource_stats() -> super::resources::PlatformStats {
    let mut stats = super::resources::PlatformStats::default();
    // SAFETY: Mach fills sized output buffers. The processor array is released
    // with vm_deallocate and the send right from mach_host_self is deallocated.
    #[allow(deprecated)]
    unsafe {
        let host = libc::mach_host_self();
        let mut count = 0;
        let mut info = ptr::null_mut();
        let mut words = 0;
        if libc::host_processor_info(
            host,
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut count,
            &mut info,
            &mut words,
        ) == 0
        {
            if !info.is_null() && words as usize >= count as usize * 4 {
                let raw = std::slice::from_raw_parts(info, count as usize * 4);
                let mut ticks = vec![[0; 5]];
                for core in raw.as_chunks::<4>().0 {
                    let core = [
                        core[0] as u32 as u64 + core[3] as u32 as u64,
                        core[1] as u32 as u64,
                        core[2] as u32 as u64,
                        0,
                        0,
                    ];
                    for (a, b) in ticks[0].iter_mut().zip(core) {
                        *a += b;
                    }
                    ticks.push(core);
                }
                stats.ticks = Some(ticks);
            }
            libc::vm_deallocate(
                libc::mach_task_self_,
                info as usize,
                words as usize * size_of::<libc::integer_t>(),
            );
        }
        let mut vm: libc::vm_statistics64 = std::mem::zeroed();
        let mut words = libc::HOST_VM_INFO64_COUNT;
        if libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&mut vm as *mut libc::vm_statistics64).cast(),
            &mut words,
        ) == 0
            && words >= 38
        {
            let page = libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64;
            stats.memory.wired = Some(vm.wire_count as u64 * page);
            stats.memory.compressed = Some(vm.compressor_page_count as u64 * page);
            stats.memory.app =
                Some(vm.internal_page_count.saturating_sub(vm.purgeable_count) as u64 * page);
            stats.memory.free = Some(vm.free_count as u64 * page);
            stats.memory.cached = Some(vm.external_page_count as u64 * page);
        }
        mach_port_deallocate(libc::mach_task_self_, host);
    }
    stats.memory.pressure = sysctl_u64(c"kern.memorystatus_vm_pressure_level").map(|v| {
        match v {
            1 => "NORMAL",
            2 => "WARNING",
            4 => "CRITICAL",
            _ => "UNKNOWN",
        }
        .into()
    });
    // Only Intel Macs have this, and it never changes.
    stats.frequency = sysctl_u64(c"hw.cpufrequency").map(|hz| hz / 1_000_000);
    stats.nominal = stats.frequency.is_some();
    if stats.frequency.is_none() {
        stats.frequency = super::macos_clock::clock();
    }
    stats.temperature = super::macos_sensors::temperature();
    stats.sensor_status = if stats.temperature.is_some() {
        "SMC / IOHID CPU sensor"
    } else {
        "CPU temperature unavailable via SMC / IOHID"
    }
    .into();
    stats.battery = battery();
    stats.disks = physical_disks();
    stats
}

fn sysctl_u64(name: &std::ffi::CStr) -> Option<u64> {
    let mut value = 0u64;
    let mut len = size_of::<u64>();
    // SAFETY: sysctl writes at most the size of the numeric output buffer.
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u64).cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    matches!(len, 4 | 8).then_some(value)
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> Cf;
    fn IOPSCopyPowerSourcesList(info: Cf) -> Cf;
    fn IOPSGetPowerSourceDescription(info: Cf, source: Cf) -> Cf;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
    fn IORegistryEntrySearchCFProperty(
        entry: u32,
        plane: *const c_char,
        key: Cf,
        allocator: Cf,
        options: u32,
    ) -> Cf;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub(super) fn CFArrayGetCount(array: Cf) -> isize;
    pub(super) fn CFArrayGetValueAtIndex(array: Cf, index: isize) -> Cf;
    fn CFBooleanGetValue(value: Cf) -> bool;
    fn CFBooleanGetTypeID() -> usize;
    pub(super) fn CFStringGetCString(
        value: Cf,
        buffer: *mut c_char,
        size: isize,
        encoding: u32,
    ) -> bool;
    pub(super) fn CFStringGetTypeID() -> usize;
}
fn dictionary_string(dict: Cf, key: &std::ffi::CStr) -> Option<String> {
    let key = cf_key(key)?;
    // SAFETY: caller provides a dictionary; a checked borrowed CFString is copied.
    unsafe {
        let value = CFDictionaryGetValue(dict, key.0);
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let mut text = [0i8; 1024];
        CFStringGetCString(value, text.as_mut_ptr(), text.len() as isize, 0x08000100)
            .then(|| c_text(&text))
    }
}
fn dictionary_bool(dict: Cf, key: &std::ffi::CStr) -> Option<bool> {
    let key = cf_key(key)?;
    // SAFETY: caller provides a dictionary and type is checked before decoding.
    unsafe {
        let value = CFDictionaryGetValue(dict, key.0);
        (!value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID())
            .then(|| CFBooleanGetValue(value))
    }
}
fn battery() -> Option<(u64, String)> {
    // SAFETY: IOPS copy results are owned; descriptions are borrowed from info.
    unsafe {
        let info = OwnedCf(IOPSCopyPowerSourcesInfo());
        if info.0.is_null() {
            return None;
        }
        let list = OwnedCf(IOPSCopyPowerSourcesList(info.0));
        if list.0.is_null() {
            return None;
        }
        let mut percentages = Vec::new();
        let mut charging = false;
        let mut on_ac = false;
        for i in 0..CFArrayGetCount(list.0) {
            let desc = IOPSGetPowerSourceDescription(info.0, CFArrayGetValueAtIndex(list.0, i));
            if desc.is_null() || CFGetTypeID(desc) != CFDictionaryGetTypeID() {
                continue;
            }
            if dictionary_string(desc, c"Type").as_deref() != Some("InternalBattery") {
                continue;
            }
            // Wrap only for the numeric reader; description is not owned here.
            let desc = std::mem::ManuallyDrop::new(OwnedCf(desc));
            if let Some((now, full)) = dictionary_number(&desc, c"Current Capacity")
                .zip(dictionary_number(&desc, c"Max Capacity"))
                && full > 0
            {
                percentages.push((now.saturating_mul(100) / full).min(100));
                on_ac |=
                    dictionary_string(desc.0, c"Power Source State").as_deref() == Some("AC Power");
                charging |= dictionary_bool(desc.0, c"Is Charging").unwrap_or(false);
            }
        }
        (!percentages.is_empty()).then(|| {
            (
                percentages.iter().sum::<u64>() / percentages.len() as u64,
                if charging {
                    "Charging"
                } else if on_ac {
                    if percentages.iter().all(|percent| *percent >= 100) {
                        "Full / AC"
                    } else {
                        // Held below full to spare the battery, or a weak charger.
                        "On AC"
                    }
                } else {
                    "Discharging"
                }
                .into(),
            )
        })
    }
}
fn physical_disks() -> Vec<(String, String, u64, u64)> {
    let mut result = Vec::new();
    // SAFETY: matching consumes the dictionary; RAII releases every service
    // and copied statistics dictionary, including malformed driver results.
    unsafe {
        let matching = IOServiceMatching(c"IOBlockStorageDriver".as_ptr());
        if matching.is_null() {
            return result;
        }
        let mut iterator = 0;
        if IOServiceGetMatchingServices(0, matching, &mut iterator) != 0 {
            return result;
        }
        let iterator = Object(iterator);
        let Some(key) = cf_key(c"Statistics") else {
            return result;
        };
        loop {
            let service = IOIteratorNext(iterator.0);
            if service == 0 {
                break;
            }
            let service = Object(service);
            let stats = OwnedCf(IORegistryEntryCreateCFProperty(
                service.0,
                key.0,
                ptr::null(),
                0,
            ));
            if stats.0.is_null() || CFGetTypeID(stats.0) != CFDictionaryGetTypeID() {
                continue;
            }
            let Some((r, w)) = dictionary_number(&stats, c"Bytes (Read)")
                .zip(dictionary_number(&stats, c"Bytes (Write)"))
            else {
                continue;
            };
            let mut id = 0;
            if IORegistryEntryGetRegistryEntryID(service.0, &mut id) == 0 {
                let name = cf_key(c"BSD Name")
                    .and_then(|key| {
                        let value = OwnedCf(IORegistryEntrySearchCFProperty(
                            service.0,
                            c"IOService".as_ptr(),
                            key.0,
                            ptr::null(),
                            1,
                        ));
                        if value.0.is_null() || CFGetTypeID(value.0) != CFStringGetTypeID() {
                            return None;
                        }
                        let mut name = [0i8; 256];
                        CFStringGetCString(value.0, name.as_mut_ptr(), 256, 0x08000100)
                            .then(|| c_text(&name))
                    })
                    .unwrap_or_else(|| format!("device {id:x}"));
                result.push((id.to_string(), name, r, w));
            }
        }
    }
    result
}
