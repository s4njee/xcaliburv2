//! `xs backup`: dated backups that share unchanged files (UX-U10 to UX-U12).

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod support;

struct Place {
    root: tempfile::TempDir,
}

impl Place {
    /// `source` with two small files and a folder, and an ssh that notes its pid in `pids`.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("source/docs")).unwrap();
        fs::write(root.path().join("source/same"), "same").unwrap();
        fs::write(root.path().join("source/docs/notes"), "first").unwrap();
        let ssh = root.path().join("ssh");
        let text = format!(
            "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\necho $$ >> {}\nexec {} \"$@\"\n",
            root.path().join("pids").display(),
            support::fakessh().display()
        );
        fs::write(&ssh, text).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        Place { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(support::xs_rs());
        command.arg("backup").args(args).current_dir(self.root.path()).env("XSYNC_CONFIG", "");
        command.env("XSYNC_RSH", self.path("ssh")).env("XSYNC_REMOTE_PATH", support::xs_rs());
        // Whatever xs this computer has installed is not the one under test.
        command.env("PATH", "/usr/bin:/bin").env("HOME", self.root.path());
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The backups in `dest`, oldest first.
    fn names(&self, dest: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path(dest))
            .map(|entries| entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect())
            .unwrap_or_default();
        names.retain(|name: &String| name.starts_with("20"));
        names.sort();
        names
    }

    /// What is in the hidden folder besides the lock.
    fn hidden(&self, dest: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path(dest).join(".xs-backup"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "lock")
            .collect();
        names.sort();
        names
    }

    fn pids(&self) -> Vec<String> {
        fs::read_to_string(self.path("pids")).unwrap_or_default().lines().map(String::from).collect()
    }

    /// Make `names` look like backups that xs made.
    fn made_earlier(&self, dest: &str, names: &[&str]) {
        fs::create_dir_all(self.path(dest).join(".xs-backup")).unwrap();
        for name in names {
            fs::create_dir(self.path(dest).join(name)).unwrap();
        }
    }
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).ino()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < limit, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_backup_shares_what_did_not_change_and_leaves_the_last_one_alone() {
    // Here, pushed over ssh, and pulled over ssh.
    for (from, to) in [("source/", "dest"), ("source/", "host:dest"), ("host:source/", "dest")] {
        let place = Place::new();
        fs::write(place.path("source/mode"), "mode").unwrap();
        fs::hard_link(place.path("source/same"), place.path("source/same too")).unwrap();
        place.ok(&[from, to]);
        let first = place.path("dest").join(&place.names("dest")[0]);
        fs::write(place.path("source/docs/notes"), "second").unwrap();
        fs::remove_file(place.path("source/mode")).unwrap();
        fs::write(place.path("source/mode"), "mode").unwrap();
        fs::set_permissions(place.path("source/mode"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(place.path("source/new"), "new").unwrap();
        let mode = fs::metadata(first.join("mode")).unwrap().mode();
        place.ok(&[from, to]);
        let names = place.names("dest");
        assert_eq!(names.len(), 2, "{from} {to}: {names:?}");
        let second = place.path("dest").join(&names[1]);
        assert_eq!(fs::read_link(place.path("dest/latest")).unwrap(), Path::new(&names[1]));
        for name in ["same", "same too"] {
            assert_eq!(inode(&first.join(name)), inode(&second.join(name)), "{from} {to}: {name}");
        }
        assert_eq!(fs::read(first.join("docs/notes")).unwrap(), b"first");
        assert_eq!(fs::read(second.join("docs/notes")).unwrap(), b"second");
        assert_eq!(fs::metadata(first.join("mode")).unwrap().mode(), mode);
        assert_eq!(fs::metadata(second.join("mode")).unwrap().mode() & 0o777, 0o600);
        assert!(!first.join("new").exists());
        assert!(place.hidden("dest").is_empty(), "{:?}", place.hidden("dest"));
    }
}

/// Bytes that do not compress, so that a limit on the rate holds the copy up.
fn write_large(path: &Path) {
    let mut state = 7u64;
    let bytes: Vec<u8> = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    })
    .take(12 << 20)
    .collect();
    fs::write(path, bytes).unwrap();
}

const SLOW: [&str; 2] = ["--bwlimit=4m", "--no-auto-compress"];

#[test]
fn a_backup_that_is_cut_off_does_not_count_and_is_gone_on_from() {
    let place = Place::new();
    place.ok(&["source/", "host:dest"]);
    let first = place.names("dest");
    fs::write(place.path("source/arrived"), "arrived").unwrap();
    write_large(&place.path("source/docs/large"));
    fs::write(place.path("pids"), "").unwrap();
    let child = place.command(&[&SLOW[..], &["source/", "host:dest"]].concat()).spawn().unwrap();
    let mut part = PathBuf::new();
    wait_for("nothing arrived", || {
        let hidden = place.hidden("dest");
        part = place.path("dest/.xs-backup").join(hidden.first().map_or("none", |name| name));
        part.join("arrived").exists()
    });
    // The first connection is the keeper's, the second the copy's.
    assert!(Command::new("kill").arg(&place.pids()[1]).status().unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr(&output).contains("no backup was made"), "{output:?}");
    assert_eq!(place.names("dest"), first);
    assert_eq!(fs::read_link(place.path("dest/latest")).unwrap(), Path::new(&first[0]));
    let arrived = inode(&part.join("arrived"));

    place.ok(&["source/", "host:dest"]);
    let names = place.names("dest");
    assert_eq!(names.len(), 2);
    let second = place.path("dest").join(&names[1]);
    assert_eq!(inode(&second.join("arrived")), arrived, "what had arrived is used");
    assert_eq!(inode(&second.join("same")), inode(&place.path("dest").join(&first[0]).join("same")));
    assert!(fs::read(second.join("docs/large")).unwrap() == fs::read(place.path("source/docs/large")).unwrap());
    assert!(place.hidden("dest").is_empty(), "{:?}", place.hidden("dest"));
}

#[test]
fn losing_only_the_keepers_connection_does_not_lose_the_backup() {
    let place = Place::new();
    write_large(&place.path("source/large"));
    let child = place.command(&[&SLOW[..], &["source/", "host:dest"]].concat()).spawn().unwrap();
    wait_for("the copy did not start", || place.pids().len() == 2);
    assert!(Command::new("kill").arg(&place.pids()[0]).status().unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(place.names("dest").len(), 1);
    assert!(fs::read(place.path("dest/latest/large")).unwrap() == fs::read(place.path("source/large")).unwrap());
    assert!(place.hidden("dest").is_empty(), "{:?}", place.hidden("dest"));
}

#[test]
fn what_may_not_have_reached_the_disk_is_not_used() {
    let place = Place::new();
    // As after a power cut: a folder nobody marked as written out, with a file of the right
    // size and time and the wrong contents.
    let part = place.path("dest/.xs-backup/2026-01-01T00-00-00");
    fs::create_dir_all(&part).unwrap();
    fs::write(part.join("same"), "\0\0\0\0").unwrap();
    let time = fs::metadata(place.path("source/same")).unwrap().modified().unwrap();
    fs::File::options().write(true).open(part.join("same")).unwrap().set_modified(time).unwrap();
    place.ok(&["source/", "dest"]);
    assert_eq!(fs::read(place.path("dest/latest/same")).unwrap(), b"same");
    assert!(place.hidden("dest").is_empty(), "{:?}", place.hidden("dest"));
}

#[test]
fn a_file_that_cannot_be_copied_means_no_backup() {
    let place = Place::new();
    let closed = place.path("source/closed");
    fs::write(&closed, "closed").unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&closed).is_ok() {
        return; // root reads everything
    }
    let output = place.run(&["source/", "dest"]);
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    assert!(stderr(&output).contains("some files could not be copied"), "{output:?}");
    assert!(place.names("dest").is_empty() && !place.path("dest/latest").exists());
    place.ok(&["--exclude=closed", "source/", "dest"]);
    assert_eq!(place.names("dest").len(), 1);
}

#[test]
fn two_backups_into_one_folder_do_not_mix() {
    let place = Place::new();
    write_large(&place.path("source/large"));
    let first = place.command(&[&["--bwlimit=1m"], &SLOW[1..], &["source/", "dest"]].concat()).spawn().unwrap();
    wait_for("the first did not start", || place.path("dest/.xs-backup/lock").exists() && !place.hidden("dest").is_empty());
    let output = place.run(&["source/", "dest"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("another backup is using"), "{output:?}");
    let output = first.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(place.names("dest").len(), 1);
}

#[test]
fn a_folder_without_write_permission_is_backed_up_and_pruned() {
    let place = Place::new();
    for dir in ["source/docs", "source"] {
        fs::set_permissions(place.path(dir), fs::Permissions::from_mode(0o555)).unwrap();
    }
    place.ok(&["source/", "dest"]);
    place.ok(&["source/", "dest"]);
    let names = place.names("dest");
    assert_eq!(names.len(), 2);
    assert_eq!(fs::metadata(place.path("dest").join(&names[1])).unwrap().mode() & 0o777, 0o555);
    place.ok(&["prune", "--keep=last=1", "--yes", "dest"]);
    assert_eq!(place.names("dest"), names[1..]);
    assert_eq!(fs::read(place.path("dest/latest/same")).unwrap(), b"same");
    // For the temporary folder to go.
    for dir in ["source", "source/docs", "dest/latest/", "dest/latest/docs"] {
        fs::set_permissions(place.path(dir), fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn backups_inside_what_is_backed_up_are_left_out() {
    let place = Place::new();
    for (index, (source, notes)) in [("source/", "docs/notes"), ("source", "source/docs/notes")].into_iter().enumerate() {
        let dest = format!("source/docs/back[up]{index}");
        for _ in 0..2 {
            place.ok(&[source, &dest]);
        }
        let latest = place.path(&dest).join("latest");
        assert!(latest.join(notes).exists(), "{source}");
        assert!(!latest.join(notes).with_file_name(format!("back[up]{index}")).exists(), "{source}");
    }
    let output = place.run(&["source/", "source"]);
    assert!(stderr(&output).contains("are the same"), "{output:?}");
}

#[test]
fn a_dry_run_makes_nothing() {
    let place = Place::new();
    place.ok(&["source/", "dest"]);
    let names = place.names("dest");
    fs::write(place.path("source/docs/notes"), "second").unwrap();
    let listed = place.ok(&["-ni", "source/", "dest"]);
    assert!(listed.contains("docs/notes") && !listed.contains("same"), "{listed}");
    assert_eq!(place.names("dest"), names);
    assert!(place.hidden("dest").is_empty());
}

#[test]
fn versions_are_listed_and_restored() {
    for dest in ["dest", "host:dest"] {
        let place = Place::new();
        place.ok(&["source/", dest]);
        place.ok(&["source/", dest]);
        fs::write(place.path("source/docs/notes"), "second version").unwrap();
        place.ok(&["source/", dest]);
        let names = place.names("dest");
        assert_eq!(place.ok(&["list", dest]), format!("{}\n{}\n{}  (latest)\n", names[0], names[1], names[2]));
        let versions = place.ok(&["versions", dest, "docs/notes"]);
        let lines: Vec<_> = versions.lines().collect();
        assert_eq!(lines.len(), 2, "{versions}");
        assert!(
            lines[0].starts_with(&format!("{}  5 bytes", names[0])) && lines[1].starts_with(&format!("{}  14 bytes", names[2])),
            "{versions}"
        );

        place.ok(&["restore", "--to=out", dest, "docs/notes"]);
        assert_eq!(fs::read(place.path("out/notes")).unwrap(), b"second version");
        let output = place.run(&["restore", "--to", "out", "--from", &names[1], dest, "docs/notes"]);
        assert!(stderr(&output).contains("restore replaces nothing"), "{output:?}");
        assert_eq!(fs::read(place.path("out/notes")).unwrap(), b"second version");
        place.ok(&["restore", "--to", "older", "--from", &names[1], dest, "docs"]);
        assert_eq!(fs::read(place.path("older/docs/notes")).unwrap(), b"first");
        place.ok(&["restore", "--to=all", dest, "."]);
        assert_eq!(fs::read(place.path("all/docs/notes")).unwrap(), b"second version");
        // The restored file is a copy: changing it changes no backup.
        assert_ne!(inode(&place.path("all/same")), inode(&place.path("dest/latest/same")));
        for (args, why) in [
            (vec!["restore", "--to=x", "--from=2020", dest, "same"], "the first backup is of"),
            (vec!["restore", "--to=x", dest, "gone"], "is not in the backup of"),
            (vec!["restore", "--to=x", dest, "../same"], "without .."),
            (vec!["versions", dest, "gone"], "in none of the 3 backups"),
        ] {
            let output = place.run(&args);
            assert!(!output.status.success() && stderr(&output).contains(why), "{args:?}: {output:?}");
        }
    }
}

#[test]
fn pruning_shows_first_and_deletes_only_backups() {
    for dest in ["dest", "host:dest"] {
        let place = Place::new();
        let made = ["2026-01-01T10-00-00", "2026-01-02T10-00-00", "2026-01-02T20-00-00", "2026-01-03T10-00-00"];
        place.made_earlier("dest", &made);
        let others = ["2026-01-01", "photos", "2026-01-01T10-00-00.old"];
        for other in others {
            fs::create_dir(place.path("dest").join(other)).unwrap();
        }
        // A link that is named as a backup, to something that must stay.
        fs::create_dir(place.path("precious")).unwrap();
        fs::write(place.path("precious/file"), "kept").unwrap();
        symlink(place.path("precious"), place.path("dest/2026-01-01T09-00-00")).unwrap();

        let shown = place.ok(&["prune", "--keep=daily=2", dest]);
        assert!(shown.contains(&format!("delete  {}", made[0])) && shown.contains(&format!("delete  {}", made[1])), "{shown}");
        assert!(shown.contains("nothing was deleted"), "{shown}");
        assert!(made.iter().all(|name| place.path("dest").join(name).exists()));

        place.ok(&["prune", "--keep", "daily=2", "--yes", dest]);
        let left: Vec<_> = made.iter().filter(|name| place.path("dest").join(name).exists()).collect();
        assert_eq!(left, [&made[2], &made[3]]);
        assert!(others.iter().all(|name| place.path("dest").join(name).is_dir()));
        assert_eq!(fs::read(place.path("precious/file")).unwrap(), b"kept");
        assert!(place.hidden("dest").is_empty());
    }
}

#[test]
fn uses_that_cannot_work_are_refused() {
    let place = Place::new();
    fs::create_dir_all(place.path("not ours/2026-01-01T10-00-00")).unwrap();
    fs::create_dir_all(place.path("folder/latest")).unwrap();
    for (args, why) in [
        (&["source/"][..], "what to back up and where to"),
        (&["--link-dest=x", "source/", "dest"], "without --link-dest"),
        (&["--inplace", "source/", "dest"], "--inplace"),
        (&["--delete", "source/", "dest"], "needs no --delete"),
        (&["--remove-source-files", "source/", "dest"], "--remove-source-files"),
        (&["--watch", "source/", "dest"], "--watch"),
        (&["host:a/", "host:b"], "not between two others"),
        (&["source/", "s3://bucket/dest"], "not s3://bucket/dest"),
        (&["nowhere/", "dest"], "No such file"),
        (&["source/", "missing/dest"], "No such file"),
        (&["source/", "folder"], "not a folder of backups"),
        (&["prune", "dest"], "needs --keep"),
        (&["prune", "--keep=daily=0", "dest"], "at least 1"),
        (&["prune", "--keep=last=1", "--yes", "not ours"], "xs made no backups"),
        (&["restore", "dest", "same"], "needs --to"),
        (&["list", "source"], "there are no backups"),
    ] {
        let output = place.run(args);
        assert!(!output.status.success() && stderr(&output).contains(why), "{args:?}: {output:?}");
    }
    assert!(!place.path("dest").exists());
    assert!(place.path("not ours/2026-01-01T10-00-00").exists());
}

#[test]
fn an_xs_without_backups_at_the_far_end_is_named() {
    let place = Place::new();
    let old = place.path("old-xs");
    fs::write(&old, "#!/bin/sh\necho welcome\nexit 1\n").unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
    let output = place.run(&[&format!("--rsync-path={}", old.display()), "source/", "host:dest"]);
    assert!(stderr(&output).contains("too old for backups"), "{output:?}");
    let output = place.run(&["--rsync-path=/nonexistent/xs", "source/", "host:dest"]);
    assert!(stderr(&output).contains("not installed on host"), "{output:?}");
}
