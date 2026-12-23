//! Folders by frecency (research.md idea 25, plan §4.5): how often and how recently each folder
//! was opened in xxplorer, ranked the way `zoxide` ranks. The command palette lists the top
//! ones. Kept in `$XDG_STATE_HOME/xxplorer/frecency`, one `rank<TAB>last-visit<TAB>path` line
//! per folder, paths as bytes.

use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// When the ranks add up to more than this, every rank shrinks by a tenth and the faded ones
/// are dropped, so old habits give way to new ones and the file stays small.
const AGING: f64 = 9000.0;

#[derive(Clone, Debug, PartialEq)]
struct Visit {
    path: PathBuf,
    rank: f64,
    /// Seconds since the epoch.
    last: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Frecency {
    file: PathBuf,
    visits: Vec<Visit>,
}

impl Frecency {
    pub fn load(file: PathBuf) -> Self {
        let visits = std::fs::read(&file)
            .map(|bytes| {
                bytes
                    .split(|&b| b == b'\n')
                    .filter_map(|line| {
                        let mut fields = line.splitn(3, |&b| b == b'\t');
                        let rank = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
                        let last = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
                        let path =
                            PathBuf::from(std::ffi::OsString::from_vec(fields.next()?.to_vec()));
                        path.is_absolute().then_some(Visit { path, rank, last })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { file, visits }
    }

    /// Count a visit to `path` at `now` (seconds since the epoch).
    pub fn visit(&mut self, path: &Path, now: u64) {
        match self.visits.iter_mut().find(|v| v.path == path) {
            Some(visit) => {
                visit.rank += 1.0;
                visit.last = now;
            }
            None => self.visits.push(Visit {
                path: path.to_owned(),
                rank: 1.0,
                last: now,
            }),
        }
        if self.visits.iter().map(|v| v.rank).sum::<f64>() > AGING {
            for visit in &mut self.visits {
                visit.rank *= 0.9;
            }
            self.visits.retain(|v| v.rank >= 1.0);
        }
    }

    /// The `n` best folders at `now`: rank weighted by how recent the last visit was.
    pub fn top(&self, n: usize, now: u64) -> Vec<PathBuf> {
        let mut scored: Vec<(f64, &Path)> = self
            .visits
            .iter()
            .map(|v| (score(v, now), v.path.as_path()))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        scored
            .into_iter()
            .take(n)
            .map(|(_, p)| p.to_owned())
            .collect()
    }

    /// The `n` folders visited last, newest first.
    pub fn latest(&self, n: usize) -> Vec<PathBuf> {
        let mut visits: Vec<&Visit> = self.visits.iter().collect();
        visits.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.path.cmp(&b.path)));
        visits.into_iter().take(n).map(|v| v.path.clone()).collect()
    }

    /// Forget every folder.
    pub fn clear(&mut self) {
        self.visits.clear();
    }

    pub fn forget(&mut self, path: &Path) {
        self.visits.retain(|v| v.path != path);
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("tmp");
        let mut out = Vec::new();
        for v in &self.visits {
            write!(out, "{}\t{}\t", v.rank, v.last)?;
            out.extend_from_slice(v.path.as_os_str().as_bytes());
            out.push(b'\n');
        }
        std::fs::write(&tmp, out)?;
        std::fs::rename(&tmp, &self.file)
    }
}

fn score(visit: &Visit, now: u64) -> f64 {
    let age = now.saturating_sub(visit.last);
    let weight = if age < 3600 {
        4.0
    } else if age < 86_400 {
        2.0
    } else if age < 7 * 86_400 {
        0.5
    } else {
        0.25
    };
    visit.rank * weight
}

/// The default file: `$XDG_STATE_HOME/xxplorer/frecency`.
pub fn default_file() -> PathBuf {
    crate::paths::state_home().join("xxplorer/frecency")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    #[test]
    fn often_and_recent_rank_first() {
        let mut f = Frecency::default();
        let now = 100 * DAY;
        for _ in 0..10 {
            f.visit(Path::new("/old/favourite"), now - 30 * DAY);
        }
        f.visit(Path::new("/today"), now - 60);
        f.visit(Path::new("/today"), now - 30);
        f.visit(Path::new("/once/long/ago"), now - 60 * DAY);
        // 10 visits a month ago (×0.25 = 2.5) beat 2 visits this hour (×4 = 8)? No: recent wins.
        assert_eq!(
            f.top(3, now),
            [
                PathBuf::from("/today"),
                PathBuf::from("/old/favourite"),
                PathBuf::from("/once/long/ago")
            ]
        );
        assert_eq!(f.top(1, now).len(), 1);
    }

    #[test]
    fn round_trips_byte_paths_and_ages_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("frecency");
        let mut f = Frecency::load(file.clone());
        let odd = PathBuf::from(std::ffi::OsString::from_vec(b"/caf\xe9 dir".to_vec()));
        f.visit(&odd, 10);
        f.visit(Path::new("/a"), 20);
        f.save().unwrap();
        let again = Frecency::load(file);
        assert_eq!(again.visits, f.visits);
        let mut busy = Frecency::default();
        for i in 0..9100 {
            busy.visit(Path::new("/hot"), i);
        }
        busy.visit(Path::new("/cold"), 1);
        // Enough later visits to pass the limit again: every rank shrinks, and /cold's 1.0
        // falls below 1.
        for i in 0..1000 {
            busy.visit(Path::new("/hot"), 9200 + i);
        }
        assert!(
            busy.visits.iter().all(|v| v.path != Path::new("/cold")),
            "faded out"
        );
        let mut f = again;
        f.forget(Path::new("/a"));
        assert_eq!(f.top(5, 30), [odd]);
    }
}
