//! Everyday rsync behaviour: --delete and its family, the comparison modes (-u, -c,
//! --size-only, --existing, --ignore-existing, --modify-window) and -x, in every direction:
//! locally, xs to xs, and with the C++ xs as either peer (when XS_BIN is set).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod support;

fn xs_rs() -> PathBuf {
    support::xs_rs().to_path_buf()
}

fn fakessh() -> PathBuf {
    support::fakessh().to_path_buf()
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Local,
    Push,
    Pull,
    XshPush,
    XshPull,
}

/// (label, client, server program, way). C++ pairs only with XS_BIN.
fn directions() -> Vec<(String, PathBuf, PathBuf, Way)> {
    let rust = xs_rs();
    let mut list = vec![("local".to_string(), rust.clone(), rust.clone(), Way::Local)];
    let mut pairs = vec![("rs-rs", rust.clone(), rust.clone())];
    if let Some(cpp) = std::env::var_os("XS_BIN").map(PathBuf::from) {
        pairs.push(("rs-cpp", rust.clone(), cpp.clone()));
        pairs.push(("cpp-rs", cpp, rust.clone()));
    }
    for (label, client, server) in pairs {
        list.push((format!("{label} push"), client.clone(), server.clone(), Way::Push));
        list.push((format!("{label} pull"), client, server, Way::Pull));
    }
    if std::env::var_os("XS_TEST_XSH_PEER").is_some() {
        list.push(("xsh push".into(), rust.clone(), rust.clone(), Way::XshPush));
        list.push(("xsh pull".into(), rust.clone(), rust, Way::XshPull));
    }
    list
}

fn transfer(client: &Path, server: &Path, way: Way, args: &[&str], src: &Path, dst: &Path) -> Output {
    let mut command = Command::new(client);
    command.args(args).env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0");
    // The contents of a folder, or one file under the name given.
    let slash = if src.is_file() { "" } else { "/" };
    let (src_arg, dst_arg) = (format!("{}{slash}", src.display()), format!("{}{slash}", dst.display()));
    match way {
        Way::Local => {
            command.arg(src_arg).arg(dst_arg);
        }
        Way::Push | Way::Pull => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
            if matches!(way, Way::Push) {
                command.arg(src_arg).arg(format!("fake:{dst_arg}"));
            } else {
                command.arg(format!("fake:{src_arg}")).arg(dst_arg);
            }
        }
        Way::XshPush | Way::XshPull => {
            let peer = std::env::var("XS_TEST_XSH_PEER").expect("xsh peer name");
            support::xsh_paths(&mut command, &peer, src, dst, matches!(way, Way::XshPull));
        }
    }
    command.output().unwrap()
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    path.push(format!("xs-everyday-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn write(path: &Path, text: &str, mtime: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime)).unwrap();
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const T: u64 = 1_600_000_000;

#[test]
fn mkpath_says_whether_missing_parents_are_created() {
    for (label, client, server, way) in directions() {
        let root = temp_root("mkpath");
        let (src, dst) = (root.join("src"), root.join("missing/parent/backup"));
        write(&src.join("data"), "payload", T);
        let output = transfer(&client, &server, way, &["-a", "--no-mkpath"], &src, &dst);
        assert!(!output.status.success(), "{label} should reject a missing parent");
        assert!(!root.join("missing").exists(), "{label} created a parent");
        let output = transfer(&client, &server, way, &["-ani", "--mkpath"], &src, &dst);
        if label == "rs-cpp push" {
            assert_eq!(output.status.code(), Some(4), "{label}: {}", stderr(&output));
        } else {
            assert!(output.status.success(), "{label}: {}", stderr(&output));
        }
        assert!(!root.join("missing").exists(), "{label} created a parent in a dry run");
        // The older C++ client sends its output configuration when printing items.
        let options = if label == "cpp-rs push" { "-ai" } else { "-aq" };
        let output = transfer(&client, &server, way, &[options, "--mkpath"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert_eq!(read(&dst.join("data")).as_deref(), Some("payload"), "{label}");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn missing_parents_are_created_and_named_by_default() {
    for (label, client, server, way) in directions().into_iter().filter(|(label, ..)| !label.contains("cpp")) {
        let root = temp_root("parents");
        let (src, missing) = (root.join("src"), root.join("missing"));
        write(&src.join("data"), "payload", T);
        let run = |options: &[&str], src: &Path, dst: &Path| {
            let output = transfer(&client, &server, way, options, src, dst);
            assert!(output.status.success(), "{label} {options:?}: {}", stderr(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let said = format!(" the missing folder {}\n", missing.display());
        for name in ["parent/backup", "file"] {
            // Into a folder, and one file under a new name.
            let (from, dst) =
                if name == "file" { (src.join("data"), missing.join("a/file")) } else { (src.clone(), missing.join(name)) };
            let shown = run(&["-an"], &from, &dst);
            assert!(shown.contains(&format!("would create{said}")) && !missing.exists(), "{label}: {shown}");
            let shown = run(&["-a"], &from, &dst);
            assert!(shown.contains(&format!("created{said}")), "{label}: {shown}");
            assert!(dst.exists(), "{label}");
            assert!(!run(&["-a"], &from, &dst).contains("missing folder"), "{label}: said again");
            fs::remove_dir_all(&missing).unwrap();
        }
        assert_eq!(run(&["-aq"], &src, &missing.join("b")), "", "{label}");
        fs::remove_dir_all(&missing).unwrap();
        assert!(!run(&["-a", "--mkpath"], &src, &missing.join("c")).contains("folder"), "{label}: --mkpath asked for it");
        fs::remove_dir_all(&missing).unwrap();
        // A mirror deletes, so a wrong path stops it.
        let output = transfer(&client, &server, way, &["mirror"], &src, &missing.join("d"));
        assert!(!output.status.success() && !missing.exists(), "{label}: {}", stderr(&output));
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn prune_empty_combines_with_filter_files_and_delete() {
    for (label, client, server, way) in directions() {
        let root = temp_root("prune");
        let (src, dst) = (root.join("src"), root.join("dst"));
        write(&src.join("retained/deep/visible.txt"), "visible", T);
        write(&src.join("empty/deep/hidden.tmp"), "hidden", T);
        write(&dst.join("empty/deep/stale.txt"), "stale", T);
        fs::create_dir(src.join("protected")).unwrap();
        let includes = root.join("includes");
        let excludes = root.join("excludes");
        fs::write(&includes, b"# include\0*/\0*.txt\0").unwrap();
        fs::write(&excludes, b"; exclude\0*\0").unwrap();
        let output = transfer(
            &client,
            &server,
            way,
            &[
                "-am",
                "--from0",
                "--delete-excluded",
                "--filter=P /protected/",
                "--include-from",
                includes.to_str().unwrap(),
                "--exclude-from",
                excludes.to_str().unwrap(),
            ],
            &src,
            &dst,
        );
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert!(dst.join("retained/deep/visible.txt").exists(), "{label}");
        assert!(dst.join("protected").is_dir(), "{label} pruned a protected directory");
        assert!(!dst.join("empty").exists(), "{label} retained a pruned directory");
        fs::remove_dir_all(root).unwrap();
    }
}

/// The source, and a destination with extras of every kind.
fn delete_fixture(root: &Path) -> (PathBuf, PathBuf) {
    let (src, dst) = (root.join("src"), root.join("dst"));
    write(&src.join("keep.txt"), "keep", T);
    write(&src.join("sub/in.txt"), "in", T);
    write(&dst.join("keep.txt"), "keep", T);
    write(&dst.join("extra.txt"), "extra", T);
    write(&dst.join("note.log"), "excluded", T);
    write(&dst.join("sub/stale.txt"), "stale", T);
    write(&dst.join("gone/deep/x.txt"), "x", T);
    write(&dst.join("guard/g.txt"), "guarded", T);
    std::os::unix::fs::symlink("keep.txt", dst.join("extra_link")).unwrap();
    (src, dst)
}

#[test]
fn delete_removes_extras_and_keeps_what_rules_protect() {
    for (label, client, server, way) in directions() {
        let root = temp_root("delete");
        let (src, dst) = delete_fixture(&root);
        let output = transfer(&client, &server, way, &["-a", "--delete", "--exclude=*.log", "--filter=P guard/"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        for gone in ["extra.txt", "sub/stale.txt", "gone", "extra_link"] {
            assert!(fs::symlink_metadata(dst.join(gone)).is_err(), "{label}: {gone} should be deleted");
        }
        assert_eq!(read(&dst.join("note.log")).as_deref(), Some("excluded"), "{label}: an excluded file stays");
        assert_eq!(read(&dst.join("guard/g.txt")).as_deref(), Some("guarded"), "{label}: a protected file stays");
        assert_eq!(read(&dst.join("sub/in.txt")).as_deref(), Some("in"), "{label}");

        // --delete-excluded removes the excluded file too; P still protects.
        let output =
            transfer(&client, &server, way, &["-a", "--delete-excluded", "--exclude=*.log", "--filter=P guard/"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert!(!dst.join("note.log").exists(), "{label}: --delete-excluded");
        assert!(dst.join("guard/g.txt").exists(), "{label}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn delete_timings_dry_runs_and_limits() {
    for (label, client, server, way) in directions() {
        for timing in ["--delete-before", "--delete-during", "--delete-delay", "--delete-after"] {
            let root = temp_root("timing");
            let (src, dst) = delete_fixture(&root);
            let output = transfer(&client, &server, way, &["-a", timing], &src, &dst);
            assert!(output.status.success(), "{label} {timing}: {}", stderr(&output));
            assert!(!dst.join("extra.txt").exists() && !dst.join("gone").exists(), "{label} {timing}");
            let _ = fs::remove_dir_all(&root);
        }
        // A dry run names what it would delete and deletes nothing.
        let root = temp_root("dry");
        let (src, dst) = delete_fixture(&root);
        // (A C++ receiver cannot confirm that it honours -n, so xs refuses to push to one.)
        if label != "rs-cpp push" {
            let output = transfer(&client, &server, way, &["-ani", "--delete"], &src, &dst);
            assert!(output.status.success(), "{label}: {}", stderr(&output));
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains("*deleting   extra.txt"), "{label}: {stdout}");
            assert!(stdout.contains("*deleting   gone/"), "{label}: {stdout}");
            assert!(dst.join("extra.txt").exists() && dst.join("gone/deep/x.txt").exists(), "{label}");
        }

        // --max-delete stops after N deletions, with rsync's code 25.
        let output = transfer(&client, &server, way, &["-a", "--delete", "--max-delete=1"], &src, &dst);
        assert_eq!(output.status.code(), Some(25), "{label}: {}", stderr(&output));
        let left = ["extra.txt", "note.log", "extra_link", "gone/deep/x.txt", "guard/g.txt", "sub/stale.txt"]
            .iter()
            .filter(|name| fs::symlink_metadata(dst.join(name)).is_ok())
            .count();
        assert_eq!(left, 5, "{label}: exactly one deletion");
        let _ = fs::remove_dir_all(&root);
    }
}

/// --max-delete=N% (UX-U6): over the share, nothing is deleted, with code 25; an empty
/// source is named as the cause.
#[test]
fn max_delete_share_refuses_before_deleting_anything() {
    for (label, client, server, way) in directions() {
        // The C++ client has no shares; a C++ receiver cannot be told one.
        if label.starts_with("cpp-rs") {
            continue;
        }
        let root = temp_root("share");
        let (src, dst) = delete_fixture(&root);
        let present = |dst: &Path| {
            ["extra.txt", "note.log", "extra_link", "gone/deep/x.txt", "guard/g.txt", "sub/stale.txt"]
                .iter()
                .filter(|name| fs::symlink_metadata(dst.join(name)).is_ok())
                .count()
        };
        let output = transfer(&client, &server, way, &["-a", "--delete", "--max-delete=50%"], &src, &dst);
        if label == "rs-cpp push" {
            assert_eq!(output.status.code(), Some(4), "{label}: {}", stderr(&output));
            assert!(stderr(&output).contains("peer does not support --max-delete with a share"), "{label}: {}", stderr(&output));
            let _ = fs::remove_dir_all(&root);
            continue;
        }
        // 9 of the destination's 11 entries would go.
        assert_eq!(output.status.code(), Some(25), "{label}: {}", stderr(&output));
        let refused = "refusing to delete 9 of 11 entries in the destination (81.8%), more than --max-delete=50%";
        assert!(stderr(&output).contains(refused), "{label}: {}", stderr(&output));
        assert!(!stderr(&output).contains("is it mounted"), "{label}: {}", stderr(&output));
        assert_eq!(present(&dst), 6, "{label}: nothing deleted");
        assert_eq!(read(&dst.join("sub/in.txt")).as_deref(), Some("in"), "{label}: the copy itself goes ahead");

        // An empty source: the likely cause is named.
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let output = transfer(&client, &server, way, &["-a", "--delete", "--max-delete=50%"], &empty, &dst);
        assert_eq!(output.status.code(), Some(25), "{label}: {}", stderr(&output));
        assert!(stderr(&output).contains("the source has no files (is it mounted?)"), "{label}: {}", stderr(&output));
        assert_eq!(present(&dst), 6, "{label}: nothing deleted");

        // Within the share, --delete goes ahead.
        let output = transfer(&client, &server, way, &["-a", "--delete", "--max-delete=90%"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert_eq!(present(&dst), 0, "{label}: all extras deleted");
        let _ = fs::remove_dir_all(&root);
    }
}

/// `xs mirror` (UX-U5): archive mode with hard links and --delete; a destination unrelated
/// to the source is refused before anything is written, and an empty source deletes nothing.
#[test]
fn mirror_copies_deletes_and_refuses_an_unrelated_destination() {
    for (label, client, server, way) in directions() {
        // The C++ client has no mirror command.
        if label.starts_with("cpp-rs") {
            continue;
        }
        let root = temp_root("mirror");
        let (src, dst, other, empty) = (root.join("src"), root.join("dst"), root.join("other"), root.join("empty"));
        write(&src.join("a.txt"), "a", T);
        write(&src.join("sub/b.txt"), "b", T);
        fs::hard_link(src.join("a.txt"), src.join("a-link.txt")).unwrap();
        write(&other.join("unrelated.txt"), "keep me", T);
        fs::create_dir_all(&empty).unwrap();

        let output = transfer(&client, &server, way, &["mirror"], &src, &dst);
        if label == "rs-cpp push" {
            assert_eq!(output.status.code(), Some(4), "{label}: {}", stderr(&output));
            assert!(stderr(&output).contains("peer does not support"), "{label}: {}", stderr(&output));
            let _ = fs::remove_dir_all(&root);
            continue;
        }
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert_eq!(read(&dst.join("sub/b.txt")).as_deref(), Some("b"), "{label}");
        let inode = |path: PathBuf| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
        assert_eq!(inode(dst.join("a.txt")), inode(dst.join("a-link.txt")), "{label}: hard link kept");

        // What the source no longer has goes.
        fs::remove_file(src.join("sub/b.txt")).unwrap();
        let output = transfer(&client, &server, way, &["mirror"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert!(!dst.join("sub/b.txt").exists(), "{label}: deleted");

        // A wrong path: nothing in common at the top. Nothing is written or deleted.
        let output = transfer(&client, &server, way, &["mirror"], &src, &other);
        assert_eq!(output.status.code(), Some(25), "{label}: {}", stderr(&output));
        assert!(stderr(&output).contains("refusing to mirror into "), "{label}: {}", stderr(&output));
        let names: Vec<_> = fs::read_dir(&other).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["unrelated.txt"], "{label}: untouched");

        // An empty source (an unmounted disk) deletes nothing.
        let output = transfer(&client, &server, way, &["mirror"], &empty, &dst);
        assert_eq!(output.status.code(), Some(25), "{label}: {}", stderr(&output));
        assert!(stderr(&output).contains("the source has no files (is it mounted?)"), "{label}: {}", stderr(&output));
        assert_eq!(read(&dst.join("a.txt")).as_deref(), Some("a"), "{label}: nothing deleted");
        let _ = fs::remove_dir_all(&root);
    }
}

/// A pull that its own end stops says why itself, once: what the server prints on its stderr can
/// be cut off when the connection ends.
#[test]
fn a_pull_says_why_it_stopped_without_the_servers_stderr() {
    let root = temp_root("said_here");
    let (src, other, server) = (root.join("src"), root.join("other"), root.join("server"));
    write(&src.join("a.txt"), "a", T);
    write(&other.join("unrelated.txt"), "keep me", T);
    for discard in ["2>/dev/null", ""] {
        fs::write(&server, format!("#!/bin/sh\nexec \"{}\" \"$@\" {discard}\n", xs_rs().display())).unwrap();
        fs::set_permissions(&server, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let output = transfer(&xs_rs(), &server, Way::Pull, &["mirror"], &src, &other);
        assert_eq!(output.status.code(), Some(25), "{discard}: {}", stderr(&output));
        assert_eq!(stderr(&output).matches("refusing to mirror into ").count(), 1, "{discard}: {}", stderr(&output));

        let output = transfer(&xs_rs(), &server, Way::Pull, &["-a", "--temp-dir=missing"], &src, &other);
        assert_eq!(output.status.code(), Some(1), "{discard}: {}", stderr(&output));
        assert_eq!(stderr(&output).matches("The temp-dir does not exist").count(), 1, "{discard}: {}", stderr(&output));
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_source_read_error_skips_deletion_unless_ignore_errors() {
    if unsafe { libc_geteuid() } == 0 {
        return;
    }
    for (label, client, server, way) in directions() {
        let root = temp_root("ioerr");
        // Removes the fixture even when an assertion fails: a leftover mode-0 directory cannot
        // be removed by later clean-ups (xcalibur plan.md, MONO-11).
        let _cleanup = LockedFixture(root.clone());
        let (src, dst) = delete_fixture(&root);
        write(&src.join("locked/secret"), "s", T);
        fs::set_permissions(src.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let output = transfer(&client, &server, way, &["-a", "--delete"], &src, &dst);
        assert_eq!(output.status.code(), Some(23), "{label}: {}", stderr(&output));
        assert!(stderr(&output).contains("IO error encountered -- skipping file deletion"), "{label}: {}", stderr(&output));
        assert!(dst.join("extra.txt").exists(), "{label}: nothing deleted after an I/O error");
        let output = transfer(&client, &server, way, &["-a", "--delete", "--ignore-errors"], &src, &dst);
        assert_eq!(output.status.code(), Some(23), "{label}: {}", stderr(&output));
        assert!(!dst.join("extra.txt").exists(), "{label}: --ignore-errors deletes anyway");
    }
}

/// A fixture holding an unreadable `locked` directory, on either side: made readable again
/// and removed when dropped.
struct LockedFixture(PathBuf);

impl Drop for LockedFixture {
    fn drop(&mut self) {
        for side in ["src", "dst"] {
            let _ = fs::set_permissions(self.0.join(side).join("locked"), fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

#[test]
fn delete_or_force_replaces_a_non_empty_directory_with_a_file() {
    for (label, client, server, way) in directions() {
        for option in ["--delete", "--force"] {
            let root = temp_root("force");
            let (src, dst) = (root.join("src"), root.join("dst"));
            write(&src.join("thing"), "now a file", T);
            write(&dst.join("thing/inside.txt"), "old", T);
            let output = transfer(&client, &server, way, &["-a", option], &src, &dst);
            assert!(output.status.success(), "{label} {option}: {}", stderr(&output));
            assert_eq!(read(&dst.join("thing")).as_deref(), Some("now a file"), "{label} {option}");
            let _ = fs::remove_dir_all(&root);
        }
    }
}

#[test]
fn comparison_modes_choose_what_to_send() {
    for (label, client, server, way) in directions() {
        let root = temp_root("compare");
        let (src, dst) = (root.join("src"), root.join("dst"));
        // Same size and mtime, different contents: only -c sees it.
        write(&src.join("sneaky"), "AAAA", T);
        write(&dst.join("sneaky"), "BBBB", T);
        // Newer at the destination: -u keeps it.
        write(&src.join("newer"), "source", T);
        write(&dst.join("newer"), "dest!!", T + 100);
        // Same size, different mtime: --size-only skips it.
        write(&src.join("sized"), "1234", T + 5);
        write(&dst.join("sized"), "abcd", T);
        // Only in the source: --existing skips it.
        write(&src.join("fresh"), "fresh", T);
        write(&src.join("freshdir/f"), "f", T);

        let run = |args: &[&str]| {
            let output = transfer(&client, &server, way, args, &src, &dst);
            assert!(output.status.success(), "{label} {args:?}: {}", stderr(&output));
        };
        run(&["-a", "--existing", "--size-only"]);
        assert!(!dst.join("fresh").exists() && !dst.join("freshdir").exists(), "{label}: --existing makes nothing");
        assert_eq!(read(&dst.join("sized")).as_deref(), Some("abcd"), "{label}: --size-only");
        assert_eq!(read(&dst.join("sneaky")).as_deref(), Some("BBBB"), "{label}: quick check");

        run(&["-au"]);
        assert_eq!(read(&dst.join("newer")).as_deref(), Some("dest!!"), "{label}: -u keeps the newer file");
        assert_eq!(read(&dst.join("sneaky")).as_deref(), Some("BBBB"), "{label}");
        assert_eq!(read(&dst.join("fresh")).as_deref(), Some("fresh"), "{label}");

        run(&["-ac"]);
        assert_eq!(read(&dst.join("sneaky")).as_deref(), Some("AAAA"), "{label}: -c sees the contents");
        assert_eq!(read(&dst.join("newer")).as_deref(), Some("source"), "{label}");

        write(&src.join("fresh"), "changed", T + 9);
        write(&src.join("another"), "another", T);
        run(&["-a", "--ignore-existing"]);
        assert_eq!(read(&dst.join("fresh")).as_deref(), Some("fresh"), "{label}: --ignore-existing");
        assert_eq!(read(&dst.join("another")).as_deref(), Some("another"), "{label}");

        // Two seconds apart is the same within --modify-window=2.
        write(&src.join("window"), "src!", T + 2);
        write(&dst.join("window"), "dst!", T);
        run(&["-a", "--modify-window=2"]);
        assert_eq!(read(&dst.join("window")).as_deref(), Some("dst!"), "{label}: --modify-window");
        let _ = fs::remove_dir_all(&root);
    }
}

/// -x needs a second file system under the source: /dev/shm or /run (tmpfs) when the
/// temporary directory is elsewhere. Skipped when none is available.
#[test]
fn one_file_system_stops_at_mount_points() {
    let temp_dev = fs::metadata(std::env::temp_dir()).map(|m| std::os::unix::fs::MetadataExt::dev(&m)).unwrap();
    let Some(other) = ["/dev/shm", "/run/user", "/run"].iter().map(Path::new).find(|path| {
        fs::metadata(path).is_ok_and(|m| std::os::unix::fs::MetadataExt::dev(&m) != temp_dev && m.is_dir())
            && fs::read_dir(path).is_ok()
    }) else {
        return;
    };
    for (label, client, server, way) in directions() {
        let root = temp_root("onefs");
        let src = root.join("src");
        write(&src.join("here.txt"), "here", T);
        // A symlink would not be followed; a bind mount needs root. Copy with -L through a
        // link instead, so that the linked directory is another file system's.
        std::os::unix::fs::symlink(other, src.join("mnt")).unwrap();
        let dst = root.join("dst");
        let output = transfer(&client, &server, way, &["-rtLx"], &src, &dst);
        assert!(output.status.success(), "{label}: {}", stderr(&output));
        assert!(dst.join("here.txt").exists(), "{label}");
        assert!(dst.join("mnt").is_dir(), "{label}: the mount point itself is made");
        assert_eq!(fs::read_dir(dst.join("mnt")).unwrap().count(), 0, "{label}: and not descended into");
        let _ = fs::remove_dir_all(&root);
    }
}

/// `--help-llm` (LLM-D2) also works with options in $XSYNC_OPTS, and isn't there under rsync's name.
#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let run = |program: &Path, args: &[&str]| Command::new(program).args(args).env("XSYNC_OPTS", "--trash").output().unwrap();
    let output = run(&xs_rs(), &["--help-llm"]);
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xs: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
    let output = run(&xs_rs(), &["-a", "--help-llm"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let dir = tempfile::tempdir().unwrap();
    let rsync = dir.path().join("rsync");
    std::os::unix::fs::symlink(xs_rs(), &rsync).unwrap();
    let output = run(&rsync, &["--help-llm"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty() && String::from_utf8_lossy(&output.stderr).contains("unknown option"), "{output:?}");
}
