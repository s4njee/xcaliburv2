//! The GPUs of the machine the view runs on, for the box in its bottom-left corner: how busy each
//! is (now and over the last minutes), its temperatures, clock, power, VRAM and fan, read from
//! `/sys/class/drm` (amdgpu, Linux). Where there is nothing to read the box is not drawn.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::view::{self, Ink, Line, Style};

/// How often the GPUs are read, whatever the redraw rate.
const EVERY: Duration = Duration::from_secs(1);
/// Busy samples kept, one a second: more than the widest sparkline.
const HISTORY: usize = 600;

/// One GPU as last read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// Percent busy now, and before (oldest first).
    pub busy: Option<u8>,
    pub history: Vec<u8>,
    /// `edge`, `junction`, `mem`… in °C, in sensor order.
    pub temps: Vec<(String, f32)>,
    pub mhz: Option<u32>,
    pub watts: Option<f32>,
    /// VRAM used and in all, bytes.
    pub vram: Option<(u64, u64)>,
    pub fan_rpm: Option<u32>,
}

struct Card {
    device: PathBuf,
    name: String,
    history: VecDeque<u8>,
}

/// Finds the GPUs once and reads them at most every [`EVERY`].
pub struct Sampler {
    root: PathBuf,
    cards: Option<Vec<Card>>,
    last: Option<Instant>,
    gpus: Vec<Gpu>,
    host: String,
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new("/")
    }
}

impl Sampler {
    /// Reads `<root>/sys/class/drm`; `/` but in tests.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let host = fs::read_to_string(root.join("proc/sys/kernel/hostname"))
            .map(|h| h.trim().to_string())
            .unwrap_or_default();
        Sampler {
            root,
            cards: None,
            last: None,
            gpus: Vec::new(),
            host,
        }
    }

    /// This machine's name, for the box's title.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The GPUs, read again when the last reading is a second old.
    pub fn sample(&mut self) -> &[Gpu] {
        if self.last.is_some_and(|t| t.elapsed() < EVERY) {
            return &self.gpus;
        }
        self.last = Some(Instant::now());
        let root = self.root.clone();
        let cards = self.cards.get_or_insert_with(|| find(&root));
        self.gpus = cards.iter_mut().map(read).collect();
        &self.gpus
    }
}

/// `card0`, `card1`… (not their connectors, `card0-DP-1`) that amdgpu reports on, the one with
/// the most VRAM (the discrete card) first.
fn find(root: &Path) -> Vec<Card> {
    let mut cards: Vec<(u64, String, Card)> = fs::read_dir(root.join("sys/class/drm"))
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let file = e.file_name().to_string_lossy().into_owned();
                    file.strip_prefix("card")?.parse::<u32>().ok()?;
                    let device = e.path().join("device");
                    if !device.join("gpu_busy_percent").exists() {
                        return None;
                    }
                    let vram = number(&device.join("mem_info_vram_total")).unwrap_or(0);
                    let name = name(root, &device);
                    Some((
                        vram,
                        file,
                        Card {
                            device,
                            name,
                            history: VecDeque::new(),
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    cards.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    cards.into_iter().map(|(_, _, c)| c).collect()
}

/// The card's model from `pci.ids` (`Radeon RX 9070/9070 XT/9070 GRE`), else its PCI slot.
fn name(root: &Path, device: &Path) -> String {
    let id = |f: &str| {
        fs::read_to_string(device.join(f))
            .ok()
            .map(|s| s.trim().trim_start_matches("0x").to_lowercase())
    };
    let slot = fs::read_to_string(device.join("uevent"))
        .ok()
        .and_then(|u| {
            u.lines()
                .find_map(|l| l.strip_prefix("PCI_SLOT_NAME=").map(str::to_string))
        })
        .map(|s| s.strip_prefix("0000:").map(str::to_string).unwrap_or(s))
        .unwrap_or_else(|| "?".into());
    let fallback = format!("gpu {slot}");
    let (Some(vendor), Some(dev)) = (id("vendor"), id("device")) else {
        return fallback;
    };
    for ids in ["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids"] {
        if let Ok(text) = fs::read_to_string(root.join(ids)) {
            if let Some(found) = model(&text, &vendor, &dev) {
                return found;
            }
        }
    }
    fallback
}

/// The device's name under its vendor in a `pci.ids` file, the part in brackets when there is one
/// (`Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]` is the marketing name in brackets).
fn model(ids: &str, vendor: &str, device: &str) -> Option<String> {
    let mut in_vendor = false;
    for line in ids.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                return None;
            }
            in_vendor = line.split_whitespace().next() == Some(vendor);
            continue;
        }
        if !in_vendor || line.starts_with("\t\t") {
            continue;
        }
        let (id, name) = line.trim_start().split_once(char::is_whitespace)?;
        if id.eq_ignore_ascii_case(device) {
            let name = name.trim();
            let short = name
                .split_once('[')
                .and_then(|(_, rest)| rest.strip_suffix(']'))
                .unwrap_or(name);
            return Some(short.to_string());
        }
    }
    None
}

fn read(card: &mut Card) -> Gpu {
    let d = &card.device;
    let busy = number(&d.join("gpu_busy_percent")).map(|b| b.min(100) as u8);
    if let Some(b) = busy {
        if card.history.len() == HISTORY {
            card.history.pop_front();
        }
        card.history.push_back(b);
    }
    let vram = number(&d.join("mem_info_vram_used")).zip(number(&d.join("mem_info_vram_total")));
    let mut gpu = Gpu {
        name: card.name.clone(),
        busy,
        history: card.history.iter().copied().collect(),
        vram,
        ..Gpu::default()
    };
    let hwmon = fs::read_dir(d.join("hwmon"))
        .ok()
        .and_then(|mut it| it.next())
        .and_then(Result::ok)
        .map(|e| e.path());
    if let Some(h) = hwmon {
        gpu.temps = temps(&h);
        gpu.mhz = number(&h.join("freq1_input")).map(|hz| (hz / 1_000_000) as u32);
        gpu.watts = number(&h.join("power1_average"))
            .or_else(|| number(&h.join("power1_input")))
            .map(|uw| uw as f32 / 1_000_000.0);
        gpu.fan_rpm = number(&h.join("fan1_input")).map(|r| r as u32);
    }
    gpu
}

/// A hwmon device's temperatures, by label (`temp2` when unlabelled), in sensor order.
fn temps(dir: &Path) -> Vec<(String, f32)> {
    let mut found: Vec<(u32, String, f32)> = fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let file = e.file_name().to_string_lossy().into_owned();
                    let n: u32 = file.strip_prefix("temp")?.strip_suffix("_input")?.parse().ok()?;
                    let milli = number(&e.path())?;
                    let label = fs::read_to_string(dir.join(format!("temp{n}_label")))
                        .map(|l| l.trim().to_string())
                        .unwrap_or_else(|_| format!("temp{n}"));
                    Some((n, label, milli as f32 / 1000.0))
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort_by_key(|(n, _, _)| *n);
    found.into_iter().map(|(_, l, c)| (l, c)).collect()
}

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The box's title: `gpu · freya`.
pub(crate) fn title(host: &str) -> Line {
    let mut l = Line::default();
    l.push(Ink::Plain, "gpu");
    if !host.is_empty() {
        l.push(Ink::Dim, " · ").push(Ink::Live, host.to_string());
    }
    l
}

/// Two lines a GPU, `w` columns wide:
/// ` Radeon RX 9070 XT  temp edge 50° junction 51° mem 72°  vram 2.9/15.9 GiB  fan 0 rpm`
/// ` use  ⣀⣀⣤⣶⣿…   9%  2.41GHz 29W`
pub(crate) fn lines(gpus: &[Gpu], w: usize, style: Style) -> Vec<Line> {
    let mut out = Vec::new();
    for g in gpus {
        let mut head = Line::default();
        head.push(Ink::Plain, " ").push(Ink::Live, g.name.clone());
        if !g.temps.is_empty() {
            head.push(Ink::Dim, "  temp");
            for (label, c) in &g.temps {
                head.push(Ink::Dim, format!(" {label} "));
                view::push_temp(&mut head, "gpu", *c, style);
            }
        }
        if let Some((used, total)) = g.vram {
            head.push(Ink::Dim, "  vram ")
                .push(Ink::Size, view::size_pair(used, total));
        }
        if let Some(rpm) = g.fan_rpm {
            head.push(Ink::Dim, "  fan ")
                .push(Ink::Plain, rpm.to_string())
                .push(Ink::Dim, " rpm");
        }
        out.push(head);

        let mut tail = Line::default();
        match g.busy {
            Some(b) => tail.push(Ink::Level(b), format!(" {b:>3}%")),
            None => tail.push(Ink::Dim, "    ?"),
        };
        if let Some(mhz) = g.mhz {
            tail.push(Ink::Plain, format!(" {:.2}", f64::from(mhz) / 1000.0))
                .push(Ink::Dim, "GHz");
        }
        if let Some(watts) = g.watts {
            tail.push(Ink::Plain, format!(" {watts:.0}")).push(Ink::Dim, "W");
        }
        let mut busy = Line::default();
        busy.push(Ink::Dim, " use  ");
        let spark_w = w.saturating_sub(busy.width() + tail.width() + 1).max(4);
        view::push_sparkline(&mut busy, &g.history, spark_w, style);
        for (ink, text) in tail.0 {
            busy.push(ink, text);
        }
        out.push(busy);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const IDS: &str = "# pci.ids\n\
        1000  Broadcom / LSI\n\
        \t0001  53c810\n\
        1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\
        \t164e  Raphael\n\
        \t7550  Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]\n\
        \t\t1002 0001  Some subsystem\n\
        1003  ULSI Systems\n\
        \t7550  Not this one\n";

    #[test]
    fn a_model_is_its_bracketed_name_under_its_own_vendor() {
        assert_eq!(
            model(IDS, "1002", "7550").as_deref(),
            Some("Radeon RX 9070/9070 XT/9070 GRE")
        );
        assert_eq!(model(IDS, "1002", "164e").as_deref(), Some("Raphael"));
        assert_eq!(model(IDS, "1002", "ffff"), None);
        assert_eq!(model(IDS, "1003", "7550").as_deref(), Some("Not this one"));
    }

    #[test]
    fn reads_amdgpu_cards_discrete_first_and_keeps_history() {
        let root = tempfile_dir("gpu-sysfs");
        put(&root.join("usr/share/hwdata/pci.ids"), IDS);
        put(&root.join("proc/sys/kernel/hostname"), "freya\n");
        let card = |n: &str, dev: &str, slot: &str, vram: u64, busy: u8| {
            let d = root.join(format!("sys/class/drm/{n}/device"));
            put(&d.join("vendor"), "0x1002\n");
            put(&d.join("device"), &format!("0x{dev}\n"));
            put(
                &d.join("uevent"),
                &format!("DRIVER=amdgpu\nPCI_SLOT_NAME=0000:{slot}\n"),
            );
            put(&d.join("gpu_busy_percent"), &format!("{busy}\n"));
            put(&d.join("mem_info_vram_total"), &format!("{vram}\n"));
            put(&d.join("mem_info_vram_used"), "1073741824\n");
            d
        };
        card("card0", "164e", "17:00.0", 512 << 20, 0);
        let big = card("card1", "7550", "03:00.0", 16 << 30, 9);
        // A connector is not a card.
        fs::create_dir_all(root.join("sys/class/drm/card1-DP-1")).unwrap();
        let h = big.join("hwmon/hwmon3");
        put(&h.join("temp1_input"), "50000\n");
        put(&h.join("temp1_label"), "edge\n");
        put(&h.join("temp2_input"), "51000\n");
        put(&h.join("temp2_label"), "junction\n");
        put(&h.join("temp3_input"), "72000\n");
        put(&h.join("temp3_label"), "mem\n");
        put(&h.join("power1_average"), "29000000\n");
        put(&h.join("freq1_input"), "2410000000\n");
        put(&h.join("fan1_input"), "0\n");

        let mut s = Sampler::new(&root);
        assert_eq!(s.host(), "freya");
        let gpus = s.sample().to_vec();
        assert_eq!(gpus.len(), 2);
        let g = &gpus[0];
        assert_eq!(g.name, "Radeon RX 9070/9070 XT/9070 GRE");
        assert_eq!(g.busy, Some(9));
        assert_eq!(g.history, vec![9]);
        assert_eq!(g.vram, Some((1 << 30, 16 << 30)));
        assert_eq!(g.mhz, Some(2410));
        assert_eq!(g.watts, Some(29.0));
        assert_eq!(g.fan_rpm, Some(0));
        let labels: Vec<_> = g.temps.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["edge", "junction", "mem"]);
        assert_eq!(gpus[1].name, "Raphael");
        assert!(gpus[1].temps.is_empty());

        // Read again a second later: the history grows.
        put(&big.join("gpu_busy_percent"), "97\n");
        s.last = Some(Instant::now() - EVERY);
        assert_eq!(s.sample()[0].history, vec![9, 97]);
        // Sooner than that, the last reading stands.
        put(&big.join("gpu_busy_percent"), "5\n");
        assert_eq!(s.sample()[0].busy, Some(97));

        let text: Vec<String> = lines(s.sample(), 100, Style::PLAIN)
            .iter()
            .map(|l| l.0.iter().map(|(_, t)| t.as_str()).collect())
            .collect();
        assert!(text[0].contains("Radeon RX 9070/9070 XT/9070 GRE"), "{text:?}");
        assert!(text[0].contains("edge 50° junction 51° mem 72°"), "{text:?}");
        assert!(text[0].contains("vram 1.0/16.0 GiB"), "{text:?}");
        assert!(text[1].contains("97% 2.41GHz 29W"), "{text:?}");
        assert_eq!(text.len(), 4);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn no_gpus_where_there_is_no_drm() {
        let root = tempfile_dir("gpu-none");
        assert!(Sampler::new(&root).sample().is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xdis-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
