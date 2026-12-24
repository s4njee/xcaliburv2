//! Read-only, capability-dependent CPU temperature sensors. No helper process
//! or elevation. Private HID exports are resolved dynamically for older macOS.
use super::macos::*;
use std::{
    cell::OnceCell,
    ffi::{CStr, c_void},
    mem, ptr,
};

type Cf = *const c_void;
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceGetMatchingService(port: u32, matching: Cf) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connection: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input: Cf,
        size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFNumberCreate(allocator: Cf, kind: i32, value: Cf) -> Cf;
    fn CFDictionaryCreate(
        allocator: Cf,
        keys: *const Cf,
        values: *const Cf,
        count: isize,
        key_callbacks: Cf,
        value_callbacks: Cf,
    ) -> Cf;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}
#[repr(C)]
#[derive(Default)]
struct SmcData {
    key: u32,
    version: [u8; 8],
    limits: [u32; 4],
    size: u32,
    kind: u32,
    attributes: u32,
    result: u8,
    status: u8,
    command: u8,
    padding: u8,
    index: u32,
    bytes: [u8; 32],
}
struct Smc {
    connection: u32,
    /// The temperatures of Apple Silicon's cores.
    cores: Vec<[u8; 4]>,
}
impl Smc {
    fn new() -> Option<Self> {
        const _: () = assert!(mem::size_of::<SmcData>() == 80);
        // SAFETY: matching consumes its dictionary, service right is scoped;
        // IOServiceOpen returns a separately owned connection on success.
        #[allow(deprecated)]
        unsafe {
            let matching = IOServiceMatching(c"AppleSMC".as_ptr());
            if matching.is_null() {
                return None;
            }
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                return None;
            }
            let service = Object(service);
            let mut connection = 0;
            if IOServiceOpen(service.0, libc::mach_task_self_, 0, &mut connection) != 0 {
                return None;
            }
            let mut smc = Self {
                connection,
                cores: Vec::new(),
            };
            // On Intel `Tp` is the power supply.
            if cfg!(target_arch = "aarch64") {
                smc.cores = [*b"Te", *b"Tp"]
                    .into_iter()
                    .flat_map(|prefix| smc.keys(prefix))
                    .filter(|key| smc.read(*key).is_some())
                    .collect();
            }
            Some(smc)
        }
    }

    fn key_at(&self, index: u32) -> Option<[u8; 4]> {
        let output = self.call(&SmcData {
            command: 8,
            index,
            ..Default::default()
        })?;
        Some(output.key.to_be_bytes())
    }

    /// The keys that begin so. There are thousands, sorted, and asking for each takes long.
    fn keys(&self, prefix: [u8; 2]) -> Vec<[u8; 4]> {
        let Some(output) = self.raw(*b"#KEY") else {
            return Vec::new();
        };
        let count = u32::from_be_bytes([
            output.bytes[0],
            output.bytes[1],
            output.bytes[2],
            output.bytes[3],
        ]);
        let first = first_of(count.min(65_536), prefix, |index| self.key_at(index));
        (first..count)
            .map_while(|index| self.key_at(index))
            .take_while(|key| key.starts_with(&prefix))
            .take(64)
            .collect()
    }

    fn hottest_core(&self) -> Option<f64> {
        (self.cores.iter())
            .filter_map(|key| self.read(*key))
            .reduce(f64::max)
    }
    fn read(&self, key: [u8; 4]) -> Option<f64> {
        let output = self.raw(key)?;
        // A sensor that is off says zero.
        decode(output.kind, &output.bytes).filter(|celsius| *celsius > 0.0)
    }
    /// The value of a key, with its type.
    fn raw(&self, key: [u8; 4]) -> Option<SmcData> {
        let mut input = SmcData {
            key: u32::from_be_bytes(key),
            command: 9,
            ..Default::default()
        };
        let info = self.call(&input)?;
        if info.size == 0 || info.size > 32 {
            return None;
        }
        input.size = info.size;
        input.command = 5;
        let mut output = self.call(&input)?;
        output.kind = info.kind;
        Some(output)
    }
    fn call(&self, input: &SmcData) -> Option<SmcData> {
        let mut output = SmcData::default();
        let mut size = mem::size_of::<SmcData>();
        // SAFETY: selector 2's documented SMC ABI uses two 80-byte buffers.
        let result = unsafe {
            IOConnectCallStructMethod(
                self.connection,
                2,
                (input as *const SmcData).cast(),
                mem::size_of::<SmcData>(),
                (&mut output as *mut SmcData).cast(),
                &mut size,
            )
        };
        (result == 0 && size == mem::size_of::<SmcData>() && output.result == 0).then_some(output)
    }
}
impl Drop for Smc {
    fn drop(&mut self) {
        unsafe {
            IOServiceClose(self.connection);
        }
    }
}
/// The first index whose key is not before this prefix.
fn first_of(count: u32, prefix: [u8; 2], key: impl Fn(u32) -> Option<[u8; 4]>) -> u32 {
    let (mut low, mut high) = (0, count);
    while low < high {
        let middle = low + (high - low) / 2;
        if key(middle).is_some_and(|key| key[..2] < prefix[..]) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}
fn decode(kind: u32, bytes: &[u8; 32]) -> Option<f64> {
    let value = match kind.to_be_bytes() {
        [b's', b'p', b'7', b'8'] => i16::from_be_bytes([bytes[0], bytes[1]]) as f64 / 256.0,
        [b'f', b'l', b't', b' '] => f32::from_le_bytes(bytes[..4].try_into().ok()?) as f64,
        _ => return None,
    };
    (value.is_finite() && (0.0..150.0).contains(&value)).then_some(value)
}
struct Library(*mut c_void);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}
struct Hid {
    _client: OwnedCf,
    services: OwnedCf,
    indices: Vec<isize>,
    event: unsafe extern "C" fn(Cf, i64, i32, i64) -> Cf,
    value: unsafe extern "C" fn(Cf, i32) -> f64,
    _library: Library,
}
impl Hid {
    fn new() -> Option<Self> {
        // SAFETY: all resolved symbols use the native IOHID ABI. CF ownership
        // stays on this sampler thread and the library outlives its objects.
        unsafe {
            let library = Library(libc::dlopen(
                c"/System/Library/Frameworks/IOKit.framework/IOKit".as_ptr(),
                libc::RTLD_LAZY,
            ));
            if library.0.is_null() {
                return None;
            }
            let symbol = |name: &CStr| {
                let p = libc::dlsym(library.0, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            let create: unsafe extern "C" fn(Cf) -> Cf =
                mem::transmute(symbol(c"IOHIDEventSystemClientCreate")?);
            let matching: unsafe extern "C" fn(Cf, Cf) -> i32 =
                mem::transmute(symbol(c"IOHIDEventSystemClientSetMatching")?);
            let services: unsafe extern "C" fn(Cf) -> Cf =
                mem::transmute(symbol(c"IOHIDEventSystemClientCopyServices")?);
            let property: unsafe extern "C" fn(Cf, Cf) -> Cf =
                mem::transmute(symbol(c"IOHIDServiceClientCopyProperty")?);
            let event: unsafe extern "C" fn(Cf, i64, i32, i64) -> Cf =
                mem::transmute(symbol(c"IOHIDServiceClientCopyEvent")?);
            let value: unsafe extern "C" fn(Cf, i32) -> f64 =
                mem::transmute(symbol(c"IOHIDEventGetFloatValue")?);
            let client = OwnedCf(create(ptr::null()));
            if client.0.is_null() {
                return None;
            }
            let keys = [cf_key(c"PrimaryUsagePage")?, cf_key(c"PrimaryUsage")?];
            let values = [65280i32, 5];
            let numbers =
                values.map(|v| OwnedCf(CFNumberCreate(ptr::null(), 3, (&v as *const i32).cast())));
            if numbers.iter().any(|n| n.0.is_null()) {
                return None;
            }
            let dict = OwnedCf(CFDictionaryCreate(
                ptr::null(),
                [keys[0].0, keys[1].0].as_ptr(),
                [numbers[0].0, numbers[1].0].as_ptr(),
                2,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ));
            if dict.0.is_null() {
                return None;
            }
            matching(client.0, dict.0);
            let services = OwnedCf(services(client.0));
            if services.0.is_null() {
                return None;
            }
            let product = cf_key(c"Product")?;
            let mut indices = Vec::new();
            for i in 0..CFArrayGetCount(services.0) {
                let name = OwnedCf(property(CFArrayGetValueAtIndex(services.0, i), product.0));
                if name.0.is_null() || CFGetTypeID(name.0) != CFStringGetTypeID() {
                    continue;
                }
                let mut text = [0i8; 256];
                if !CFStringGetCString(name.0, text.as_mut_ptr(), 256, 0x08000100) {
                    continue;
                }
                let name = CStr::from_ptr(text.as_ptr()).to_string_lossy();
                if name.starts_with("pACC MTR Temp Sensor")
                    || name.starts_with("eACC MTR Temp Sensor")
                {
                    indices.push(i);
                }
            }
            Some(Self {
                _client: client,
                services,
                indices,
                event,
                value,
                _library: library,
            })
        }
    }
    fn temperature(&self) -> Option<f64> {
        self.indices
            .iter()
            .filter_map(|&i| unsafe {
                let event = OwnedCf((self.event)(
                    CFArrayGetValueAtIndex(self.services.0, i),
                    15,
                    0,
                    0,
                ));
                if event.0.is_null() {
                    return None;
                }
                let value = (self.value)(event.0, 15 << 16);
                (value.is_finite() && (0.0..150.0).contains(&value)).then_some(value)
            })
            .reduce(f64::max)
    }
}
thread_local! {static HID:OnceCell<Option<Hid>>=const{OnceCell::new()};static SMC:OnceCell<Option<Smc>>=const{OnceCell::new()};}
/// How long a temperature is good for. Apple Silicon has dozens of sensors, and asking them all
/// can take tens of milliseconds, more than the rest of a sample.
const FRESH: std::time::Duration = std::time::Duration::from_secs(3);

pub(super) fn temperature() -> Option<f64> {
    type Reading = (std::time::Duration, Option<f64>);
    thread_local! {static LAST: std::cell::Cell<Option<Reading>> = const { std::cell::Cell::new(None) };}
    let now = continuous_time()?;
    if let Some((at, value)) = LAST.get()
        && now.saturating_sub(at) < FRESH
    {
        return value;
    }
    let value = read_temperature();
    LAST.set(Some((now, value)));
    value
}

fn read_temperature() -> Option<f64> {
    if let Some(value) = HID.with(|cell| {
        cell.get_or_init(Hid::new)
            .as_ref()
            .and_then(Hid::temperature)
    }) {
        return Some(value);
    }
    SMC.with(|cell| {
        cell.get_or_init(Smc::new).as_ref().and_then(|s| {
            if let Some(core) = s.hottest_core() {
                return Some(core);
            }
            [*b"TC0P", *b"TC0D", *b"TC0F", *b"Tp0T"]
                .into_iter()
                .find_map(|key| s.read(key))
        })
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_are_found_by_their_first_letters() {
        let keys = [*b"#KEY", *b"TB0T", *b"Te05", *b"Tp01", *b"Tp05", *b"Ts0P"];
        let find = |prefix| first_of(6, prefix, |index| keys.get(index as usize).copied());
        assert_eq!(
            [find(*b"Te"), find(*b"Tp"), find(*b"Tq"), find(*b"Tz")],
            [2, 3, 5, 6]
        );
    }
    #[test]
    fn smc_temperature_types_have_checked_units_and_bounds() {
        let mut b = [0; 32];
        b[..2].copy_from_slice(&[42, 128]);
        assert_eq!(decode(u32::from_be_bytes(*b"sp78"), &b), Some(42.5));
        b[..4].copy_from_slice(&50.25f32.to_le_bytes());
        assert_eq!(decode(u32::from_be_bytes(*b"flt "), &b), Some(50.25));
        b[..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode(u32::from_be_bytes(*b"flt "), &b).is_none());
    }
}
