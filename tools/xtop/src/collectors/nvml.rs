//! Optional runtime NVML. Missing libraries, symbols and device capabilities
//! leave individual readings unavailable and never prevent xtop from starting.
use super::linux::Reading;
use crate::model::{Gpu, safe_text};
use libloading::Library;
use std::{
    ffi::{CStr, c_char, c_void},
    mem,
};
type Device = *mut c_void;
#[repr(C)]
#[derive(Default)]
struct Util {
    gpu: u32,
    memory: u32,
}
#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}
#[repr(C)]
struct Pci {
    legacy: [c_char; 16],
    domain: u32,
    bus: u32,
    device: u32,
    device_id: u32,
    subsystem: u32,
    bus_id: [c_char; 32],
}
pub(super) struct Nvml {
    library: Library,
}
impl Nvml {
    pub fn load() -> Option<Self> {
        Self::load_library(std::ffi::OsStr::new("libnvidia-ml.so.1"))
    }
    fn load_library(path: &std::ffi::OsStr) -> Option<Self> {
        // SAFETY: only known NVML library names are loaded; every symbol below
        // has the ABI documented in NVIDIA's public nvml.h.
        let library = unsafe { Library::new(path) }.ok()?;
        let init =
            unsafe { library.get::<unsafe extern "C" fn() -> i32>(b"nvmlInit_v2\0") }.ok()?;
        if unsafe { init() } != 0 {
            return None;
        }
        Some(Self { library })
    }
    unsafe fn function<T: Copy>(&self, name: &[u8]) -> Option<T> {
        // SAFETY: callers choose the signature matching the named NVML export.
        unsafe { self.library.get::<T>(name).ok().map(|symbol| *symbol) }
    }
    pub fn sample(&self) -> Vec<Reading> {
        let mut result = Vec::new();
        unsafe {
            let Some(count) =
                self.function::<unsafe extern "C" fn(*mut u32) -> i32>(b"nvmlDeviceGetCount_v2\0")
            else {
                return result;
            };
            let Some(handle) = self.function::<unsafe extern "C" fn(u32, *mut Device) -> i32>(
                b"nvmlDeviceGetHandleByIndex_v2\0",
            ) else {
                return result;
            };
            let mut n = 0;
            if count(&mut n) != 0 {
                return result;
            }
            for index in 0..n.min(128) {
                let mut device = std::ptr::null_mut();
                if handle(index, &mut device) != 0 || device.is_null() {
                    continue;
                }
                let mut gpu = Gpu {
                    name: self
                        .string(device, b"nvmlDeviceGetName\0")
                        .unwrap_or_else(|| format!("NVIDIA {index}")),
                    status: "NVML".into(),
                    ..Default::default()
                };
                let mut util = Util::default();
                if let Some(f) = self.function::<unsafe extern "C" fn(Device, *mut Util) -> i32>(
                    b"nvmlDeviceGetUtilizationRates\0",
                ) && f(device, &mut util) == 0
                {
                    gpu.utilization = (util.gpu <= 100).then_some(util.gpu as u64);
                }
                let mut memory = Memory::default();
                if let Some(f) = self.function::<unsafe extern "C" fn(Device, *mut Memory) -> i32>(
                    b"nvmlDeviceGetMemoryInfo\0",
                ) && f(device, &mut memory) == 0
                {
                    gpu.memory_used = Some(memory.used);
                    gpu.memory_total = Some(memory.total);
                }
                gpu.temperature_c = self
                    .query(device, b"nvmlDeviceGetTemperature\0", Some(0))
                    .map(|v| v as f64);
                gpu.power_w = self
                    .query(device, b"nvmlDeviceGetPowerUsage\0", None)
                    .map(|v| v as f64 / 1000.0);
                gpu.clock_mhz = self
                    .query(device, b"nvmlDeviceGetClockInfo\0", Some(0))
                    .map(|v| v as u64);
                gpu.encoder = self.engine(device, b"nvmlDeviceGetEncoderUtilization\0");
                gpu.decoder = self.engine(device, b"nvmlDeviceGetDecoderUtilization\0");
                let mut pci: Pci = mem::zeroed();
                let key = if let Some(f) = self
                    .function::<unsafe extern "C" fn(Device, *mut Pci) -> i32>(
                        b"nvmlDeviceGetPciInfo_v3\0",
                    )
                    && f(device, &mut pci) == 0
                {
                    pci.bus_id[31] = 0;
                    let function = CStr::from_ptr(pci.bus_id.as_ptr())
                        .to_string_lossy()
                        .rsplit('.')
                        .next()
                        .and_then(|f| f.parse::<u8>().ok())
                        .unwrap_or(0);
                    format!(
                        "{:04x}:{:02x}:{:02x}.{function}",
                        pci.domain, pci.bus, pci.device
                    )
                } else {
                    self.string(device, b"nvmlDeviceGetUUID\0")
                        .unwrap_or_else(|| format!("nvml:{index}"))
                };
                if gpu.utilization.is_none() {
                    gpu.status = "NVML utilization unavailable for this device".into();
                }
                result.push(Reading { key, gpu });
            }
        }
        result
    }
    unsafe fn string(&self, device: Device, name: &[u8]) -> Option<String> {
        let f = unsafe {
            self.function::<unsafe extern "C" fn(Device, *mut c_char, u32) -> i32>(name)
        }?;
        let mut buffer = [0 as c_char; 128];
        if unsafe { f(device, buffer.as_mut_ptr(), buffer.len() as u32) } != 0 {
            return None;
        }
        buffer[127] = 0;
        Some(safe_text(
            &unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy(),
        ))
    }
    unsafe fn query(&self, device: Device, name: &[u8], kind: Option<u32>) -> Option<u32> {
        let mut out = 0;
        let status = if let Some(kind) = kind {
            let f = unsafe {
                self.function::<unsafe extern "C" fn(Device, u32, *mut u32) -> i32>(name)
            }?;
            unsafe { f(device, kind, &mut out) }
        } else {
            let f =
                unsafe { self.function::<unsafe extern "C" fn(Device, *mut u32) -> i32>(name) }?;
            unsafe { f(device, &mut out) }
        };
        (status == 0).then_some(out)
    }
    unsafe fn engine(&self, device: Device, name: &[u8]) -> Option<u64> {
        let f = unsafe {
            self.function::<unsafe extern "C" fn(Device, *mut u32, *mut u32) -> i32>(name)
        }?;
        let mut out = 0;
        let mut period = 0;
        (unsafe { f(device, &mut out, &mut period) } == 0 && out <= 100).then_some(out as u64)
    }
}
impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            if let Some(f) = self.function::<unsafe extern "C" fn() -> i32>(b"nvmlShutdown\0") {
                f();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_nvml_abi_reports_exact_values_and_units() {
        let dir = std::env::temp_dir().join(format!("xtop-nvml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nvml.so");
        let output = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&path)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/nvml.c"
            ))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let nvml = Nvml::load_library(path.as_os_str()).unwrap();
        let readings = nvml.sample();
        assert_eq!(readings.len(), 1);
        let gpu = &readings[0].gpu;
        assert_eq!(gpu.utilization, Some(37));
        assert_eq!(gpu.memory_used, Some(8 << 30));
        assert_eq!(gpu.memory_total, Some(32 << 30));
        assert_eq!(gpu.temperature_c, Some(64.0));
        assert_eq!(gpu.power_w, Some(123.0));
        assert_eq!(gpu.clock_mhz, Some(1400));
        assert_eq!(gpu.encoder, Some(25));
        assert_eq!(gpu.decoder, Some(11));
        assert_eq!(readings[0].key, "0000:12:02.3");
        drop(nvml);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
