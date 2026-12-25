//! Which services, apps and processes use a drive, and which files they have open there.
use super::linux_drives::lock;
use crate::{
    drives::{Group, OpenFile, Order, User, Users},
    model::{ProcessId, safe_text},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use x_block::{Kind, Map, Number};

/// Open files are read no more often than this.
const PAUSE: Duration = Duration::from_secs(2);
/// A new question gets its first answer after this: a rate needs two readings.
const FIRST: Duration = Duration::from_millis(500);
const MOST: usize = 200;

/// A process that reads or writes something, somewhere.
#[derive(Clone, Debug)]
pub(super) struct Active {
    pub id: ProcessId,
    pub name: String,
    pub io: f64,
}

pub(super) struct Ask {
    pub order: Order,
    pub map: Arc<Map>,
    pub active: Vec<Active>,
    /// Processes of other users, whose files cannot be read.
    pub hidden: usize,
}

/// Looks in a thread of its own, because thousands of open files take a while. It ends when this
/// is dropped.
pub(super) struct Watcher {
    send: mpsc::Sender<Ask>,
    latest: Arc<Mutex<Option<Users>>>,
}

impl Watcher {
    pub fn start() -> Self {
        let (send, asks) = mpsc::channel::<Ask>();
        let latest = Arc::new(Mutex::new(None));
        let output = latest.clone();
        let _ = thread::Builder::new()
            .name("xtop-drive-users".into())
            .spawn(move || {
                crate::terminal::capture_worker_panics();
                let mut look = Look::new(Path::new("/"));
                let Ok(mut ask) = asks.recv() else { return };
                look.count();
                let mut next = Instant::now() + FIRST;
                loop {
                    // The newest question counts, and what it says about the processes.
                    loop {
                        match asks.recv_timeout(next.saturating_duration_since(Instant::now())) {
                            Ok(newer) => {
                                if newer.order != ask.order {
                                    next = next.min(Instant::now() + FIRST);
                                }
                                ask = newer;
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    next = Instant::now() + PAUSE;
                    let users = look.look(&ask, Instant::now());
                    *lock(&output) = Some(users);
                }
            });
        Self { send, latest }
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.send.send(ask);
    }

    pub fn latest(&self) -> Option<Users> {
        lock(&self.latest).clone()
    }
}

type Counted = HashMap<String, HashMap<Number, (u64, u64)>>;

struct Look {
    root: PathBuf,
    counted: Option<(Instant, Counted)>,
    positions: HashMap<(ProcessId, u32), (Instant, String, u64)>,
}

impl Look {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            counted: None,
            positions: HashMap::new(),
        }
    }

    /// The control groups' counters, to compare the next ones with.
    fn count(&mut self) -> Option<Counted> {
        let groups = x_block::groups(&self.root)?;
        let counted: Counted = groups
            .into_iter()
            .map(|group| (group.path, group.devices))
            .collect();
        self.counted = Some((Instant::now(), counted.clone()));
        Some(counted)
    }

    fn look(&mut self, ask: &Ask, now: Instant) -> Users {
        let map = &*ask.map;
        let mut users = Users {
            target: ask.order.target.clone(),
            process: ask.order.process,
            ..Users::default()
        };
        let Some(target) = target(map, &ask.order.target) else {
            users.notes.push("This drive is gone".into());
            return users;
        };
        let mut on: HashSet<usize> = map.all_on(target).into_iter().collect();
        on.insert(target);
        let drives = map.drives_under(target);

        // What the kernel counted for each service and app.
        let before = self.counted.take();
        let mut groups: HashMap<String, Group> = HashMap::new();
        let counted = self.count();
        if let (Some((then, before)), Some(counted)) = (&before, &counted) {
            let took = now
                .saturating_duration_since(*then)
                .as_secs_f64()
                .max(0.001);
            for (path, devices) in counted {
                let (mut read, mut written) = (0, 0);
                for drive in &drives {
                    let Some(number) = map.nodes()[*drive].number else {
                        continue;
                    };
                    let (r, w) = devices.get(&number).copied().unwrap_or_default();
                    // A group that is new began at zero.
                    let (r0, w0) = before
                        .get(path)
                        .and_then(|devices| devices.get(&number))
                        .copied()
                        .unwrap_or_default();
                    read += r.saturating_sub(r0);
                    written += w.saturating_sub(w0);
                }
                if read + written > 0 {
                    groups.insert(
                        path.clone(),
                        Group {
                            name: group_name(path),
                            read: Some(read as f64 / took),
                            write: Some(written as f64 / took),
                            ..Group::default()
                        },
                    );
                }
            }
        }

        // Who has files open there.
        let mut spaces = HashMap::new();
        let mut positions = HashMap::new();
        for active in &ask.active {
            let folder = self.root.join("proc").join(active.id.pid.to_string());
            let files = open_files(map, &folder, &on, &mut spaces);
            if files.is_empty() {
                continue;
            }
            if ask.order.process == Some(active.id) {
                for (fd, path, position) in &files {
                    let key = (active.id, *fd);
                    let speed = self
                        .positions
                        .get(&key)
                        .filter(|(_, old, _)| old == path)
                        .and_then(|(then, _, old)| {
                            let took = now.saturating_duration_since(*then).as_secs_f64();
                            let moved = position.checked_sub(*old)?;
                            (took > 0.0).then(|| moved as f64 / took)
                        });
                    positions.insert(key, (now, path.clone(), *position));
                    users.files.push(OpenFile {
                        path: safe_text(path),
                        position: *position,
                        speed,
                    });
                }
            }
            let path = fs::read_to_string(folder.join("cgroup"))
                .ok()
                .and_then(|text| {
                    let line = text.lines().find_map(|line| line.strip_prefix("0::"))?;
                    Some(line.to_owned())
                })
                .unwrap_or_default();
            // The kernel may count for the slice it is in, not for its own group.
            let place = Path::new(&path)
                .ancestors()
                .filter_map(|path| path.to_str())
                .find(|path| groups.contains_key(*path))
                .unwrap_or(&path)
                .to_owned();
            groups
                .entry(place)
                .or_insert_with(|| Group {
                    name: group_name(&path),
                    ..Group::default()
                })
                .processes
                .push(User {
                    id: active.id,
                    name: active.name.clone(),
                    files: files.len() as u32,
                    io: active.io,
                });
        }
        self.positions = positions;
        users
            .files
            .sort_by(|a, b| b.speed.unwrap_or(0.0).total_cmp(&a.speed.unwrap_or(0.0)));
        users.files.truncate(MOST);

        users.groups = groups.into_values().collect();
        for group in &mut users.groups {
            group
                .processes
                .sort_by(|a, b| b.io.total_cmp(&a.io).then(a.id.pid.cmp(&b.id.pid)));
        }
        let rate = |group: &Group| group.read.unwrap_or(0.0) + group.write.unwrap_or(0.0);
        let io = |group: &Group| group.processes.iter().map(|user| user.io).sum::<f64>();
        users.groups.sort_by(|a, b| {
            b.measured()
                .cmp(&a.measured())
                .then(rate(b).total_cmp(&rate(a)))
                .then(io(b).total_cmp(&io(a)))
                .then_with(|| a.name.cmp(&b.name))
        });
        users.groups.truncate(MOST);

        if counted.is_none() {
            users.notes.push(
                "This system counts no I/O for each service (its io controller is off), so all are \
                 only likely"
                    .into(),
            );
        }
        if on
            .iter()
            .any(|&at| map.nodes()[at].kind == Kind::Pool("zfs"))
        {
            users
                .notes
                .push("ZFS writes are charged to nobody, so writers here are only likely".into());
        }
        if ask.hidden > 0 {
            users.notes.push(format!(
                "{} processes of other users cannot be looked into",
                ask.hidden
            ));
        }
        users
    }
}

fn target(map: &Map, name: &str) -> Option<usize> {
    if let Some(pool) = name.strip_prefix("pool:") {
        return map.nodes().iter().position(|node| {
            matches!(node.kind, Kind::Pool(_) | Kind::Array(_)) && safe_text(&node.name) == pool
        });
    }
    map.drives()
        .find(|(_, drive)| safe_text(&drive.id) == name)
        .map(|(at, _)| at)
}

type Mounts = HashMap<u32, Vec<usize>>;

/// The files a process has open on some of the nodes: descriptor, path and position. The files
/// themselves are never touched, because they can be on a share that hangs.
fn open_files(
    map: &Map,
    folder: &Path,
    on: &HashSet<usize>,
    spaces: &mut HashMap<PathBuf, Mounts>,
) -> Vec<(u32, String, u64)> {
    let mut space = None;
    let mut found = Vec::new();
    for entry in fs::read_dir(folder.join("fd"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        // Sockets, pipes and memory have no path.
        if !target.is_absolute() || target.starts_with("/proc") || target.starts_with("/memfd:") {
            continue;
        }
        let device = target
            .strip_prefix("/dev")
            .ok()
            .and_then(|name| map.device(name.to_str()?));
        if target.starts_with("/dev") && device.is_none() {
            continue;
        }
        let name = entry.file_name();
        let Ok(info) = fs::read_to_string(folder.join("fdinfo").join(&name)) else {
            continue;
        };
        let field = |key: &str| {
            info.lines()
                .find_map(|line| line.strip_prefix(key)?.trim().parse::<u64>().ok())
        };
        let here = match device {
            Some(device) => on.contains(&device),
            None => {
                let space = space.get_or_insert_with(|| {
                    fs::read_link(folder.join("ns/mnt")).unwrap_or_default()
                });
                let mounts = spaces.entry(space.clone()).or_insert_with(|| {
                    map.mounted(&fs::read_to_string(folder.join("mountinfo")).unwrap_or_default())
                });
                field("mnt_id:")
                    .and_then(|id| mounts.get(&u32::try_from(id).ok()?))
                    .is_some_and(|below| below.iter().any(|at| on.contains(at)))
            }
        };
        if here && let Some(fd) = name.to_str().and_then(|name| name.parse().ok()) {
            found.push((
                fd,
                target.to_string_lossy().into_owned(),
                field("pos:").unwrap_or(0),
            ));
        }
    }
    found.sort_by_key(|(fd, ..)| *fd);
    found
}

/// `smb.service` of `/system.slice/smb.service`. systemd writes `-` in a name as `\x2d`.
fn group_name(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or("");
    if last.is_empty() {
        return "the system itself".into();
    }
    safe_text(&last.replace("\\x2d", "-").replace("\\x40", "@"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn link(root: &Path, path: &str, target: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(target, path).unwrap();
    }

    const MOUNTS: &str = "30 1 8:1 / / rw - ext4 /dev/sda1 rw\n31 30 8:17 / /backup rw - ext4 /dev/sdb1 rw\n32 30 0:40 / /mnt/nas rw - nfs nas:/x rw\n";

    fn machine() -> (tempfile::TempDir, Arc<Map>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, minor) in [("sda", 0), ("sdb", 16)] {
            write(root, &format!("sys/block/{name}/size"), "100");
            write(
                root,
                &format!("sys/block/{name}/dev"),
                &format!("8:{minor}"),
            );
            write(root, &format!("sys/block/{name}/device/model"), "Disk");
            let part = format!("sys/block/{name}/{name}1");
            write(root, &format!("{part}/partition"), "1");
            write(root, &format!("{part}/size"), "90");
            write(root, &format!("{part}/dev"), &format!("8:{}", minor + 1));
        }
        write(root, "proc/self/mountinfo", MOUNTS);
        let map = Arc::new(Map::read(root).unwrap());
        (dir, map)
    }

    fn process(root: &Path, pid: u32, group: &str, files: &[(&str, u32, u64)]) -> Active {
        let folder = format!("proc/{pid}");
        write(
            root,
            &format!("{folder}/cgroup"),
            &format!("1:name=x:/old\n0::{group}\n"),
        );
        write(root, &format!("{folder}/mountinfo"), MOUNTS);
        link(root, &format!("{folder}/fd/0"), "pipe:[77]");
        for (index, (path, mount, position)) in files.iter().enumerate() {
            let fd = index + 3;
            link(root, &format!("{folder}/fd/{fd}"), path);
            write(
                root,
                &format!("{folder}/fdinfo/{fd}"),
                &format!("pos:\t{position}\nflags:\t0100002\nmnt_id:\t{mount}\n"),
            );
        }
        Active {
            id: ProcessId { pid, started: 5 },
            name: format!("p{pid}"),
            io: f64::from(pid),
        }
    }

    fn ask(map: &Arc<Map>, active: &[Active], process: Option<u32>) -> Ask {
        Ask {
            order: Order {
                target: "sdb".into(),
                process: process.map(|pid| ProcessId { pid, started: 5 }),
            },
            map: map.clone(),
            active: active.to_vec(),
            hidden: 3,
        }
    }

    #[test]
    fn services_are_measured_and_processes_likely() {
        let (dir, map) = machine();
        let root = dir.path();
        let stat = |group: &str, a: u64, b: u64| {
            let text = format!("8:0 rbytes={a} wbytes=0\n8:16 rbytes=0 wbytes={b}\n");
            write(root, &format!("sys/fs/cgroup{group}/io.stat"), &text);
        };
        stat("/app.slice", 0, 1000);
        stat("/app.slice/terminal", 0, 1000);
        stat("/web", 0, 0);
        let copy = process(
            root,
            40,
            "/app.slice/terminal/tab",
            &[("/backup/film", 31, 1 << 20), ("/home/film", 30, 1 << 20)],
        );
        let compiler = process(root, 90, "/build", &[("/home/x.o", 30, 9)]);
        let web = process(root, 50, "/web", &[("/backup/log\u{1b}[31m", 31, 5)]);
        let raw = process(root, 60, "", &[("/dev/sdb1", 30, 0), ("/dev/null", 30, 0)]);
        let share = process(root, 70, "/web", &[("/mnt/nas/x", 32, 5)]);
        let active = [copy, compiler, web, raw, share];

        let mut look = Look::new(root);
        look.count();
        let start = look.counted.as_ref().unwrap().0;
        stat("/app.slice", 7000, 5000);
        stat("/app.slice/terminal", 7000, 5000);
        let users = look.look(&ask(&map, &active, None), start + Duration::from_secs(2));

        let all: Vec<_> = users
            .groups
            .iter()
            .map(|g| {
                let pids: Vec<_> = g.processes.iter().map(|p| p.id.pid).collect();
                (g.name.as_str(), g.write.map(|w| w as u64), pids)
            })
            .collect();
        assert_eq!(
            all,
            [
                ("terminal", Some(2000), vec![40]),
                ("the system itself", None, vec![60]),
                ("web", None, vec![50]),
            ],
            "the compiler and the share's reader are not on this drive"
        );
        assert_eq!(users.groups[0].processes[0].files, 1);
        assert_eq!(
            users.notes,
            ["3 processes of other users cannot be looked into"]
        );
    }

    #[test]
    fn a_process_shows_where_it_is_in_its_files() {
        let (dir, map) = machine();
        let root = dir.path();
        let files = [("/backup/a", 31, 100), ("/backup/b", 31, 100)];
        let copy = [process(root, 40, "/x", &files)];
        let mut look = Look::new(root);
        let start = Instant::now();
        let first = look.look(&ask(&map, &copy, Some(40)), start);
        assert_eq!(first.files.len(), 2);
        assert!(first.files.iter().all(|file| file.speed.is_none()));
        assert!(first.notes[0].contains("only likely"), "{:?}", first.notes);

        write(root, "proc/40/fdinfo/4", "pos:\t4100\nmnt_id:\t31\n");
        write(root, "proc/40/fdinfo/3", "pos:\t10\nmnt_id:\t31\n");
        let next = look.look(&ask(&map, &copy, Some(40)), start + Duration::from_secs(2));
        let file = |path: &str, position, speed| OpenFile {
            path: path.into(),
            position,
            speed,
        };
        assert_eq!(
            next.files,
            [
                file("/backup/b", 4100, Some(2000.0)),
                file("/backup/a", 10, None)
            ]
        );
    }

    #[test]
    fn a_drive_that_left_says_so() {
        let (dir, map) = machine();
        let mut question = ask(&map, &[], None);
        question.order.target = "pool:tank".into();
        let users = Look::new(dir.path()).look(&question, Instant::now());
        assert_eq!(users.notes, ["This drive is gone"]);
    }
}
