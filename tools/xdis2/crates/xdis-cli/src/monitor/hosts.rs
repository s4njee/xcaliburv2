//! The controls of a machine (backlog.md G16.1): each is a `fleet` command, sent one after the
//! other, so a quick second press is never lost.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::{Duration, Instant};

use xdis_monitor::{Model, gib};
use xdis_wire::HostView;

use super::link::argv;

/// A value asked for counts until the coordinator shows it, or this long.
const TRUST: Duration = Duration::from_secs(5);
const MIN_FREE_STEP: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Setting {
    Slots,
    Cores,
    Cpu,
    Yield,
    MinFree,
}

const SETTINGS: [Setting; 5] = [
    Setting::Slots,
    Setting::Cores,
    Setting::Cpu,
    Setting::Yield,
    Setting::MinFree,
];

impl Setting {
    fn key(self) -> &'static str {
        match self {
            Self::Slots => "slots",
            Self::Cores => "cores",
            Self::Cpu => "cpu",
            Self::Yield => "yield",
            Self::MinFree => "min-free",
        }
    }

    /// Its name in the ledger.
    fn rule(self) -> &'static str {
        match self {
            Self::MinFree => "min_free_mib",
            other => other.key(),
        }
    }

    /// As `fleet set` reads it.
    fn value(self, host: &HostView) -> String {
        match self {
            Self::Slots => host.slots.to_string(),
            Self::Cores => host.cores.clone(),
            Self::Cpu => format!("{}%", host.cpu.unwrap_or(100)),
            Self::Yield => on(host.yields),
            Self::MinFree => format!("{}M", host.min_free_mib),
        }
    }

    fn normal(self, host: &HostView) -> Option<String> {
        match self {
            Self::Slots => host.normal_slots.map(|n| n.to_string()),
            Self::Cores => host.normal_cores.clone(),
            Self::Cpu => host.normal_cpu.map(|n| format!("{n}%")),
            Self::Yield => host.normal_yield.map(on),
            Self::MinFree => host.normal_min_free_mib.map(|mib| format!("{mib}M")),
        }
    }

    fn show(self, value: &str) -> String {
        match (self, value.strip_suffix('M').and_then(|n| n.parse().ok())) {
            (Self::MinFree, Some(mib)) => gib(mib),
            _ => value.to_owned(),
        }
    }

    /// The next value up or down.
    fn step(self, value: &str, up: bool, host: &HostView) -> Option<String> {
        match self {
            Self::Slots => {
                let slots: u16 = value.parse().ok()?;
                Some(
                    if up {
                        slots.saturating_add(1).min(32)
                    } else {
                        slots.saturating_sub(1)
                    }
                    .to_string(),
                )
            }
            Self::Cpu => {
                let now: u8 = value.strip_suffix('%')?.parse().ok()?;
                let next = if up {
                    (now / 10 + 1) * 10
                } else {
                    (now.saturating_sub(1) / 10 * 10).max(10)
                };
                Some(format!("{}%", next.min(100)))
            }
            Self::Yield => Some(on(value != "on")),
            Self::MinFree => {
                let mib: u64 = value.strip_suffix('M')?.parse().ok()?;
                let next = if up {
                    (mib / MIN_FREE_STEP + 1) * MIN_FREE_STEP
                } else {
                    mib.saturating_sub(1) / MIN_FREE_STEP * MIN_FREE_STEP
                };
                Some(format!("{next}M"))
            }
            Self::Cores => {
                let total = host.stats.host.as_ref()?.cores_total;
                let now = match value.parse::<x_hosts::cpus::Choice>() {
                    Ok(x_hosts::cpus::Choice::Cores(n)) => n,
                    Ok(x_hosts::cpus::Choice::LeaveCores(n)) => total.saturating_sub(n),
                    Ok(x_hosts::cpus::Choice::All) => total,
                    // From the kinds and lists, start at what is in use.
                    _ => host.stats.host.as_ref()?.cores,
                };
                let next = if up {
                    now + 1
                } else {
                    now.saturating_sub(1).max(1)
                };
                Some(if next >= total {
                    "all".into()
                } else {
                    next.to_string()
                })
            }
        }
    }
}

fn on(yes: bool) -> String {
    if yes { "on" } else { "off" }.to_owned()
}

/// `fleet` with where the change comes from. A coordinator that shows no cores comes from before
/// that option.
fn fleet(host: &HostView, words: &[&str]) -> Vec<OsString> {
    let mut command = vec!["fleet"];
    if !host.cores.is_empty() {
        command.push("--source=monitor");
    }
    command.extend(words);
    argv(&command)
}

struct Editor {
    host: String,
    row: usize,
    /// The value of this line, until it is left.
    draft: Option<String>,
}

#[derive(Default)]
pub(super) struct HostControls {
    editor: Option<Editor>,
    wanted: BTreeMap<(String, Setting), (String, Instant)>,
    /// The commands that take back the last changes.
    undo: Vec<Vec<OsString>>,
}

impl HostControls {
    pub fn open(&mut self, host: &HostView) {
        self.editor = Some(Editor {
            host: host.name.clone(),
            row: 0,
            draft: None,
        });
    }

    pub fn is_open(&self) -> bool {
        self.editor.is_some()
    }

    /// Closes without the value of the line that was not left yet.
    pub fn close(&mut self) -> bool {
        self.editor.take().is_some()
    }

    fn current(&self, host: &HostView, setting: Setting) -> String {
        self.wanted
            .get(&(host.name.clone(), setting))
            .filter(|(_, since)| since.elapsed() < TRUST)
            .map_or_else(|| setting.value(host), |(value, _)| value.clone())
    }

    /// Forgets what the coordinator shows by now. Call it after each update.
    pub fn settle(&mut self, model: &Model) {
        self.wanted.retain(|(host, setting), (value, since)| {
            since.elapsed() < TRUST
                && model
                    .state
                    .hosts
                    .get(host)
                    .is_some_and(|host| setting.value(host) != *value)
        });
    }

    /// Commands failed, so what they asked for does not count.
    pub fn failed(&mut self) {
        self.wanted.clear();
    }

    fn set(&mut self, host: &HostView, setting: Setting, value: String) -> Option<Vec<OsString>> {
        let before = self.current(host, setting);
        if before == value {
            return None;
        }
        // A list of CPUs only comes from hosts.toml, and `fleet reset` goes back to it.
        if !before.starts_with("cpus ") {
            self.undo.push(self.command(host, setting, &before));
        }
        let command = self.command(host, setting, &value);
        self.wanted
            .insert((host.name.clone(), setting), (value, Instant::now()));
        Some(command)
    }

    fn command(&self, host: &HostView, setting: Setting, value: &str) -> Vec<OsString> {
        if setting == Setting::Slots {
            return fleet(host, &["slots", &format!("{}={value}", host.name)]);
        }
        fleet(
            host,
            &["set", &host.name, &format!("{}={value}", setting.key())],
        )
    }

    /// `+`, `-`, `d` and Space on the selected machine, and `z` for the last change on any.
    pub fn key(&mut self, key: char, host: Option<&HostView>) -> Option<Vec<OsString>> {
        if key == 'z' {
            self.wanted.clear();
            return self.undo.pop();
        }
        let host = host?;
        match key {
            '+' | '=' | '-' => {
                let slots = self.current(host, Setting::Slots);
                let slots = Setting::Slots.step(&slots, key != '-', host)?;
                self.set(host, Setting::Slots, slots)
            }
            'd' | ' ' => {
                let (stop, active) = if key == 'd' {
                    ("drain", host.draining)
                } else {
                    ("pause", host.paused.is_some())
                };
                let (word, back) = if active {
                    ("resume", stop)
                } else {
                    (stop, "resume")
                };
                self.undo.push(fleet(host, &[back, &host.name]));
                Some(fleet(host, &[word, &host.name]))
            }
            _ => None,
        }
    }

    /// Up, down, left and right in the open editor. Leaving a line applies it.
    pub fn arrow(&mut self, model: &Model, rows: isize, step: isize) -> Option<Vec<OsString>> {
        let editor = self.editor.as_ref()?;
        let host = model.state.hosts.get(&editor.host)?;
        let setting = SETTINGS[editor.row];
        let current = editor
            .draft
            .clone()
            .unwrap_or_else(|| self.current(host, setting));
        if step != 0 {
            let next = setting.step(&current, step > 0, host);
            let editor = self.editor.as_mut()?;
            editor.draft = next.or_else(|| editor.draft.take());
            return None;
        }
        let editor = self.editor.as_mut()?;
        let draft = editor.draft.take();
        editor.row = editor
            .row
            .saturating_add_signed(rows)
            .min(SETTINGS.len() - 1);
        self.set(host, setting, draft?)
    }

    /// The editor's window: title and lines.
    pub fn window(&self, model: &Model) -> Option<(String, Vec<String>)> {
        let editor = self.editor.as_ref()?;
        let title = format!(" {}  ·  Esc closes ", editor.host);
        let Some(host) = model.state.hosts.get(&editor.host) else {
            return Some((title, vec!["This machine has left the fleet".into()]));
        };
        let mut lines = Vec::new();
        for (row, setting) in SETTINGS.into_iter().enumerate() {
            let selected = row == editor.row;
            let live = setting.value(host);
            let value = editor
                .draft
                .clone()
                .filter(|_| selected)
                .unwrap_or_else(|| self.current(host, setting));
            let mut line = format!(
                "{} {:<9} {} {:<9} {}",
                if selected { "▸" } else { " " },
                setting.key(),
                if selected { "◂" } else { " " },
                setting.show(&value),
                if selected { "▸" } else { " " },
            );
            let mut note = |text: String| line.push_str(&format!("   {text}"));
            if let Some(normal) = setting.normal(host) {
                note(format!("normally {}", setting.show(&normal)));
            } else if let Some(rule) = host.rules.get(setting.rule()) {
                note(format!("by {rule}"));
            }
            match setting {
                Setting::Slots if host.running != host.slots => {
                    note(format!("{} in use", host.running));
                    if let Some(seconds) = host.settling_seconds {
                        note(format!(
                            "{} → {} in about {}",
                            host.running,
                            host.slots,
                            xdis_monitor::duration(seconds)
                        ));
                    }
                }
                Setting::Cores => {
                    if let Some(stats) = &host.stats.host {
                        note(format!("{} of {} in use", stats.cores, stats.cores_total));
                    }
                }
                Setting::Cpu => {
                    if let Some(share) = host.share.as_ref().filter(|_| host.cpu.is_some()) {
                        note(format!("by {}", share.by));
                    }
                }
                Setting::MinFree => {
                    if let Some(free) = host.stats.mem_available_mib {
                        note(format!("{} free", gib(free)));
                    }
                }
                _ => {}
            }
            if value != live {
                note(if selected && editor.draft.is_some() {
                    "Enter applies it".into()
                } else {
                    "on its way".into()
                });
            }
            lines.push(line);
        }
        lines.push(String::new());
        lines.push("↑↓ line   ←→ value   z take back".into());
        Some((title, lines))
    }
}

#[cfg(test)]
#[path = "../../../xdis-monitor/src/svg.rs"]
mod svg;

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> HostView {
        let mut host = HostView {
            name: "north".into(),
            slots: 2,
            running: 2,
            min_free_mib: 2000,
            cores: "all".into(),
            ..HostView::default()
        };
        host.stats.host = Some(Box::new(x_hosts::stats::HostStats {
            cores: 8,
            cores_total: 8,
            ..Default::default()
        }));
        host
    }

    /// The picture in docs/guides/monitor.md.
    #[test]
    fn the_picture_of_the_settings_is_the_screen_of_today() {
        use ratatui::{Terminal, backend::TestBackend};
        use x_term::theme::{Palette, Theme};
        use xdis_monitor::{Screen, Selection};

        let recording = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../xdis-monitor/tests/fixtures/monitor/demo.ndjson");
        let file = std::fs::File::open(recording).unwrap();
        let model = xdis_monitor::replay(&mut std::io::BufReader::new(file)).unwrap();
        let mut controls = HostControls::default();
        controls.open(&model.state.hosts["workstation1"]);
        controls.arrow(&model, 0, 1);
        let (title, lines) = controls.window(&model).unwrap();
        let theme = Theme::new(x_term::color::Depth::TrueColor, true, Palette::Dark);
        let screen = Screen {
            model: &model,
            selection: &Selection::default(),
            theme: &theme,
            gradient: false,
            kiosk: false,
            replay: false,
            status: "",
            overlay: Some((&title, &lines)),
        };
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| screen.render(frame)).unwrap();
        svg::check(
            terminal.backend().buffer(),
            "The settings of a machine in the xdis2 monitor",
            "monitor-settings.svg",
        );
    }

    fn line(command: Option<Vec<OsString>>) -> String {
        command
            .unwrap_or_default()
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn quick_presses_add_up_and_can_be_taken_back() {
        let (mut controls, host) = (HostControls::default(), host());
        let mut press = |key| line(controls.key(key, Some(&host)));
        assert_eq!(press('+'), "fleet --source=monitor slots north=3");
        assert_eq!(press('+'), "fleet --source=monitor slots north=4");
        assert_eq!(press(' '), "fleet --source=monitor pause north");
        assert_eq!(press('z'), "fleet --source=monitor resume north");
        assert_eq!(press('z'), "fleet --source=monitor slots north=3");
        assert_eq!(press('z'), "fleet --source=monitor slots north=2");
        assert_eq!(press('z'), "");
    }

    #[test]
    fn a_line_is_applied_when_it_is_left() {
        let mut model = Model::default();
        model.state.hosts.insert("north".into(), host());
        let mut controls = HostControls::default();
        controls.open(&host());
        assert_eq!(line(controls.arrow(&model, 1, 0)), "", "nothing changed");
        for _ in 0..2 {
            assert!(controls.arrow(&model, 0, -1).is_none());
        }
        let (_, lines) = controls.window(&model).unwrap();
        assert!(
            lines[1].contains("◂ 6") && lines[1].contains("Enter applies it"),
            "{lines:?}"
        );
        assert_eq!(
            line(controls.arrow(&model, 3, 0)),
            "fleet --source=monitor set north cores=6"
        );
        controls.arrow(&model, 0, 1);
        assert_eq!(
            line(controls.arrow(&model, 0, 0)),
            "fleet --source=monitor set north min-free=2048M"
        );
        let (_, lines) = controls.window(&model).unwrap();
        assert!(lines[1].contains("on its way"), "{lines:?}");
        model.state.hosts.get_mut("north").unwrap().cores = "6".into();
        controls.settle(&model);
        let (_, lines) = controls.window(&model).unwrap();
        assert!(!lines[1].contains("on its way"), "{lines:?}");
    }
}
