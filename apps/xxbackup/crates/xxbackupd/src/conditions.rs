//! Whether the computer is in a state for scheduled runs. What cannot be
//! found out is no reason to go without a backup.

use std::process::{Command, Stdio};
use std::time::Duration;

pub trait Sensors {
    fn on_battery(&self) -> Option<bool>;
    /// Whether data on the network costs money.
    fn metered(&self) -> Option<bool>;
    /// How long nobody has used the computer.
    fn idle(&self) -> Option<Duration>;
}

pub struct Computer;

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then_some(text)
}

/// The value of a D-Bus property, without its type.
#[cfg(not(target_os = "macos"))]
fn property(service: &str, path: &str, interface: &str, name: &str) -> Option<String> {
    let args = [
        "--system",
        "--timeout=5",
        "get-property",
        service,
        path,
        interface,
        name,
    ];
    let text = output("busctl", &args)?;
    Some(text.trim().split_once(' ')?.1.to_owned())
}

#[cfg(not(target_os = "macos"))]
fn on_battery(folder: &std::path::Path) -> Option<bool> {
    let read =
        |path: std::path::PathBuf| std::fs::read_to_string(path).map(|text| text.trim().to_owned());
    let (mut mains, mut discharging) = (None, false);
    for supply in std::fs::read_dir(folder).ok()?.flatten() {
        let supply = supply.path();
        // The battery of a mouse says `Device`.
        if read(supply.join("scope")).is_ok_and(|scope| scope == "Device") {
            continue;
        }
        match read(supply.join("type")).ok()?.as_str() {
            "Battery" => {
                discharging |= read(supply.join("status")).is_ok_and(|it| it == "Discharging");
            }
            "Mains" | "USB" => {
                let online = read(supply.join("online")).is_ok_and(|it| it != "0");
                mains = Some(mains.unwrap_or(false) || online);
            }
            _ => {}
        }
    }
    // A computer without a battery may have a socket for USB that is empty.
    Some(discharging && mains != Some(true))
}

#[cfg(not(target_os = "macos"))]
impl Sensors for Computer {
    fn on_battery(&self) -> Option<bool> {
        on_battery("/sys/class/power_supply".as_ref())
    }

    fn metered(&self) -> Option<bool> {
        const NAME: &str = "org.freedesktop.NetworkManager";
        let path = "/org/freedesktop/NetworkManager";
        // 1 is yes and 3 a guess that it is.
        match property(NAME, path, NAME, "Metered")?.as_str() {
            "1" | "3" => Some(true),
            "2" | "4" => Some(false),
            _ => None,
        }
    }

    fn idle(&self) -> Option<Duration> {
        let get = |name| {
            property(
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                name,
            )
        };
        if get("IdleHint")? != "true" {
            return Some(Duration::ZERO);
        }
        let since = Duration::from_micros(get("IdleSinceHint")?.parse().ok()?);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.ok()?.checked_sub(since)
    }
}

#[cfg(target_os = "macos")]
impl Sensors for Computer {
    fn on_battery(&self) -> Option<bool> {
        let text = output("/usr/bin/pmset", &["-g", "ps"])?;
        Some(text.lines().next()?.contains("Battery Power"))
    }

    /// Only a program with a network connection of its own can ask for this.
    fn metered(&self) -> Option<bool> {
        None
    }

    fn idle(&self) -> Option<Duration> {
        let args = ["-c", "IOHIDSystem", "-d", "4", "-r", "-k", "HIDIdleTime"];
        let text = output("/usr/sbin/ioreg", &args)?;
        let line = text.lines().find(|line| line.contains("\"HIDIdleTime\""))?;
        let nanos = line.rsplit('=').next()?.trim().parse().ok()?;
        Some(Duration::from_nanos(nanos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_can_be_asked() {
        // What the answers are depends on it.
        let _ = (Computer.on_battery(), Computer.metered(), Computer.idle());
        #[cfg(target_os = "macos")]
        assert!(Computer.on_battery().is_some() && Computer.idle().is_some());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn supplies() {
        let supply = |files: &[(&str, &str, &str)]| {
            let dir = tempfile::tempdir().unwrap();
            for (supply, name, text) in files {
                std::fs::create_dir_all(dir.path().join(supply)).unwrap();
                std::fs::write(dir.path().join(supply).join(name), text).unwrap();
            }
            on_battery(dir.path())
        };
        let battery = ("BAT0", "type", "Battery\n");
        let empties = ("BAT0", "status", "Discharging\n");
        let mains = ("AC", "type", "Mains\n");
        assert_eq!(supply(&[]), Some(false));
        assert_eq!(supply(&[battery, empties]), Some(true));
        assert_eq!(
            supply(&[battery, empties, mains, ("AC", "online", "0\n")]),
            Some(true)
        );
        assert_eq!(
            supply(&[battery, empties, mains, ("AC", "online", "1\n")]),
            Some(false)
        );
        assert_eq!(
            supply(&[battery, ("BAT0", "status", "Full\n")]),
            Some(false)
        );
        let mouse = ("BAT0", "scope", "Device\n");
        assert_eq!(supply(&[battery, empties, mouse]), Some(false));
    }
}
