//! When a job may start beyond its turn (plan.md QB-5, QB-6): time windows and conditions.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use x_time::jiff::Zoned;
use x_time::jiff::civil::time;

use crate::spec::size;

// ------------------------------------------------------------------------------------------- windows

/// `01:00-07:00`, in minutes since midnight. It may pass midnight: `22:00-06:00`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    from: u16,
    to: u16,
}

impl Window {
    pub fn parse(text: &str) -> Result<Window, String> {
        let bad = || format!("window {text}: give two times, as 01:00-07:00");
        let minutes = |text: &str| -> Option<u16> {
            let (hour, minute) = text.trim().split_once(':')?;
            let (hour, minute): (u16, u16) = (hour.parse().ok()?, minute.parse().ok()?);
            (hour < 24 && minute < 60 || (hour, minute) == (24, 0)).then_some(hour * 60 + minute)
        };
        let (from, to) = text.split_once('-').ok_or_else(bad)?;
        let window = Window {
            from: minutes(from).ok_or_else(bad)? % 1440,
            to: minutes(to).ok_or_else(bad)?,
        };
        if window.from == window.to % 1440 {
            return Err(bad());
        }
        Ok(window)
    }

    pub fn open(&self, now: &Zoned) -> bool {
        let minute = now.hour() as u16 * 60 + now.minute() as u16;
        if self.from < self.to {
            (self.from..self.to).contains(&minute)
        } else {
            minute >= self.from || minute < self.to
        }
    }

    /// When it next opens (if it is closed) or closes (if it is open), in ms since 1970.
    pub fn change_ms(&self, now: &Zoned) -> i64 {
        let at = if self.open(now) { self.to } else { self.from } % 1440;
        let at = time((at / 60) as i8, (at % 60) as i8, 0, 0);
        [now.date(), now.date().tomorrow().unwrap_or(now.date())]
            .iter()
            .filter_map(|day| day.to_datetime(at).to_zoned(now.time_zone().clone()).ok())
            .find(|time| time > now)
            .map_or(i64::MAX - 1, |time| time.timestamp().as_millisecond())
    }
}

// ---------------------------------------------------------------------------------------- conditions

/// Something about the machine that a job waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// On mains power.
    Power,
    /// Nobody has used the desktop for this long.
    Idle(Duration),
    /// The load average over a minute is below this.
    Load(f64),
    /// The disk that holds a path has more than this free.
    Free(String, u64),
    Exists(String),
    /// A host answers over ssh.
    Host(String),
    /// The CPU is cooler than this, in °C.
    Cool(f32),
}

/// `cool` alone.
const COOL: f32 = 70.0;

impl Condition {
    pub fn parse(text: &str) -> Result<Condition, String> {
        let text = text.trim();
        let bad = |what: &str| format!("when {text}: {what}");
        let (name, value) = match text.find([':', '<', '>']) {
            Some(at) => (&text[..at], text[at + 1..].trim()),
            None => (text, ""),
        };
        let path = |path: &str| {
            if Path::new(path).is_absolute() {
                Ok(path.to_string())
            } else {
                Err(bad("give a full path"))
            }
        };
        match name.trim() {
            "power" if value.is_empty() => Ok(Condition::Power),
            "idle" => match x_time::parse_duration(value) {
                Ok(limit) => Ok(Condition::Idle(limit)),
                Err(_) => Err(bad("give how long, as idle:10m")),
            },
            "load" => match value.parse::<f64>() {
                Ok(limit) if limit > 0.0 && text.contains('<') => Ok(Condition::Load(limit)),
                _ => Err(bad("give the most, as load<4")),
            },
            "free" => match value.split_once('>') {
                Some((folder, least)) => {
                    let least = size(least.trim()).ok_or_else(|| bad("give a size, as 50G"))?;
                    Ok(Condition::Free(path(folder.trim())?, least))
                }
                None => Err(bad("give a folder and a size, as free:/data>50G")),
            },
            "exists" if !value.is_empty() => Ok(Condition::Exists(path(value)?)),
            "host" if !value.is_empty() => Ok(Condition::Host(value.into())),
            "cool" if value.is_empty() => Ok(Condition::Cool(COOL)),
            "cool" => match value.parse::<f32>() {
                Ok(limit) if limit > 0.0 => Ok(Condition::Cool(limit)),
                _ => Err(bad("give degrees Celsius, as cool:70")),
            },
            _ => Err(bad(
                "give power, idle:10m, load<4, free:/data>50G, exists:PATH, host:NAME or cool",
            )),
        }
    }

    /// Why it can never hold on this machine, if so.
    pub fn never(&self) -> Option<String> {
        match self {
            Condition::Cool(_) if temperature().is_none() => {
                Some("cool: this system does not give the CPU's temperature".into())
            }
            _ => None,
        }
    }

    /// Whether it holds now; if not, why. It may run a program, or ask another machine.
    pub fn check(&self, hosts: &[x_hosts::Host], ssh: &Path) -> Result<(), String> {
        match self {
            Condition::Power => match on_mains() {
                true => Ok(()),
                false => Err("on battery".into()),
            },
            Condition::Idle(limit) => {
                let idle = idle().ok_or("this system does not say when it is idle")?;
                if idle >= *limit {
                    Ok(())
                } else {
                    Err(format!("used {} ago", x_time::format_short(idle)))
                }
            }
            Condition::Load(limit) => {
                let mut load = [0f64; 1];
                // SAFETY: getloadavg writes as many numbers as it is told, one.
                if unsafe { libc::getloadavg(load.as_mut_ptr(), 1) } != 1 {
                    return Err("this system does not give its load".into());
                }
                if load[0] < *limit {
                    Ok(())
                } else {
                    Err(format!("the load is {:.1}", load[0]))
                }
            }
            Condition::Free(path, least) => {
                let free = free(path).map_err(|e| format!("{path}: {e}"))?;
                if free > *least {
                    Ok(())
                } else {
                    Err(format!("{} free", x_term::fmt::size(free)))
                }
            }
            Condition::Exists(path) => match std::fs::metadata(path) {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err("it does not exist".into())
                }
                Err(e) => Err(e.to_string()),
            },
            Condition::Host(name) => {
                let host = hosts
                    .iter()
                    .find(|h| h.name == *name)
                    .ok_or("hosts.toml does not name it")?;
                if host.is_local() || crate::remote::answers(host, ssh) {
                    Ok(())
                } else {
                    Err("it does not answer".into())
                }
            }
            Condition::Cool(limit) => {
                let now = temperature().ok_or("this system does not give the CPU's temperature")?;
                if now < *limit {
                    Ok(())
                } else {
                    Err(format!("the CPU has {now:.0} °C"))
                }
            }
        }
    }
}

/// `power,idle:10m` to conditions as the daemon checks them: paths made full from `folder`.
pub fn conditions(text: &str, folder: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let full = |path: &str| match path.strip_prefix("~/").zip(std::env::var_os("HOME")) {
            Some((rest, home)) => Path::new(&home).join(rest).display().to_string(),
            None => folder.join(path).display().to_string(),
        };
        let part = match part.split_once(':') {
            Some(("exists", path)) if !path.is_empty() => format!("exists:{}", full(path)),
            Some(("free", rest)) => match rest.split_once('>') {
                Some((path, least)) => format!("free:{}>{least}", full(path.trim())),
                None => part.into(),
            },
            _ => part.into(),
        };
        Condition::parse(&part)?;
        out.push(part);
    }
    Ok(out)
}

/// A program's output, if it can be run and succeeds.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A machine without a battery is always on mains power.
fn on_mains() -> bool {
    if cfg!(target_os = "macos") {
        return output("pmset", &["-g", "batt"]).is_none_or(|t| !t.contains("'Battery Power'"));
    }
    supplies(Path::new("/sys/class/power_supply"))
}

fn supplies(folder: &Path) -> bool {
    let read = |path: std::path::PathBuf| {
        std::fs::read_to_string(path).map_or_else(|_| String::new(), |t| t.trim().to_string())
    };
    let mut battery = false;
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        // A wireless mouse's battery is not the machine's.
        if read(path.join("scope")) == "Device" {
            continue;
        }
        if read(path.join("type")) == "Battery" {
            battery |= read(path.join("status")) == "Discharging";
        } else if read(path.join("online")) == "1" {
            return true;
        }
    }
    !battery
}

/// How long since somebody used the keyboard or the mouse.
fn idle() -> Option<Duration> {
    if cfg!(target_os = "macos") {
        let text = output("ioreg", &["-c", "IOHIDSystem", "-d", "4", "-r", "-w", "0"])?;
        let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
        let ns: u64 = line.split('=').nth(1)?.trim().parse().ok()?;
        return Some(Duration::from_nanos(ns));
    }
    let text = output(
        "loginctl",
        &["show", "-p", "IdleHint", "-p", "IdleSinceHint"],
    )?;
    let now = std::time::UNIX_EPOCH.elapsed().ok()?;
    logind_idle(&text, now)
}

/// logind's word: whether every session is idle, and since when (µs since 1970).
fn logind_idle(text: &str, now: Duration) -> Option<Duration> {
    let value = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
    };
    match value("IdleHint")? {
        "yes" => {
            let since = Duration::from_micros(value("IdleSinceHint")?.trim().parse().ok()?);
            Some(now.saturating_sub(since))
        }
        _ => Some(Duration::ZERO),
    }
}

fn free(path: &str) -> std::io::Result<u64> {
    let path = std::ffi::CString::new(path)?;
    // SAFETY: statvfs writes one struct of plain numbers.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[allow(clippy::unnecessary_cast)] // The types differ between systems.
        Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
}

/// The hottest CPU sensor.
fn temperature() -> Option<f32> {
    let mut hottest: Option<f32> = None;
    for chip in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let path = chip.path();
        let name = std::fs::read_to_string(path.join("name")).unwrap_or_default();
        if !matches!(
            name.trim(),
            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"
        ) {
            continue;
        }
        for sensor in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            let file = sensor.file_name();
            let file = file.to_string_lossy();
            if file.starts_with("temp")
                && file.ends_with("_input")
                && let Ok(text) = std::fs::read_to_string(sensor.path())
                && let Ok(milli) = text.trim().parse::<f32>()
            {
                hottest = Some(hottest.map_or(milli / 1000.0, |h| h.max(milli / 1000.0)));
            }
        }
    }
    hottest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Zoned {
        text.parse().unwrap()
    }

    #[test]
    fn windows_open_and_close() {
        let night = Window::parse("01:00-07:00").unwrap();
        let noon = at("2026-12-23T12:00:00-05:00[America/New_York]");
        let two = at("2026-12-24T02:00:00-05:00[America/New_York]");
        assert!(!night.open(&noon) && night.open(&two));
        let ms = |t: &str| at(t).timestamp().as_millisecond();
        assert_eq!(
            night.change_ms(&noon),
            ms("2026-12-24T01:00:00-05:00[America/New_York]")
        );
        assert_eq!(
            night.change_ms(&two),
            ms("2026-12-24T07:00:00-05:00[America/New_York]")
        );
        let late = Window::parse("22:00-24:00").unwrap();
        assert!(!late.open(&noon));
        let over = Window::parse("22:00-06:00").unwrap();
        assert!(over.open(&two) && !over.open(&noon));
        for bad in [
            "",
            "1-2",
            "25:00-07:00",
            "01:00-01:00",
            "01:00",
            "00:00-24:00",
        ] {
            assert!(Window::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn conditions_are_read_and_checked() {
        let folder = tempfile::tempdir().unwrap();
        let read = |text: &str| conditions(text, folder.path());
        let all = read("power, idle:10m,load<4,free:.>50G,exists:x,host:apollo,cool,cool:80");
        assert_eq!(all.unwrap().len(), 8);
        for bad in [
            "sun", "idle", "load:4", "load<x", "free:/x", "exists:", "cool:x",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        let holds = |text: &str| {
            let text = &read(text).unwrap()[0];
            Condition::parse(text)
                .unwrap()
                .check(&[], Path::new("/nonexistent"))
        };
        assert!(holds("exists:x").is_err());
        std::fs::write(folder.path().join("x"), "").unwrap();
        assert_eq!(holds("exists:x"), Ok(()));
        assert_eq!(holds("free:.>1"), Ok(()));
        assert!(holds("free:.>900000T").unwrap_err().contains("free"));
        assert_eq!(holds("load<100000"), Ok(()));
        assert!(holds("host:apollo").is_err());
    }

    #[test]
    fn mains_and_idleness_are_understood() {
        let folder = tempfile::tempdir().unwrap();
        let supply = |name: &str, files: &[(&str, &str)]| {
            let path = folder.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            for (file, text) in files {
                std::fs::write(path.join(file), text).unwrap();
            }
        };
        assert!(supplies(folder.path()));
        supply(
            "mouse",
            &[
                ("type", "Battery\n"),
                ("scope", "Device\n"),
                ("status", "Discharging\n"),
            ],
        );
        assert!(supplies(folder.path()));
        supply(
            "BAT0",
            &[("type", "Battery\n"), ("status", "Discharging\n")],
        );
        supply("AC", &[("type", "Mains\n"), ("online", "0\n")]);
        assert!(!supplies(folder.path()));
        supply("AC", &[("online", "1\n")]);
        assert!(supplies(folder.path()));

        let now = Duration::from_secs(1000);
        let text = "IdleHint=yes\nIdleSinceHint=400000000\n";
        assert_eq!(logind_idle(text, now), Some(Duration::from_secs(600)));
        assert_eq!(
            logind_idle("IdleHint=no\nIdleSinceHint=5\n", now),
            Some(Duration::ZERO)
        );
        assert_eq!(logind_idle("", now), None);
    }
}
