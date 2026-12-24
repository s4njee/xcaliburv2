//! How hard the machine struggles (plan.md QC-6): Linux's pressure stall information, and what
//! macOS says of its memory.

use std::path::PathBuf;

/// Percent of the last ten seconds in which something waited for it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Pressure {
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
}

/// `XCAL_XQ_PRESSURE` is a folder to read instead of `/proc/pressure`, for tests.
fn folder() -> Option<PathBuf> {
    std::env::var_os("XCAL_XQ_PRESSURE")
        .map(PathBuf::from)
        .or_else(|| cfg!(target_os = "linux").then(|| "/proc/pressure".into()))
}

/// The pressure is made up, for a test: it need not wait for real changes.
pub(crate) fn pretended() -> bool {
    std::env::var_os("XCAL_XQ_PRESSURE").is_some()
}

pub(crate) fn now() -> Pressure {
    let Some(folder) = folder() else {
        return Pressure {
            cpu: None,
            memory: memory_level(),
        };
    };
    let read = |name: &str| some(&std::fs::read_to_string(folder.join(name)).ok()?);
    Pressure {
        cpu: read("cpu"),
        memory: read("memory"),
    }
}

/// `some avg10=1.23 avg60=…`
fn some(text: &str) -> Option<f64> {
    let line = text.lines().find_map(|l| l.strip_prefix("some "))?;
    let value = line.split(' ').find_map(|w| w.strip_prefix("avg10="))?;
    value.parse().ok()
}

/// macOS has three levels: normal, warning, critical.
#[cfg(target_os = "macos")]
fn memory_level() -> Option<f64> {
    match crate::machine::sysctl(c"kern.memorystatus_vm_pressure_level")? {
        4.. => Some(100.0),
        2 | 3 => Some(50.0),
        _ => Some(0.0),
    }
}

#[cfg(not(target_os = "macos"))]
fn memory_level() -> Option<f64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_is_read() {
        let text = "some avg10=12.50 avg60=3.00 avg300=1.00 total=9\nfull avg10=1.00 total=1\n";
        assert_eq!(some(text), Some(12.5));
        assert_eq!(some("full avg10=1.00"), None);
        if cfg!(target_os = "macos") {
            assert!(now().memory.is_some());
        }
    }
}
