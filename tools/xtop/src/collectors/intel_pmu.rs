//! i915 PMU busy counters. Permission or capability failures are expected;
//! callers fall back to readable DRM fdinfo without escalating privileges.
use crate::history::CounterRate;
use std::{
    fs::{self, File},
    io::Read,
    os::fd::FromRawFd,
    time::{Duration, Instant},
};
#[repr(C)]
struct Attr {
    kind: u32,
    size: u32,
    config: u64,
    period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup: u32,
    bp_type: u32,
    config1: u64,
}
pub(super) struct Engine {
    fd: File,
    rate: CounterRate,
    origin: Instant,
}
impl Engine {
    pub fn discover(pci: &str) -> Vec<Self> {
        let mut engines = Vec::new();
        let Ok(entries) = fs::read_dir("/sys/bus/event_source/devices") else {
            return engines;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name == "i915" && pci == "0000:00:02.0")
                && name != format!("i915_{}", pci.replace(':', "_"))
            {
                continue;
            }
            let root = entry.path();
            let Some(kind) = fs::read_to_string(root.join("type"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
            else {
                continue;
            };
            let cpu = fs::read_to_string(root.join("cpumask"))
                .ok()
                .and_then(|s| s.trim().split([',', '-']).next()?.parse::<i32>().ok())
                .unwrap_or(0);
            let Ok(events) = fs::read_dir(root.join("events")) else {
                continue;
            };
            for e in events.flatten() {
                if !e.file_name().to_string_lossy().ends_with("-busy") {
                    continue;
                }
                let Some(config) = fs::read_to_string(e.path())
                    .ok()
                    .and_then(|s| parse_config(&s))
                else {
                    continue;
                };
                let attr = Attr {
                    kind,
                    size: 64,
                    config,
                    period: 0,
                    sample_type: 0,
                    read_format: 0,
                    flags: 0,
                    wakeup: 0,
                    bp_type: 0,
                    config1: 0,
                };
                // SAFETY: perf_event_attr version 0 is exactly 64 initialized
                // bytes. A successful syscall returns an exclusively owned FD.
                let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr, -1, cpu, -1, 8) };
                if fd >= 0 {
                    engines.push(Self {
                        fd: unsafe { File::from_raw_fd(fd as i32) },
                        rate: CounterRate::default(),
                        origin: Instant::now(),
                    });
                }
            }
        }
        engines
    }
    pub fn sample(&mut self) -> Option<f64> {
        let mut bytes = [0u8; 8];
        let counter = self
            .fd
            .read_exact(&mut bytes)
            .ok()
            .map(|_| u64::from_ne_bytes(bytes));
        self.rate
            .update(self.origin.elapsed(), counter, Duration::from_secs(15))
            .map(|v| (v / 1e9 * 100.0).clamp(0.0, 100.0))
    }
}
fn parse_config(text: &str) -> Option<u64> {
    let value = text.trim().strip_prefix("event=")?;
    if let Some(hex) = value.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_config_is_parsed_without_guessing_unsupported_fields() {
        assert_eq!(parse_config("event=0x100\n"), Some(256));
        assert!(parse_config("config=5").is_none());
    }
}
