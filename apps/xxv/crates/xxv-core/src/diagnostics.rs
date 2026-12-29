//! The report is assembled from typed events. Free-form logs never enter it.

use std::{collections::VecDeque, fmt::Write, time::Instant};

use crate::session::{EndReason, Event, Stage, Update};
pub use xv_ctl::viewer::{GraphicsAdapter, RouteKind};

const RECENT_EVENTS: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LauncherEvent {
    Opened,
    InventoryLoaded,
    InventoryUnavailable,
    ViewerStarted,
    ViewerLaunchFailed,
}

impl LauncherEvent {
    fn label(self) -> &'static str {
        match self {
            Self::Opened => "Launcher opened",
            Self::InventoryLoaded => "Machine inventory loaded",
            Self::InventoryUnavailable => "Machine inventory unavailable",
            Self::ViewerStarted => "Viewer process started",
            Self::ViewerLaunchFailed => "Viewer process failed to start",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Record {
    Launcher(LauncherEvent),
    Stage(Stage),
    WaitingForPairing,
    IdentityChanged,
    FirstFrame,
    Reconnecting,
    Reconnected,
    Ended(EndReason, u8),
    PipeLost,
    Exited,
}

impl Record {
    fn write(self, out: &mut String) {
        let label = match self {
            Self::Launcher(event) => event.label(),
            Self::Stage(stage) => stage.label(),
            Self::WaitingForPairing => "Waiting for pairing approval",
            Self::IdentityChanged => "Saved identity did not match",
            Self::FirstFrame => "First frame presented",
            Self::Reconnecting => "Reconnecting",
            Self::Reconnected => "Reconnected",
            Self::Ended(reason, code) => {
                let _ = writeln!(out, "Viewer ended ({reason:?}, exit {code})");
                return;
            }
            Self::PipeLost => "Viewer protocol failed",
            Self::Exited => "Viewer process exited",
        };
        let _ = writeln!(out, "{label}");
    }
}

#[derive(Clone, Default)]
pub struct Journal(VecDeque<(Instant, Record)>);

impl Journal {
    pub fn launcher(&mut self, event: LauncherEvent) {
        self.push(Record::Launcher(event));
    }

    pub fn session(&mut self, update: &Update) {
        let record = match update {
            Update::Event(Event::Connecting { stage }) => Record::Stage(*stage),
            Update::Event(Event::ShowPin { .. } | Event::NeedPin) => Record::WaitingForPairing,
            Update::Event(Event::IdentityChanged { .. }) => Record::IdentityChanged,
            Update::Event(Event::FirstFrame { .. }) => Record::FirstFrame,
            Update::Event(Event::Reconnecting { .. }) => Record::Reconnecting,
            Update::Event(Event::Reconnected) => Record::Reconnected,
            Update::Event(Event::Ended { reason, code, .. }) => Record::Ended(*reason, *code),
            Update::ProtocolLost => Record::PipeLost,
            Update::Exited(_) => Record::Exited,
            _ => return,
        };
        self.push(record);
    }

    fn push(&mut self, record: Record) {
        if self
            .0
            .back()
            .is_some_and(|(_, previous)| *previous == record)
        {
            return;
        }
        if self.0.len() == RECENT_EVENTS {
            self.0.pop_front();
        }
        self.0.push_back((Instant::now(), record));
    }

    fn write(&self, out: &mut String, name: &str) {
        let _ = writeln!(out, "\n{name}");
        if self.0.is_empty() {
            out.push_str("  No recorded events\n");
        }
        for (when, record) in &self.0 {
            let _ = write!(out, "  {:>4} s ago  ", when.elapsed().as_secs());
            record.write(out);
        }
    }
}

pub fn report(
    version: &str,
    adapter: Option<&GraphicsAdapter>,
    route: RouteKind,
    launcher: &Journal,
    session: &Journal,
) -> String {
    let xv = crate::machines::checked(&["--version"])
        .ok()
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(xv_version)
        .unwrap_or_else(|| "Unavailable".into());
    let graphics = adapter
        .map(|gpu| {
            gpu_model(&gpu.name).unwrap_or_else(|| {
                if gpu.vendor_id == 0 && gpu.device_id == 0 {
                    "Unavailable".into()
                } else {
                    format!("PCI {:04x}:{:04x}", gpu.vendor_id, gpu.device_id)
                }
            })
        })
        .unwrap_or_else(|| "Unavailable".into());
    let mut out = format!(
        "xxv {version}\nxv {xv}\nPlatform {} {}\nGraphics {graphics}\nRoute {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        route.label()
    );
    launcher.write(&mut out, "Recent launcher events");
    session.write(&mut out, "Recent session events");
    out
}

fn xv_version(output: &str) -> Option<String> {
    let mut version = output
        .trim()
        .strip_prefix("xv ")?
        .split_whitespace()
        .next()?
        .split('.');
    let numbers: [u16; 3] = [
        version.next()?.parse().ok()?,
        version.next()?.parse().ok()?,
        version.next()?.parse().ok()?,
    ];
    version
        .next()
        .is_none()
        .then(|| format!("{}.{}.{}", numbers[0], numbers[1], numbers[2]))
}

/// Accept known product tokens and reconstruct the model without copying driver-supplied text.
fn gpu_model(name: &str) -> Option<String> {
    let words: Vec<_> = name.split_ascii_whitespace().take(16).collect();
    if words
        .first()
        .is_some_and(|word| word.starts_with("llvmpipe"))
    {
        return Some("llvmpipe (software)".into());
    }
    let numeric = |word: &str, min, max| {
        (min..=max).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_digit())
    };
    for (index, word) in words.iter().enumerate() {
        let family = *word;
        let next = words.get(index + 1).copied().unwrap_or("");
        let suffix = words.get(index + 2).copied().unwrap_or("");
        let (brand, model, suffix) = match family {
            "Apple" if next.strip_prefix('M').is_some_and(|n| numeric(n, 1, 2)) => (
                "Apple",
                next,
                matches!(suffix, "Pro" | "Max" | "Ultra").then_some(suffix),
            ),
            "RTX" | "GTX" if numeric(next, 3, 4) => (
                family,
                next,
                matches!(suffix, "Ti" | "SUPER").then_some(suffix),
            ),
            "RX" if numeric(next, 3, 4) => (
                "Radeon RX",
                next,
                matches!(suffix, "XT" | "XTX" | "GRE").then_some(suffix),
            ),
            "Arc"
                if next
                    .strip_prefix(['A', 'B'])
                    .is_some_and(|n| numeric(n, 3, 3)) =>
            {
                ("Intel Arc", next, None)
            }
            _ => continue,
        };
        return Some(match suffix {
            Some(suffix) => format!("{brand} {model} {suffix}"),
            None => format!("{brand} {model}"),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_use_only_allowlisted_fields() {
        let mut log = Journal::default();
        let private = "workstation.example 192.0.2.55 3498 fixture-fingerprint";
        log.session(&Update::Event(Event::Rejected {
            reason: private.into(),
        }));
        log.session(&Update::Event(Event::Reconnecting {
            reason: private.into(),
        }));
        log.session(&Update::Event(Event::Ended {
            reason: EndReason::Lost,
            message: Some(private.into()),
            code: 7,
        }));
        let result = report(
            "1.2.3",
            Some(&GraphicsAdapter {
                name: format!("Apple M4 Pro {private}"),
                vendor_id: 0,
                device_id: 0,
            }),
            RouteKind::from_path(&format!("iroh relay https://{private}")),
            &Journal::default(),
            &log,
        );
        assert!(result.contains("Graphics Apple M4 Pro"));
        assert!(result.contains("Route Relay"));
        assert!(result.contains("Reconnecting"));
        for secret in private.split_whitespace() {
            assert!(
                !result.contains(secret),
                "private field reached diagnostics"
            );
        }
        assert_eq!(xv_version("xv 1.2.3\n").as_deref(), Some("1.2.3"));
        assert_eq!(
            xv_version(&format!("xv 1.2.3 {private}")).as_deref(),
            Some("1.2.3")
        );
    }
}
