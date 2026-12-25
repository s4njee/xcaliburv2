//! Where somebody is in the drives: the list, one drive's users, or one process's files there.
use crate::{
    drives::{Drive, Group, Order, User, Users},
    model::{ProcessId, Snapshot},
};
use crossterm::event::KeyCode;
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

/// An older xtop on the other machine doesn't answer. Nor does this one on macOS.
const PATIENCE: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct DriveView {
    /// The row under the cursor: a drive's id, or `pool:` and its name.
    pub selected: Option<String>,
    pub folded: HashSet<String>,
    /// The drive or pool whose users are shown, and since when.
    pub open: Option<(String, Instant)>,
    pub user: Option<ProcessId>,
    pub files: bool,
    pub scroll: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row<'a> {
    Pool {
        name: &'a str,
        members: Vec<&'a Drive>,
        folded: bool,
    },
    Drive {
        drive: &'a Drive,
        member: bool,
    },
}

impl Row<'_> {
    pub fn key(&self) -> String {
        match self {
            Self::Pool { name, .. } => pool_key(name),
            Self::Drive { drive, .. } => drive.id.clone(),
        }
    }

    pub fn members(&self) -> &[&Drive] {
        match self {
            Self::Pool { members, .. } => members,
            Self::Drive { drive, .. } => std::slice::from_ref(drive),
        }
    }
}

fn pool_key(name: &str) -> String {
    format!("pool:{name}")
}

fn load(drives: &[&Drive]) -> f64 {
    drives.iter().map(|drive| drive.load()).fold(0.0, f64::max)
}

/// The busiest first, and the members of a pool under it.
pub fn rows<'a>(drives: &'a [Drive], folded: &HashSet<String>) -> Vec<Row<'a>> {
    let mut pools: BTreeMap<&str, Vec<&Drive>> = BTreeMap::new();
    let mut parts: Vec<(Option<&str>, Vec<&Drive>)> = Vec::new();
    for drive in drives {
        match &drive.pool {
            Some(pool) => pools.entry(pool).or_default().push(drive),
            None => parts.push((None, vec![drive])),
        }
    }
    parts.extend(
        pools
            .into_iter()
            .map(|(name, members)| (Some(name), members)),
    );
    let busiest = |a: &[&Drive], b: &[&Drive]| {
        (load(b).total_cmp(&load(a))).then_with(|| a[0].name.cmp(&b[0].name))
    };
    for (_, members) in &mut parts {
        members.sort_by(|a, b| busiest(&[a], &[b]));
    }
    parts.sort_by(|(_, a), (_, b)| busiest(a, b));
    let mut rows = Vec::new();
    for (pool, members) in parts {
        let member = pool.is_some();
        if let Some(name) = pool {
            let folded = folded.contains(&pool_key(name));
            rows.push(Row::Pool {
                name,
                members: members.clone(),
                folded,
            });
            if folded {
                continue;
            }
        }
        rows.extend(
            members
                .into_iter()
                .map(|drive| Row::Drive { drive, member }),
        );
    }
    rows
}

/// The busiest drive that does something worth naming.
pub fn busiest(drives: &[Drive]) -> Option<&Drive> {
    drives
        .iter()
        .filter(|drive| drive.busy.is_some_and(|busy| busy >= 1.0))
        .max_by(|a, b| a.load().total_cmp(&b.load()))
}

fn everyone(users: &Users) -> impl Iterator<Item = (&Group, &User)> {
    (users.groups.iter()).flat_map(|group| group.processes.iter().map(move |user| (group, user)))
}

impl DriveView {
    /// What the sampler is to find out.
    pub fn order(&self) -> Option<Order> {
        let (target, _) = self.open.as_ref()?;
        Some(Order {
            target: target.clone(),
            process: self.user.filter(|_| self.files),
        })
    }

    pub fn close(&mut self) {
        self.open = None;
        self.user = None;
        self.files = false;
        self.scroll = 0;
    }

    /// The answer to what is open. None while it is on its way.
    pub fn users<'a>(&self, snapshot: &'a Snapshot) -> Option<&'a Users> {
        let (target, _) = self.open.as_ref()?;
        (snapshot.drive_users.as_ref()).filter(|users| snapshot.fixture || users.target == *target)
    }

    pub fn unanswered(&self) -> bool {
        (self.open.as_ref()).is_some_and(|(_, since)| since.elapsed() > PATIENCE)
    }

    /// The cursor's place in the list.
    pub fn index(&self, rows: &[Row]) -> usize {
        self.selected
            .as_ref()
            .and_then(|key| rows.iter().position(|row| row.key() == *key))
            .unwrap_or(0)
    }

    /// Whether the key meant something here.
    pub fn handle(&mut self, code: KeyCode, snapshot: &Snapshot) -> bool {
        let step = match code {
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::PageDown => 10,
            KeyCode::PageUp => -10,
            KeyCode::Home => isize::MIN,
            KeyCode::End => isize::MAX,
            _ => 0,
        };
        let moved =
            |at: usize, count: usize| at.saturating_add_signed(step).min(count.saturating_sub(1));
        if self.files {
            match code {
                KeyCode::Esc | KeyCode::Left => {
                    self.files = false;
                    self.scroll = 0;
                }
                _ if step != 0 => {
                    let files = self.users(snapshot).map_or(0, |users| users.files.len());
                    self.scroll = moved(self.scroll, files);
                }
                KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ') => {}
                _ => return false,
            }
            return true;
        }
        if self.open.is_some() {
            let everyone: Vec<_> = (self.users(snapshot).into_iter())
                .flat_map(everyone)
                .map(|(_, user)| user.id)
                .collect();
            let at = everyone.iter().position(|id| Some(*id) == self.user);
            match code {
                KeyCode::Esc | KeyCode::Left => self.close(),
                KeyCode::Enter | KeyCode::Right => {
                    self.user = at.or(Some(0)).and_then(|at| everyone.get(at).copied());
                    self.files = self.user.is_some();
                    self.scroll = 0;
                }
                _ if step != 0 => {
                    let at = moved(at.unwrap_or(0), everyone.len());
                    self.user = everyone.get(at).copied();
                }
                KeyCode::Char(' ') => {}
                _ => return false,
            }
            return true;
        }
        let rows = rows(&snapshot.drives, &self.folded);
        let at = self.index(&rows);
        let Some(row) = rows.get(at) else {
            return false;
        };
        match code {
            KeyCode::Enter => self.open = Some((row.key(), Instant::now())),
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                let pool = match row {
                    Row::Pool { name, .. } => Some(*name),
                    Row::Drive { drive, .. } => drive.pool.as_deref(),
                };
                if let Some(key) = pool.map(pool_key) {
                    let folded = self.folded.contains(&key);
                    let fold = match code {
                        KeyCode::Left => true,
                        KeyCode::Right => false,
                        _ => !folded,
                    };
                    if fold {
                        self.folded.insert(key.clone());
                        self.selected = Some(key);
                    } else {
                        self.folded.remove(&key);
                    }
                }
            }
            // Past the last drive come the file systems.
            KeyCode::Down | KeyCode::Char('j') if at + 1 == rows.len() => {
                self.scroll = moved(self.scroll, snapshot.mounts.len());
            }
            KeyCode::Up | KeyCode::Char('k') if self.scroll > 0 => self.scroll -= 1,
            _ if step != 0 => self.selected = rows.get(moved(at, rows.len())).map(Row::key),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[Row]) -> Vec<String> {
        (rows.iter())
            .map(|row| match row {
                Row::Pool { name, members, .. } => format!("{name}:{}", members.len()),
                Row::Drive { drive, .. } => drive.name.clone(),
            })
            .collect()
    }

    #[test]
    fn a_pool_is_as_busy_as_its_busiest_drive_and_folds() {
        let snapshot = Snapshot::fixture();
        let mut view = DriveView::default();
        let all = |view: &DriveView| names(&rows(&snapshot.drives, &view.folded));
        assert_eq!(all(&view), ["tank:3", "sda", "sdb", "sdc", "nvme0n1"]);
        view.handle(KeyCode::Down, &snapshot);
        view.handle(KeyCode::Char(' '), &snapshot);
        assert_eq!(all(&view), ["tank:3", "nvme0n1"]);
        assert_eq!(view.selected.as_deref(), Some("pool:tank"));
        view.handle(KeyCode::End, &snapshot);
        view.handle(KeyCode::Left, &snapshot);
        assert_eq!(all(&view).len(), 2, "that drive is in no pool");
        view.handle(KeyCode::Home, &snapshot);
        view.handle(KeyCode::Right, &snapshot);
        assert_eq!(all(&view).len(), 5);
    }

    #[test]
    fn enter_goes_in_and_escape_comes_out() {
        let snapshot = Snapshot::fixture();
        let mut view = DriveView::default();
        assert_eq!(view.order(), None);
        view.handle(KeyCode::Enter, &snapshot);
        let order = view.order().unwrap();
        assert_eq!((order.target.as_str(), order.process), ("pool:tank", None));
        view.handle(KeyCode::Down, &snapshot);
        view.handle(KeyCode::Enter, &snapshot);
        assert_eq!(view.order().unwrap().process.map(|id| id.pid), Some(1138));
        view.handle(KeyCode::Esc, &snapshot);
        assert_eq!(view.order().unwrap().process, None);
        assert_eq!(view.user.map(|id| id.pid), Some(1138), "still there");
        view.handle(KeyCode::Esc, &snapshot);
        assert_eq!(view.order(), None);
        assert!(
            !view.handle(KeyCode::Esc, &snapshot),
            "then the list closes"
        );
    }

    #[test]
    fn the_answer_to_another_question_is_not_shown() {
        let mut snapshot = Snapshot::fixture();
        snapshot.fixture = false;
        let mut view = DriveView::default();
        view.handle(KeyCode::Enter, &snapshot);
        assert!(view.users(&snapshot).is_some());
        view.close();
        view.handle(KeyCode::End, &snapshot);
        view.handle(KeyCode::Enter, &snapshot);
        assert!(view.users(&snapshot).is_none());
        view.handle(KeyCode::Enter, &snapshot);
        assert!(!view.files, "there is nobody to choose yet");
    }
}
