//! What a first plan could protect, and where to (GUI-9). It only looks.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use xb_proto::{App, Suggested, Suggestions};

/// Docker does not answer at all while it hangs.
const PATIENCE: Duration = Duration::from_secs(3);

pub fn suggest(system: bool) -> Suggestions {
    let homes: Vec<PathBuf> = if system {
        let homes = [Path::new("/home"), Path::new("/Users"), Path::new("/root")];
        homes.map(Path::to_owned).into()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .into_iter()
            .collect()
    };
    let whose = if system {
        "The files of everybody here"
    } else {
        "Your files"
    };
    let mut sources: Vec<_> = homes
        .into_iter()
        .filter(|path| fs::read_dir(path).is_ok_and(|mut it| it.next().is_some()))
        .filter_map(|path| folder(&path, true, whose))
        .collect();
    let note = if system {
        "Settings of this computer"
    } else {
        "Settings of this computer. Your user may not read all of them, and what it cannot read \
         counts as an error"
    };
    sources.extend(folder(Path::new("/etc"), system, note));
    let folders = ["/var/run/postgresql", "/tmp"];
    if folders.iter().any(|it| has_postgres(Path::new(it))) {
        sources.push(app("postgres", None, SERVER));
    }
    let sockets = [
        "/run/mysqld/mysqld.sock",
        "/var/lib/mysql/mysql.sock",
        "/tmp/mysql.sock",
    ];
    if sockets.iter().any(|it| Path::new(it).exists()) {
        sources.push(app("mysql", None, SERVER));
    }
    sources.extend(containers(&docker().unwrap_or_default()));
    Suggestions {
        sources,
        disks: disks(),
    }
}

/// One that does not work would let the whole backup fail, so nothing is
/// chosen that needs a login.
const SERVER: &str = "Runs here. The user of the service has to get in without a password";

fn folder(path: &Path, usual: bool, note: &str) -> Option<Suggested> {
    let text = path.to_str()?;
    path.is_dir().then(|| Suggested {
        path: Some(text.into()),
        usual,
        note: note.into(),
        ..Suggested::default()
    })
}

fn app(kind: &str, container: Option<&str>, note: &str) -> Suggested {
    Suggested {
        app: Some(App {
            kind: kind.into(),
            container: container.map(Into::into),
            name: container.map(|name| format!("{kind}-{name}")),
            ..App::default()
        }),
        note: note.into(),
        ..Suggested::default()
    }
}

fn has_postgres(folder: &Path) -> bool {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names = entries.map(|entry| entry.file_name());
    names.any(|name| {
        let name = name.to_string_lossy();
        name.starts_with(".s.PGSQL.") && !name.ends_with(".lock")
    })
}

/// Names and images of the containers that run.
fn docker() -> Option<String> {
    let mut child = Command::new("docker")
        .args(["ps", "--format", "{{.Names}}\t{{.Image}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = child.stdout.take()?;
    let (sender, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(std::io::read_to_string(output));
    });
    let answer = answer.recv_timeout(PATIENCE);
    if answer.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    answer.ok()?.ok()
}

fn containers(list: &str) -> Vec<Suggested> {
    let known = |line: &str| {
        let (name, image) = line.split_once('\t')?;
        let image = image.rsplit('/').next()?;
        let image = image.split([':', '@']).next()?;
        let kind = match image {
            "postgres" | "postgis" | "pgvector" => "postgres",
            "mysql" | "mariadb" => "mysql",
            _ => return None,
        };
        let note = "Runs in a container of Docker, with the login that its variables have";
        Some(app(kind, Some(name), note))
    };
    list.lines().filter_map(known).collect()
}

/// Other disks below the folders where people find them.
fn disks() -> Vec<String> {
    let children = |folder: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect()
    };
    let mut places = Vec::new();
    for folder in ["/mnt", "/Volumes", "/media"] {
        places.extend(children(Path::new(folder)));
    }
    // Here each user has a folder.
    for folder in ["/media", "/run/media"] {
        for user in children(Path::new(folder)) {
            places.extend(children(&user));
        }
    }
    let mut disks: Vec<String> = places
        .iter()
        .filter(|place| is_disk(place))
        .filter_map(|place| place.to_str().map(Into::into))
        .collect();
    disks.sort();
    disks
}

/// Something else than the disk of the system is mounted there, and this
/// process may write to it.
fn is_disk(place: &Path) -> bool {
    let device = |path: &Path| fs::symlink_metadata(path).ok().map(|it| it.dev());
    let (Some(own), Some(parent)) = (device(place), place.parent().and_then(device)) else {
        return false;
    };
    let writable = rustix::fs::access(place, rustix::fs::Access::WRITE_OK).is_ok();
    place.is_dir() && own != parent && writable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn databases_in_containers_are_found() {
        let list = "db\tpostgres:17\nweb\tnginx\nshop\tregistry.example:5000/library/mariadb@sha256:0\n\
                    fake\tpostgres-exporter:1\n";
        let found = containers(list);
        let apps: Vec<_> = found.iter().map(|it| it.app.as_ref().unwrap()).collect();
        assert_eq!(apps.len(), 2);
        assert_eq!(
            (&*apps[0].kind, apps[0].container.as_deref()),
            ("postgres", Some("db"))
        );
        assert_eq!(
            (&*apps[1].kind, apps[1].container.as_deref()),
            ("mysql", Some("shop"))
        );
        assert!(found.iter().all(|it| !it.usual));
    }

    #[test]
    fn a_folder_of_the_same_disk_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("mnt");
        fs::create_dir(&folder).unwrap();
        assert!(!is_disk(&folder));
        assert!(!has_postgres(&folder));
        fs::write(folder.join(".s.PGSQL.5432"), "").unwrap();
        assert!(has_postgres(&folder));
    }
}
