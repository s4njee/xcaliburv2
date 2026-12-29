//! Machine inventory from xv's public commands. The GUI never opens xv's trust store.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, de::DeserializeOwned};
use toml_edit::{Array, Item, Table, value};

use crate::{edit_config, read_config};

#[derive(Clone, Debug, Deserialize)]
pub struct Saved {
    pub name: String,
    pub address: String,
    pub fingerprint: String,
    pub last_used: u64,
    #[serde(default)]
    pub can_wake: bool,
    #[serde(default)]
    pub routes: Vec<Route>,
    pub picture: Option<std::path::PathBuf>,
    pub picture_saved_ms: Option<u64>,
    #[serde(default)]
    pub apps: Vec<crate::games::Game>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Route {
    pub kind: String,
    pub rtt_us: u64,
    pub last_ok: u64,
}

impl Route {
    pub fn label(&self) -> &'static str {
        match self.kind.as_str() {
            "wired" => "Wired",
            "wifi" => "Wi-Fi",
            "loopback" => "Loopback",
            "tunnel" => "Tunnel",
            "virtual" => "Virtual bridge",
            _ => "–",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Nearby {
    pub name: String,
    pub address: String,
    pub addresses: Vec<String>,
    pub paired: bool,
    pub saved_as: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Last {
    pub fingerprint: String,
    pub started: u64,
    pub seconds: f64,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub path: String,
    pub ended: Option<String>,
    pub link: Link,
    pub window: Option<Window>,
    pub permissions: Option<Permissions>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
    pub audio: bool,
    pub clipboard_read: bool,
    pub clipboard_write: bool,
    // xv grants name file directions from the host's perspective.
    #[serde(rename = "file_receive")]
    pub send_files: bool,
    #[serde(rename = "file_send")]
    pub receive_files: bool,
    pub chat: bool,
}

impl Permissions {
    pub fn labels(&self) -> String {
        [
            (self.view, "View"),
            (self.control, "Control"),
            (self.audio, "Sound"),
            (self.clipboard_read, "Read clipboard"),
            (self.clipboard_write, "Write clipboard"),
            (self.send_files, "Send files"),
            (self.receive_files, "Receive files"),
            (self.chat, "Chat"),
        ]
        .into_iter()
        .filter_map(|(allowed, label)| allowed.then_some(label))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Inspection {
    pub fingerprint: String,
    pub busy: Option<bool>,
    pub displays: Option<Displays>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Displays {
    pub displays: Vec<Display>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Display {
    pub name: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

pub fn inspect(target: &str) -> io::Result<Inspection> {
    let output = checked(&["hosts", "inspect", "--json", "--", target])?;
    serde_json::from_slice(&output).map_err(io::Error::other)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Link {
    pub frames_lost: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Window {
    pub stalls: u64,
}

#[derive(Clone, Debug)]
pub struct Machine {
    pub name: String,
    pub address: String,
    pub saved: Option<Saved>,
    pub nearby: bool,
    pub advertised_paired: bool,
}

impl Machine {
    pub fn key(&self) -> &str {
        self.saved
            .as_ref()
            .map_or(&self.address, |s| &s.fingerprint)
    }

    pub fn target(&self) -> &str {
        self.saved.as_ref().map_or(&self.address, |s| &s.name)
    }

    pub fn route(&self) -> Option<&Route> {
        self.saved.as_ref()?.routes.first()
    }

    pub fn last_used(&self) -> u64 {
        self.saved.as_ref().map_or(0, |s| s.last_used)
    }

    pub fn state(&self) -> &'static str {
        match (&self.saved, self.nearby, self.advertised_paired) {
            (Some(_), true, _) | (None, true, true) => "Online",
            (None, true, false) => "Not paired",
            _ => "–",
        }
    }
}

pub fn inventory(saved: &[Saved], nearby: &[Nearby]) -> Vec<Machine> {
    let mut all: Vec<_> = saved
        .iter()
        .map(|s| Machine {
            name: s.name.clone(),
            address: s.address.clone(),
            saved: Some(s.clone()),
            nearby: false,
            advertised_paired: true,
        })
        .collect();
    for n in nearby {
        // Prefer an exact address. A pairing hint from xv also covers saved aliases.
        let found = all.iter_mut().find(|m| {
            m.address == n.address
                || n.addresses.contains(&m.address)
                || (n.paired && n.saved_as.as_deref() == Some(&m.name))
        });
        if let Some(m) = found {
            m.nearby = true;
        } else {
            all.push(Machine {
                name: n.name.clone(),
                address: n.address.clone(),
                saved: None,
                nearby: true,
                advertised_paired: n.paired,
            });
        }
    }
    all
}

pub fn saved() -> io::Result<Vec<Saved>> {
    lines(&checked(&["hosts", "--json"])?)
}

pub fn nearby() -> io::Result<Vec<Nearby>> {
    lines(&checked(&["list", "--wait", "2", "--json"])?)
}

pub fn history() -> io::Result<HashMap<String, Last>> {
    let result = xv(&["last", "--list", "--json"])?;
    if result.status.code() == Some(1) && result.stdout.is_empty() {
        return Ok(HashMap::new());
    }
    let mut newest = HashMap::new();
    for record in lines::<Last>(&check(result)?)? {
        if record.ended.is_some() {
            newest.entry(record.fingerprint.clone()).or_insert(record);
        }
    }
    Ok(newest)
}

pub fn rename(old: &str, new: &str) -> io::Result<()> {
    checked(&["hosts", "rename", "--", old, new]).map(drop)
}

pub fn set_address(name: &str, address: &str) -> io::Result<()> {
    checked(&["hosts", "set-address", "--", name, address]).map(drop)
}

pub fn forget(name: &str) -> io::Result<()> {
    checked(&["hosts", "forget", "--", name]).map(drop)
}

pub fn wake(name: &str) -> io::Result<()> {
    checked(&["wake", "--", name]).map(drop)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Check {
    pub level: String,
    pub what: String,
    pub fix: Option<String>,
    pub shareable: Option<String>,
}

pub fn doctor(target: &str) -> io::Result<Vec<Check>> {
    #[derive(Deserialize)]
    struct Report {
        checks: Vec<Check>,
    }
    // doctor reports a meaningful nonzero exit status when its checks found a problem.
    let output = xv(&["doctor", "--json", "--no-stream", "--", target])?;
    let report: Report = serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    Ok(report
        .checks
        .into_iter()
        .filter(|check| matches!(check.level.as_str(), "warn" | "fail"))
        .collect())
}

pub(crate) fn xv(args: &[&str]) -> io::Result<Output> {
    crate::xv_command()
        .args(args)
        .output()
        .map_err(|err| io::Error::new(err.kind(), format!("Could not start xv: {err}")))
}

pub(crate) fn checked(args: &[&str]) -> io::Result<Vec<u8>> {
    check(xv(args)?)
}

pub(crate) fn check(output: Output) -> io::Result<Vec<u8>> {
    if output.status.success() {
        return Ok(output.stdout);
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let message = text.trim();
    Err(io::Error::other(if message.is_empty() {
        format!("xv exited with {}", output.status)
    } else {
        message.trim_start_matches("xv: ").to_owned()
    }))
}

pub(crate) fn lines<T: DeserializeOwned>(data: &[u8]) -> io::Result<Vec<T>> {
    data.split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .map(|line| serde_json::from_slice(line).map_err(io::Error::other))
        .collect()
}

pub fn age(seconds: u64) -> String {
    if seconds == 0 {
        return "–".into();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let age = now.saturating_sub(seconds);
    match age {
        0..=59 => "Now".into(),
        60..=3599 => format!("{} min ago", age / 60),
        3600..=86399 => format!("{} h ago", age / 3600),
        _ => format!("{} d ago", age / 86400),
    }
}

pub const COLUMN_COUNT: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub sidebar: f32,
    pub tiles: bool,
    pub tile_width: f32,
    pub columns: [f32; COLUMN_COUNT],
    pub hidden: u8,
    pub sort: usize,
    pub reverse: bool,
    pub recent: Vec<String>,
    pub save_pictures: bool,
    pub capture_indicator: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            width: 1280.,
            height: 800.,
            sidebar: 240.,
            tiles: false,
            tile_width: 260.,
            columns: [212., 108., 84., 84., 68., 126.],
            hidden: 0,
            sort: 0,
            reverse: false,
            recent: Vec::new(),
            save_pictures: true,
            capture_indicator: true,
        }
    }
}

impl Layout {
    pub fn load(path: &Path) -> io::Result<Self> {
        let doc = read_config(path)?;
        let mut layout = Self::default();
        let Some(table) = doc.get("machines").and_then(Item::as_table) else {
            return Ok(layout);
        };
        let dimension = |key, default, low, high| {
            table
                .get(key)
                .and_then(Item::as_integer)
                .map_or(default, |n| (n as f32).clamp(low, high))
        };
        layout.width = dimension("width", layout.width, 640., 4096.);
        layout.height = dimension("height", layout.height, 400., 2160.);
        layout.sidebar = dimension("sidebar", layout.sidebar, 145., 380.);
        layout.tile_width = dimension("tile_width", layout.tile_width, 160., 420.);
        layout.tiles = table
            .get("tiles")
            .and_then(Item::as_bool)
            .unwrap_or_default();
        layout.hidden = table
            .get("hidden")
            .and_then(Item::as_integer)
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or_default()
            & 0b11_1110;
        layout.sort = table
            .get("sort")
            .and_then(Item::as_integer)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < COLUMN_COUNT)
            .unwrap_or_default();
        layout.reverse = table
            .get("reverse")
            .and_then(Item::as_bool)
            .unwrap_or_default();
        layout.save_pictures = table
            .get("save_pictures")
            .and_then(Item::as_bool)
            .unwrap_or(layout.save_pictures);
        layout.capture_indicator = table
            .get("capture_indicator")
            .and_then(Item::as_bool)
            .unwrap_or(layout.capture_indicator);
        if let Some(recent) = table.get("recent").and_then(Item::as_array) {
            layout.recent = recent
                .iter()
                .filter_map(|address| address.as_str())
                .filter(|address| !address.is_empty())
                .take(8)
                .map(str::to_owned)
                .collect();
        }
        if let Some(widths) = table.get("columns").and_then(Item::as_array) {
            for (current, item) in layout.columns.iter_mut().zip(widths.iter()) {
                if let Some(width) = item.as_integer() {
                    *current = (width as f32).clamp(56., 530.);
                }
            }
        }
        Ok(layout)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        edit_config(path, |doc| {
            if !doc.get("machines").is_some_and(Item::is_table) {
                doc["machines"] = Item::Table(Table::new());
            }
            let table = &mut doc["machines"];
            for (key, width) in [
                ("width", self.width),
                ("height", self.height),
                ("sidebar", self.sidebar),
                ("tile_width", self.tile_width),
            ] {
                table[key] = value(width.round() as i64);
            }
            table["tiles"] = value(self.tiles);
            table["hidden"] = value(i64::from(self.hidden));
            table["sort"] = value(self.sort as i64);
            table["reverse"] = value(self.reverse);
            table["save_pictures"] = value(self.save_pictures);
            table["capture_indicator"] = value(self.capture_indicator);
            let recent: Array = self.recent.iter().map(String::as_str).collect();
            table["recent"] = value(recent);
            let columns: Array = self
                .columns
                .iter()
                .map(|width| width.round() as i64)
                .collect();
            table["columns"] = value(columns);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_discovery_to_saved_names_and_keeps_distinct_unpaired_addresses() {
        let saved = lines::<Saved>(
            br#"{"name":"desk","address":"192.0.2.1","fingerprint":"saved","last_used":1}"#,
        )
        .unwrap();
        let nearby = lines::<Nearby>(br#"{"name":"desk","address":"192.0.2.2","addresses":["192.0.2.2"],"paired":false}
{"name":"announcement","address":"192.0.2.3","addresses":["192.0.2.3"],"paired":true,"saved_as":"desk"}"#).unwrap();
        let all = inventory(&saved, &nearby);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].key(), "saved");
        assert_eq!(all[0].state(), "Online");
        assert_eq!(all[1].target(), "192.0.2.2");
        assert_eq!(all[1].state(), "Not paired");
    }

    #[test]
    fn file_grants_are_labelled_from_the_viewer_perspective() {
        let permissions: Permissions = serde_json::from_str(
            r#"{
                "view": true, "control": false, "audio": false,
                "clipboard_read": false, "clipboard_write": false,
                "file_send": false, "file_receive": true, "chat": false
            }"#,
        )
        .unwrap();
        assert!(permissions.send_files);
        assert!(!permissions.receive_files);
        assert_eq!(permissions.labels(), "View, Send files");
    }

    #[test]
    fn preserves_existing_appearance_when_saving_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xxv.toml");
        std::fs::write(&path, "theme = 'light'").unwrap();
        let layout = Layout {
            tiles: true,
            hidden: 4,
            ..Layout::default()
        };
        layout.save(&path).unwrap();
        assert_eq!(Layout::load(&path).unwrap(), layout);
        assert_eq!(
            crate::Appearance::load(&path).unwrap().theme,
            crate::Choice::Light
        );
    }
}
