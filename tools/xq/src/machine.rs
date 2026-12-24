//! This machine's cores, memory and GPUs, and which of them a job gets (QC-1, QC-4, QB-11).

use x_hosts::cpus::{self, Core};

use crate::config::MachineConfig;
use crate::spec::{Grant, Limits, Needs, size};

/// What jobs on this machine share.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    cores: Vec<Core>,
    mem: u64,
    gpus: u32,
    /// Cores kept free of jobs that ask for cores.
    reserve: u32,
}

impl Machine {
    /// The machine as the system describes it, with xq.toml's `[machine]` on top.
    pub fn detect(config: &MachineConfig) -> Machine {
        let mut cores = cores();
        if let Some(n) = config.cores {
            let n = n as usize;
            // Fewer: the ones `choose` would take first. More: made-up ones, for counting only.
            cores.sort_by_key(|c| std::cmp::Reverse(c.cpus.iter().min().copied()));
            cores.truncate(n);
            for i in cores.len()..n {
                cores.push(Core {
                    cache: "extra".into(),
                    cpus: vec![100_000 + i],
                });
            }
        }
        Machine {
            cores,
            mem: config.mem.as_deref().and_then(size).unwrap_or_else(memory),
            gpus: config.gpus.unwrap_or(0),
            reserve: config.reserve.unwrap_or(0),
        }
    }

    /// All a job may ask for.
    pub fn capacity(&self) -> Needs {
        Needs {
            cores: (self.cores.len() as u32).saturating_sub(self.reserve),
            mem: self.mem,
            gpus: self.gpus,
        }
    }

    /// The cores and GPUs for a job with these limits and needs, beside what `running` jobs have;
    /// or what is missing. `needs` already fits the capacity left.
    pub fn grant(
        &self,
        limits: &Limits,
        needs: &Needs,
        running: &[&Grant],
    ) -> Result<Grant, String> {
        let mut grant = Grant {
            needs: *needs,
            ..Grant::default()
        };
        if let Some(list) = &limits.cpus {
            grant.cpus = cpus::parse_list(list).unwrap_or_default();
        } else if let Some(n) = limits.cores {
            let free: Vec<Core> = self
                .cores
                .iter()
                .filter(|core| {
                    !running
                        .iter()
                        .any(|g| g.cpus.iter().any(|cpu| core.cpus.contains(cpu)))
                })
                .cloned()
                .collect();
            let chosen = cpus::choose(&free, n as usize)
                .ok_or_else(|| format!("{n} cores ({} free)", free.len()))?;
            // Elsewhere there is no pinning: the cores are counted, not assigned.
            if cfg!(target_os = "linux") {
                grant.cpus = chosen;
            }
        }
        grant.gpus = (0..self.gpus)
            .filter(|gpu| !running.iter().any(|g| g.gpus.contains(gpu)))
            .take(needs.gpus as usize)
            .collect();
        Ok(grant)
    }
}

/// What a job takes from the machine's budget: `--cores` reserves the cores it pins.
pub fn needs(limits: &Limits, needs: &Needs) -> Needs {
    Needs {
        cores: needs.cores.max(limits.cores.unwrap_or(0)),
        ..*needs
    }
}

#[cfg(target_os = "linux")]
fn cores() -> Vec<Core> {
    cpus::allowed()
        .and_then(|allowed| cpus::cores(&allowed))
        .unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
fn cores() -> Vec<Core> {
    let n = sysctl(c"hw.physicalcpu").unwrap_or(1) as usize;
    (0..n)
        .map(|cpu| Core {
            cache: String::new(),
            cpus: vec![cpu],
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn memory() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(u64::MAX, |kib| kib << 10)
}

#[cfg(not(target_os = "linux"))]
fn memory() -> u64 {
    sysctl(c"hw.memsize").unwrap_or(u64::MAX)
}

/// An integer the kernel gives by name, of 4 or 8 bytes.
#[cfg(not(target_os = "linux"))]
pub(crate) fn sysctl(name: &std::ffi::CStr) -> Option<u64> {
    let mut value = [0u8; 8];
    let mut size = value.len();
    // SAFETY: writes at most `size` bytes into `value`.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    match (rc, size) {
        (0, 4) => Some(u32::from_ne_bytes(value[..4].try_into().ok()?) as u64),
        (0, 8) => Some(u64::from_ne_bytes(value)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two caches of four cores, two threads each.
    fn machine() -> Machine {
        Machine {
            cores: (0..8)
                .map(|c| Core {
                    cache: (c / 4).to_string(),
                    cpus: vec![c, c + 8],
                })
                .collect(),
            mem: 64 << 30,
            gpus: 2,
            reserve: 2,
        }
    }

    #[test]
    fn this_machine_has_cores_and_memory() {
        let machine = Machine::detect(&MachineConfig::default());
        let all = machine.capacity();
        assert!(
            all.cores >= 1 && all.mem > 1 << 28 && all.gpus == 0,
            "{all:?}"
        );
        let small = Machine::detect(&MachineConfig {
            cores: Some(4),
            mem: Some("2G".into()),
            gpus: Some(1),
            reserve: Some(1),
        });
        assert_eq!(
            small.capacity(),
            Needs {
                cores: 3,
                mem: 2 << 30,
                gpus: 1
            }
        );
    }

    #[test]
    fn running_jobs_get_different_cores_and_gpus() {
        let machine = machine();
        assert_eq!(machine.capacity().cores, 6);
        let limits = Limits {
            cores: Some(3),
            ..Limits::default()
        };
        let need = needs(
            &limits,
            &Needs {
                gpus: 1,
                ..Needs::default()
            },
        );
        assert_eq!(need.cores, 3);
        let first = machine.grant(&limits, &need, &[]).unwrap();
        let second = machine.grant(&limits, &need, &[&first]).unwrap();
        assert_eq!(
            (first.gpus.as_slice(), second.gpus.as_slice()),
            (&[0][..], &[1][..])
        );
        if cfg!(target_os = "linux") {
            assert_eq!(first.cpus, [4, 5, 6, 12, 13, 14]);
            assert!(!second.cpus.iter().any(|c| first.cpus.contains(c)));
            let pinned = Grant {
                cpus: (0..16).collect(),
                ..Grant::default()
            };
            assert!(machine.grant(&limits, &need, &[&pinned]).is_err());
        }
    }
}
