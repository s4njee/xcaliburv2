//! XDO-05.2 and 05.3: a `--progress=json` run's `start` event names both builds, and
//! `--require-version` / `--require-same-version` refuse a remote of another build before
//! anything is written. The other build is a copy of this one with its git hash changed, run
//! through fakessh.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use support::{fakessh, xs_rs};

fn version_line(program: &Path) -> String {
    let output = Command::new(program).arg("--version").output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// The `git` field of a `--version` line.
fn git_field(line: &str) -> String {
    line.split("git ").nth(1).unwrap().trim_end_matches(')').to_string()
}

/// A copy of xs whose `--version` names another commit: every copy of its git field,
/// replaced by as many other hex digits.
fn other_build(dir: &Path) -> PathBuf {
    let field = git_field(&version_line(xs_rs()));
    let other: String = field
        .chars()
        .map(|c| {
            if c.is_ascii_hexdigit() {
                if c == 'e' {
                    'd'
                } else {
                    'e'
                }
            } else {
                c
            }
        })
        .collect();
    let mut bytes = fs::read(xs_rs()).unwrap();
    let mut replaced = 0;
    let mut at = 0;
    while let Some(found) = bytes[at..].windows(field.len()).position(|window| window == field.as_bytes()) {
        let start = at + found;
        bytes[start..start + field.len()].copy_from_slice(other.as_bytes());
        replaced += 1;
        at = start + field.len();
    }
    assert!(replaced > 0, "no {field} in the binary");
    let path = dir.join("xs-other");
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    // macOS kills a program whose signature does not match its bytes.
    #[cfg(target_os = "macos")]
    assert!(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&path).output().unwrap().status.success());
    assert_eq!(git_field(&version_line(&path)), other);
    path
}

struct Lab {
    root: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-remote-build-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(root.join("src/sub")).unwrap();
        fs::write(root.join("src/a"), b"a").unwrap();
        fs::write(root.join("src/sub/b"), b"b").unwrap();
        Lab { root }
    }

    /// `xs -a ARGS` pushing (or pulling) src to dst, with `remote` as the far end.
    fn run(&self, push: bool, remote: &Path, args: &[&str]) -> Output {
        let (src, dst) = if push {
            (format!("{}/src/", self.root.display()), format!("fake:{}/dst/", self.root.display()))
        } else {
            (format!("fake:{}/src/", self.root.display()), format!("{}/dst/", self.root.display()))
        };
        Command::new(xs_rs())
            .args(["-a", "--no-fallback"])
            .args(args)
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", remote.display()))
            .arg(src)
            .arg(dst)
            .env("XSYNC_CONFIG", "")
            .env_remove("XSYNC_PROGRESS")
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .output()
            .unwrap()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A JSON string field of one event.
fn string_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(&format!("\"{key}\":\""))? + key.len() + 4..];
    rest.split('"').next()
}

#[test]
fn the_start_event_names_both_builds() {
    for push in [true, false] {
        let lab = Lab::new(if push { "start-push" } else { "start-pull" });
        let other = other_build(&lab.root);
        let output = lab.run(push, &other, &["--progress=json"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let ours = version_line(xs_rs());
        let theirs = version_line(&other);
        assert_ne!(ours, theirs);
        // It comes first: before any progress, item or error event.
        let start = stderr.lines().find(|line| line.starts_with('{')).unwrap();
        assert!(start.starts_with("{\"type\":\"start\""), "{stderr}");
        assert_eq!(string_field(start, "local_version"), Some(ours.as_str()), "{start}");
        assert_eq!(string_field(start, "remote_version"), Some(theirs.as_str()), "{start}");
        assert!(start.contains("\"protocol\":4"), "{start}");
    }
    // A local copy has no remote.
    let lab = Lab::new("start-local");
    let output = Command::new(xs_rs())
        .args(["-a", "--progress=json"])
        .arg(format!("{}/src/", lab.root.display()))
        .arg(format!("{}/dst/", lab.root.display()))
        .env("XSYNC_CONFIG", "")
        .env_remove("XSYNC_PROGRESS")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.lines().next().unwrap().contains("\"remote_version\":null"), "{stderr}");
}

#[test]
fn a_remote_of_another_build_is_refused_before_anything_is_written() {
    for push in [true, false] {
        let lab = Lab::new(if push { "refuse-push" } else { "refuse-pull" });
        let other = other_build(&lab.root);
        let ours = git_field(&version_line(xs_rs()));
        let requirements = [vec!["--require-same-version".to_string()], vec![format!("--require-version={ours}")]];
        for args in &requirements {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = lab.run(push, &other, &args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(15), "{args:?}: {stderr}");
            assert!(stderr.contains("the remote is a different build"), "{stderr}");
            assert!(!lab.root.join("dst").exists(), "{args:?} wrote the destination");
        }
        // The same build passes either check.
        for args in &requirements {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = lab.run(push, xs_rs(), &args);
            assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
            assert_eq!(fs::read(lab.root.join("dst/sub/b")).unwrap(), b"b");
            fs::remove_dir_all(lab.root.join("dst")).unwrap();
        }
    }
}
