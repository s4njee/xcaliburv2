//! The busiest processes for the overview. Reading one small file for each process is much less
//! work than xtop's own table, which every watched machine would otherwise do every second.

#[cfg(target_os = "linux")]
use std::{collections::HashMap, time::Instant};

use serde::{Deserialize, Serialize};

/// What a panel can show at most.
pub const COUNT: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Top {
    pub pid: u32,
    pub name: String,
    /// Percent of one CPU.
    pub cpu: f32,
    /// Resident memory, in bytes.
    pub rss: u64,
}

/// The busiest first; of those that do nothing, the largest.
pub fn busiest(mut all: Vec<Top>) -> Vec<Top> {
    all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.rss.cmp(&a.rss)));
    all.truncate(COUNT);
    all
}

/// CPU ticks of each process, by its id and start time.
#[cfg(target_os = "linux")]
type Ticks = HashMap<(u32, u64), u64>;

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct Processes {
    last: Option<(Instant, Ticks)>,
}

#[cfg(target_os = "linux")]
impl Processes {
    pub fn sample(&mut self) -> Vec<Top> {
        // SAFETY: sysconf only reads constants.
        let (page, hertz) = unsafe {
            (
                libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64,
                libc::sysconf(libc::_SC_CLK_TCK).max(1) as f64,
            )
        };
        let Ok(folders) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let now = Instant::now();
        let before = self.last.take();
        let seconds = (before.as_ref()).map_or(0.0, |(at, _)| (now - *at).as_secs_f64());
        let mut ticks_now = HashMap::new();
        let mut all = Vec::new();
        for folder in folders.flatten() {
            let Some(pid) = (folder.file_name().to_str()).and_then(|name| name.parse().ok()) else {
                continue;
            };
            let Some(stat) = std::fs::read(folder.path().join("stat"))
                .ok()
                .and_then(|stat| parse(&stat))
            else {
                continue;
            };
            let key = (pid, stat.started);
            ticks_now.insert(key, stat.ticks);
            let then = before.as_ref().and_then(|(_, ticks)| ticks.get(&key));
            let ticks = then.map_or(0, |then| stat.ticks.saturating_sub(*then));
            let cpu = match seconds > 0.0 {
                true => ticks as f64 / hertz / seconds * 100.0,
                false => 0.0,
            };
            all.push(Top {
                pid,
                name: stat.name,
                cpu: (cpu * 10.0).round() as f32 / 10.0,
                rss: stat.pages * page,
            });
        }
        self.last = Some((now, ticks_now));
        busiest(all)
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq)]
struct Stat {
    name: String,
    ticks: u64,
    started: u64,
    pages: u64,
}

/// `/proc/PID/stat`. The name is in brackets and may hold brackets and spaces itself.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse(stat: &[u8]) -> Option<Stat> {
    let stat = String::from_utf8_lossy(stat);
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let name = stat.get(open + 1..close)?.to_owned();
    // The third field, the state, is the first after the name.
    let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
    Some(Stat {
        name,
        ticks: field(14)? + field(15)?,
        started: field(22)?,
        pages: field(24)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_may_look_like_the_rest_of_the_line() {
        let line = b"42 (a) S 1 (b) R 1 42 42 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 4 0 9876 1000000 512 18446744073709551615\n";
        let stat = parse(line).unwrap();
        assert_eq!(
            (stat.name.as_str(), stat.ticks, stat.started, stat.pages),
            ("a) S 1 (b", 300, 9876, 512)
        );
        assert_eq!(parse(b"42 (gone"), None);
        assert_eq!(parse(b"42 (short) S 1 2"), None);
    }

    #[test]
    fn the_busiest_come_first_then_the_largest() {
        let top = |pid, cpu, rss| Top {
            pid,
            name: String::new(),
            cpu,
            rss,
        };
        let mut all = vec![top(1, 0.0, 5), top(2, 80.0, 1), top(3, 0.0, 9)];
        all.extend((10..200).map(|pid| top(pid, 0.0, 0)));
        let top = busiest(all);
        assert_eq!(top.len(), COUNT);
        assert_eq!([top[0].pid, top[1].pid, top[2].pid], [2, 3, 1]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_process_is_found_working() {
        let mut processes = Processes::default();
        processes.sample();
        let start = Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(400) {
            std::hint::spin_loop();
        }
        // On a machine with more than that many busier ones, it may not be among them.
        let top = processes.sample();
        assert!(top.iter().all(|process| !process.name.is_empty()));
        assert!(top.iter().any(|process| process.cpu > 0.0), "{top:?}");
    }
}
