//! `--watch` (watch.rs): a first full run, then a run after each burst of changes, each
//! listing only the directories inotify saw change.
//!
//! What proves a run listed only what changed: a destination file changed in place, in a
//! directory nothing touched on the source, is left alone; a full run would put it right.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

/// Whether process `pid` has a child now.
fn has_children(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        !fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default().is_empty()
    } else {
        Command::new("pgrep").args(["-P", &pid.to_string()]).output().unwrap().status.success()
    }
}

struct Lab {
    root: PathBuf,
    src: PathBuf,
    dst: PathBuf,
}

struct Watch {
    child: Child,
    log: PathBuf,
}

impl Watch {
    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Wait for `what` in the log.
    fn wait_for(&self, what: &str) {
        let found = wait_until(|| self.log().contains(what));
        assert!(found, "no {what:?} in the log:\n{}", self.log());
    }

    /// Wait until it is between runs. A run is a child process, and it goes on for a moment after
    /// the last file is in place. The quiet time is longer than the watch delay of these tests, so
    /// that a run for the last changes has begun.
    fn wait_for_rest(&self) {
        let pid = self.child.id();
        let mut busy = Instant::now();
        let rested = wait_until(|| {
            if has_children(pid) {
                busy = Instant::now();
            }
            busy.elapsed() >= Duration::from_millis(500)
        });
        assert!(rested, "the runs did not end:\n{}", self.log());
    }

    /// SIGTERM between runs, then its exit code and everything it said.
    fn stop(mut self) -> (Option<i32>, String) {
        self.wait_for_rest();
        Command::new("kill").arg("-TERM").arg(self.child.id().to_string()).status().unwrap();
        let status = self.child.wait().unwrap();
        (status.code(), self.log())
    }

    /// Its own end, within the usual wait.
    fn exit(mut self) -> (Option<i32>, String) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status.code(), self.log());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("the watch did not end:\n{}", self.log());
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-watch-{tag}-{}-{nanos}", std::process::id()));
        let lab = Lab { src: root.join("src"), dst: root.join("dst"), root };
        fs::create_dir_all(&lab.src).unwrap();
        for (path, text) in [("a/one", "one"), ("b/c/three", "three"), ("keep/x", "x"), ("top", "top")] {
            lab.write(path, text);
        }
        lab
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.src.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(xs_rs());
        command
            .args(args)
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .stdin(Stdio::null());
        command
    }

    /// `xs ARGS --watch --watch-delay=0.2 SRC/ DST/`, or to `fake:DST/` through `rsh`.
    fn watch(&self, args: &[&str], rsh: Option<&Path>) -> Watch {
        // macOS may still report what was made just before the watch.
        if cfg!(target_os = "macos") {
            std::thread::sleep(Duration::from_secs(1));
        }
        let log = self.root.join(format!("log-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let file = fs::File::create(&log).unwrap();
        let mut command = self.command(args);
        command.args(["--watch", "--watch-delay=0.2"]);
        let src = format!("{}/", self.src.display());
        match rsh {
            Some(rsh) => {
                command.arg("-e").arg(rsh).arg(format!("--rsync-path={}", xs_rs().display()));
                command.arg(src).arg(format!("fake:{}/", self.dst.display()));
            }
            None => {
                command.arg(src).arg(format!("{}/", self.dst.display()));
            }
        }
        command.stdout(file.try_clone().unwrap()).stderr(file);
        let watch = Watch { child: command.spawn().unwrap(), log };
        watch.wait_for("for changes");
        watch
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn same(&self, rel: &str) -> bool {
        fs::read(self.src.join(rel)).ok() == fs::read(self.dst.join(rel)).ok()
    }

    fn change_in_place(&self, rel: &str) {
        let mut file = fs::OpenOptions::new().append(true).open(self.dst.join(rel)).unwrap();
        file.write_all(b" changed in place").unwrap();
    }

    fn append(&self, rel: &str, text: &str) {
        let mut file = fs::OpenOptions::new().append(true).open(self.src.join(rel)).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = Command::new("chmod").arg("-R").arg("u+rwX").arg(&self.root).status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn a_watch_copies_what_changes() {
    for push in [false, true] {
        let lab = Lab::new("changes");
        let watch = lab.watch(&["-a", "--delete"], push.then(fakessh).as_deref());
        assert!(lab.same("b/c/three"), "the first run copies everything");
        lab.write("a/two", "two");
        lab.write("new/deep/f", "deep");
        fs::remove_file(lab.src.join("top")).unwrap();
        assert!(wait_until(|| lab.same("a/two") && lab.same("new/deep/f") && !lab.dst.join("top").exists()), "{}", watch.log());
        fs::rename(lab.src.join("new"), lab.src.join("renamed")).unwrap();
        fs::set_permissions(lab.src.join("b"), fs::Permissions::from_mode(0o700)).unwrap();
        lab.append("a/one", " more");
        assert!(
            wait_until(|| {
                lab.same("renamed/deep/f")
                    && !lab.dst.join("new").exists()
                    && lab.same("a/one")
                    && fs::metadata(lab.dst.join("b")).is_ok_and(|meta| meta.permissions().mode() & 0o777 == 0o700)
            }),
            "{}",
            watch.log()
        );
        let (code, log) = watch.stop();
        assert_eq!(code, Some(0), "stopped between runs is a clean end:\n{log}");
        assert!(log.contains("stopped watching"), "{log}");
        let full = lab.run(&["-ai", "--delete", &format!("{}/", lab.src.display()), &format!("{}/", lab.dst.display())]);
        assert_eq!(String::from_utf8_lossy(&full.stdout), "", "the watch left nothing for a full run to do");
    }
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn a_run_lists_only_the_directories_that_changed() {
    let lab = Lab::new("only");
    let watch = lab.watch(&["-av"], None);
    lab.change_in_place("keep/x");
    lab.write("a/two", "two");
    assert!(wait_until(|| lab.same("a/two")), "{}", watch.log());
    watch.wait_for("listing 1 directory in full and walking 0 trees whole");
    assert!(!lab.same("keep/x"), "keep/ did not change on the source, so it was not listed");
    let (code, _) = watch.stop();
    assert_eq!(code, Some(0));
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn a_file_with_other_hard_links_sets_off_a_full_run() {
    let lab = Lab::new("links");
    fs::hard_link(lab.src.join("a/one"), lab.src.join("b/one")).unwrap();
    let watch = lab.watch(&["-av"], None);
    lab.append("a/one", " more");
    assert!(wait_until(|| lab.same("a/one") && lab.same("b/one")), "{}", watch.log());
    assert!(watch.log().contains("has other hard links: checking everything"), "{}", watch.log());
    watch.stop();
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn excluded_directories_set_off_nothing() {
    let lab = Lab::new("excluded");
    lab.write("skip/x", "x");
    let watch = lab.watch(&["-av", "--exclude=skip/"], None);
    lab.write("skip/y", "y");
    std::thread::sleep(Duration::from_millis(1500));
    lab.write("a/two", "two");
    assert!(wait_until(|| lab.same("a/two")), "{}", watch.log());
    let (_, log) = watch.stop();
    assert_eq!(log.matches("watch: ").count(), 1, "one run, for a/ alone:\n{log}");
    assert!(!lab.dst.join("skip").exists());
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn a_failed_run_is_followed_by_a_full_one() {
    let lab = Lab::new("retry");
    // A remote shell that fails while `down` exists: a dropped connection.
    let rsh = lab.root.join("rsh.sh");
    fs::write(
        &rsh,
        format!("#!/bin/sh\n[ -e '{}' ] && exit 255\nexec '{}' \"$@\"\n", lab.root.join("down").display(), fakessh().display()),
    )
    .unwrap();
    fs::set_permissions(&rsh, fs::Permissions::from_mode(0o755)).unwrap();
    let watch = lab.watch(&["-av"], Some(&rsh));
    fs::write(lab.root.join("down"), "").unwrap();
    lab.write("a/two", "two");
    watch.wait_for("the run failed (code 255)");
    // Changed while the link was down, in a directory no event named again.
    lab.change_in_place("keep/x");
    fs::remove_file(lab.root.join("down")).unwrap();
    assert!(wait_until(|| lab.same("a/two") && lab.same("keep/x")), "{}", watch.log());
    assert!(watch.log().contains("watch: checking everything"), "{}", watch.log());
    let (code, _) = watch.stop();
    assert_eq!(code, Some(0));
}

#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn the_source_going_away_ends_the_watch() {
    let lab = Lab::new("gone");
    let watch = lab.watch(&["-a"], None);
    fs::remove_dir_all(&lab.src).unwrap();
    let (code, log) = watch.exit();
    assert_eq!(code, Some(23), "{log}");
    assert!(log.contains("was removed, moved or unmounted"), "{log}");
}

/// Names as they are on disk, whatever a program called them, and accents as they are.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "macOS takes names in any case")]
fn a_folder_opened_by_another_spelling_keeps_its_name() {
    let lab = Lab::new("spelling");
    lab.write("Caf\u{e9}/x", "x");
    if !lab.src.join("cAFE\u{301}").exists() {
        return;
    }
    let watch = lab.watch(&["-av", "--delete"], None);
    fs::write(lab.src.join("cAFE\u{301}/y"), "y").unwrap();
    fs::write(lab.src.join("A/two"), "two").unwrap();
    assert!(wait_until(|| lab.same("Caf\u{e9}/y") && lab.same("a/two")), "{}", watch.log());
    let names = |dir: &Path| {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&lab.dst), names(&lab.src));
    watch.stop();
}

#[test]
fn watch_refuses_what_it_cannot_follow() {
    let lab = Lab::new("usage");
    let (src, dst) = (format!("{}/", lab.src.display()), format!("{}/", lab.dst.display()));
    let src_bare = lab.src.display().to_string();
    let inside = format!("{}/inner/", lab.src.display());
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (vec!["-a", "--watch", &src_bare, &dst], "exactly one source directory"),
        (vec!["-a", "--watch", &src, &src, &dst], "exactly one source directory"),
        (vec!["--watch", &src, &dst], "needs -r"),
        (vec!["-a", "--watch", "--journal", &src, &dst], "does not work with --journal"),
        (vec!["-aL", "--watch", &src, &dst], "does not work with -L"),
        (vec!["-a", "--watch", "fake:/x/", &dst], "runs on the source's host"),
        (vec!["-a", "--watch", &src, &inside], "inside the source"),
    ];
    for (args, said) in cases {
        let output = lab.run(&args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(said), "{args:?}: {stderr}");
    }
    assert!(!lab.dst.exists(), "nothing ran");
}
