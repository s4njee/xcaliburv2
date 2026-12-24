//! How much of the processor other programs use (backlog.md G17.2). Only Linux says so.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use xdis_wire::Others;

/// A shorter time says little.
const INTERVAL: Duration = Duration::from_secs(5);
/// What belongs to the fleet beside the tasks: copies, checks and the coordinator.
const OURS: [&str; 5] = ["xdis2", "xdis", "xs", "xs-rs", "xq"];

struct Counters {
    /// Time in programs, not in the kernel, of all CPUs.
    programs: u64,
    total: u64,
    /// Of each task, by its session, and of each other program of the fleet, by its negative pid.
    ours: BTreeMap<i32, u64>,
    named: Option<String>,
}

pub(super) struct Sampler {
    root: PathBuf,
    last: Option<(Instant, Counters)>,
    shown: Option<Others>,
}

impl Default for Sampler {
    fn default() -> Self {
        // Another folder for tests.
        let root = std::env::var_os("XCAL_XDIS2_PROC").unwrap_or_else(|| "/proc".into());
        Self::new(root)
    }
}

impl Sampler {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            last: None,
            shown: None,
        }
    }

    /// `sessions` are those of the running tasks, and `names` the programs that always count.
    pub fn sample(&mut self, sessions: &BTreeSet<i32>, names: &[String]) -> Option<Others> {
        self.sample_at(Instant::now(), sessions, names)
    }

    fn sample_at(
        &mut self,
        now: Instant,
        sessions: &BTreeSet<i32>,
        names: &[String],
    ) -> Option<Others> {
        if let Some((at, _)) = &self.last
            && now.saturating_duration_since(*at) < INTERVAL
        {
            return self.shown.clone();
        }
        let Some(counters) = read(&self.root, sessions, names) else {
            (self.last, self.shown) = (None, None);
            return None;
        };
        let mut percent = self.shown.as_ref().and_then(|shown| shown.percent);
        if let Some((_, last)) = &self.last
            // The last seconds of a task that ended are not known, so that time does not count.
            && last.ours.keys().all(|key| counters.ours.contains_key(key))
        {
            let ours: u64 = counters
                .ours
                .iter()
                .map(|(key, time)| time.saturating_sub(last.ours.get(key).copied().unwrap_or(0)))
                .sum();
            let others = counters
                .programs
                .saturating_sub(last.programs)
                .saturating_sub(ours);
            let total = counters.total.saturating_sub(last.total);
            if total > 0 {
                percent = Some((others as f64 / total as f64 * 100.0).min(100.0));
            }
        }
        self.shown = Some(Others {
            percent,
            program: counters.named.clone(),
        });
        self.last = Some((now, counters));
        self.shown.clone()
    }
}

fn read(root: &Path, sessions: &BTreeSet<i32>, names: &[String]) -> Option<Counters> {
    let stat = fs::read_to_string(root.join("stat")).ok()?;
    let line = stat.lines().find_map(|line| line.strip_prefix("cpu "))?;
    let times: Vec<u64> = line
        .split_whitespace()
        .filter_map(|time| time.parse().ok())
        .collect();
    let mut counters = Counters {
        programs: times.iter().take(2).sum(),
        // The time of guests is in that of programs already.
        total: times.iter().take(8).sum(),
        ours: BTreeMap::new(),
        named: None,
    };
    for entry in fs::read_dir(root).ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The name is in parentheses, and may have some of its own.
        let Some((name, fields)) = stat
            .split_once('(')
            .and_then(|(_, rest)| rest.rsplit_once(')'))
        else {
            continue;
        };
        let fields: Vec<i64> = fields
            .split_whitespace()
            .skip(1)
            .filter_map(|field| field.parse().ok())
            .collect();
        // session; utime and cutime, which is that of the children that ended.
        let (Some(&session), Some(&own), Some(&children)) =
            (fields.get(2), fields.get(10), fields.get(12))
        else {
            continue;
        };
        let session = session as i32;
        let key = if sessions.contains(&session) {
            session
        } else if OURS.contains(&name) {
            -pid
        } else {
            if counters.named.is_none() {
                counters.named = known(&entry.path(), name, names);
            }
            continue;
        };
        *counters.ours.entry(key).or_default() += (own + children).max(0) as u64;
    }
    Some(counters)
}

/// The program if it is a game, or one of `names`.
fn known(process: &Path, name: &str, names: &[String]) -> Option<String> {
    let line = fs::read(process.join("cmdline")).ok()?;
    let line = String::from_utf8_lossy(&line);
    let mut words = line.split('\0');
    // Windows programs name themselves with their own paths.
    let program = words.next()?.rsplit(['/', '\\']).next()?.to_owned();
    let found = names
        .iter()
        .find(|known| known.eq_ignore_ascii_case(&program) || known.eq_ignore_ascii_case(name));
    if let Some(found) = found {
        return Some(found.clone());
    }
    if words.any(|word| word == "SteamLaunch") {
        return Some("a Steam game".into());
    }
    (name == "gamescope" || program == "gamescope").then(|| "gamescope".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(root: &Path, programs: u64, idle: u64) {
        let text = format!("cpu  {programs} 0 50 {idle} 0 0 0 0 0 0\ncpu0 1 2 3 4\n");
        fs::write(root.join("stat"), text).unwrap();
    }

    fn process(root: &Path, pid: i32, name: &str, session: i32, times: (u64, u64), line: &str) {
        let folder = root.join(pid.to_string());
        fs::create_dir_all(&folder).unwrap();
        let (own, children) = times;
        let stat = format!(
            "{pid} ({name}) S 1 {pid} {session} 0 -1 4194304 0 0 0 0 {own} 7 {children} 9 20 0 1 0"
        );
        fs::write(folder.join("stat"), stat).unwrap();
        fs::write(folder.join("cmdline"), line.replace(' ', "\0")).unwrap();
    }

    #[test]
    fn own_encodes_are_not_the_load_of_others() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let sessions = BTreeSet::from([100]);
        let mut sampler = Sampler::new(root);
        assert_eq!(sampler.sample_at(at(0), &sessions, &[]), None);
        cpu(root, 1000, 1000);
        process(root, 100, "xdis2", 100, (10, 0), "xdis2 agent-worker");
        process(root, 101, "ff (mpeg)", 100, (500, 0), "ffmpeg -i x");
        process(root, 200, "xs", 7, (50, 0), "xs --server");
        process(root, 300, "make", 7, (5, 100), "make");
        let first = sampler.sample_at(at(10), &sessions, &[]).unwrap();
        assert_eq!((first.percent, first.program), (None, None));
        // 1000 more: 600 of the encode, 100 of a copy and 300 of the compiler.
        cpu(root, 2000, 1000);
        process(root, 101, "ff (mpeg)", 100, (1100, 0), "ffmpeg -i x");
        process(root, 200, "xs", 7, (50, 100), "xs --server");
        assert_eq!(
            sampler.sample_at(at(11), &sessions, &[]).unwrap().percent,
            None,
            "too soon"
        );
        let second = sampler.sample_at(at(20), &sessions, &[]).unwrap();
        assert_eq!(second.percent, Some(30.0));
        // The encode ended, with work that nobody counted.
        fs::remove_dir_all(root.join("100")).unwrap();
        fs::remove_dir_all(root.join("101")).unwrap();
        cpu(root, 4000, 1000);
        let third = sampler
            .sample_at(at(30), &BTreeSet::new(), &["Blender".into()])
            .unwrap();
        assert_eq!(third.percent, Some(30.0));
        cpu(root, 4000, 2000);
        let fourth = sampler.sample_at(at(40), &BTreeSet::new(), &[]).unwrap();
        assert_eq!(fourth.percent, Some(0.0));
    }

    #[test]
    fn games_and_named_programs_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        cpu(root, 1, 1);
        process(root, 300, "bash", 300, (1, 0), "bash");
        let names = ["blender".to_owned()];
        let named = || read(root, &BTreeSet::new(), &names).unwrap().named;
        assert_eq!(named(), None);
        let line = "/home/x/reaper SteamLaunch AppId=1 -- proton";
        process(root, 301, "reaper", 300, (1, 0), line);
        assert_eq!(named().unwrap(), "a Steam game");
        fs::remove_dir_all(root.join("301")).unwrap();
        process(root, 302, "wine", 300, (1, 0), "Z:\\opt\\Blender");
        assert_eq!(named().unwrap(), "blender");
    }
}
