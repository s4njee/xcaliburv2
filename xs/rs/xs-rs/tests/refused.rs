//! What the destination refuses is named and left out, and the rest arrives; one hint says
//! what may be done about it (UX-U32).

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    /// A source with every kind of entry, and a destination that has one of its folders.
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        for dir in ["src/shut/new", "src/open", "dst/shut"] {
            fs::create_dir_all(lab.at(dir)).unwrap();
        }
        for name in ["shut/small", "shut/new/inner", "open/small", "top"] {
            fs::write(lab.at("src").join(name), name).unwrap();
        }
        fs::write(lab.at("src/shut/large"), vec![7; 9 << 20]).unwrap();
        fs::hard_link(lab.at("src/shut/small"), lab.at("src/open/twin")).unwrap();
        std::os::unix::fs::symlink("small", lab.at("src/shut/link")).unwrap();
        lab
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run(&self, remote: bool, options: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xs"));
        command.current_dir(self.0.path()).env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(options);
        if remote {
            let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
            command.arg("-e").arg(ssh).arg(format!("--rsync-path={}", env!("CARGO_BIN_EXE_xs")));
            command.arg("src/").arg(format!("fake:{}/", self.at("dst").display()));
        } else {
            command.args(["src/", "dst/"]);
        }
        command.output().unwrap()
    }

    fn has(&self, name: &str) -> bool {
        self.at("dst").join(name).symlink_metadata().is_ok()
    }
}

fn errors(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn root() -> bool {
    tempfile::tempdir().unwrap().path().metadata().unwrap().uid() == 0
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_read_only_destination_takes_the_sources_mode_first() {
    for remote in [false, true] {
        let lab = Lab::new();
        chmod(&lab.at("dst"), 0o555);
        let output = lab.run(remote, &["-a"]);
        assert_eq!(output.status.code(), Some(0), "{}", errors(&output));
        assert!(lab.has("top") && lab.has("shut/new/inner"));
        assert_eq!(lab.at("dst").metadata().unwrap().mode() & 0o777, lab.at("src").metadata().unwrap().mode() & 0o777);
    }
}

#[test]
fn what_may_not_be_written_is_named_and_the_rest_arrives() {
    if root() {
        return;
    }
    for remote in [false, true] {
        let lab = Lab::new();
        // Without -p its mode stays, so nothing new may be made at the top.
        chmod(&lab.at("dst"), 0o555);
        let output = lab.run(remote, &["-rl", "--no-clone"]);
        chmod(&lab.at("dst"), 0o755);
        let said = errors(&output);
        assert_eq!(output.status.code(), Some(23), "{said}");
        for name in ["top", "open"] {
            assert!(said.contains(&format!("dst/{name}\": Permission denied (13)\n")), "{name}: {said}");
        }
        assert_eq!(said.matches("write failed").count(), 2, "{said}");
        assert_eq!(said.matches("xs: hint: this user may not write there").count(), 1, "{said}");
        assert!(lab.has("shut/large") && lab.has("shut/link") && lab.has("shut/new/inner") && !lab.has("open"));
        // Nobody to advise.
        chmod(&lab.at("dst"), 0o555);
        for option in ["-q", "--progress=json"] {
            let said = errors(&lab.run(remote, &["-rl", option]));
            assert!(said.contains("Permission denied (13)") && !said.contains("hint"), "{option}: {said}");
        }
        chmod(&lab.at("dst"), 0o755);
    }
}

/// A locked folder refuses its owner too, so what goes inside an existing folder can be tried.
#[cfg(target_os = "macos")]
#[test]
fn a_locked_folder_loses_only_what_goes_in_it() {
    let lock = |path: &Path, flag: &str| assert!(Command::new("chflags").arg(flag).arg(path).status().unwrap().success());
    for remote in [false, true] {
        for options in [&["-a"][..], &["-aH", "--no-clone"], &["-aH", "--delete", "--remove-source-files"]] {
            let lab = Lab::new();
            lock(&lab.at("dst/shut"), "uchg");
            let output = lab.run(remote, options);
            lock(&lab.at("dst/shut"), "nouchg");
            let said = errors(&output);
            assert_eq!(output.status.code(), Some(23), "{options:?}: {said}");
            for name in ["new", "link", "small", "large"] {
                assert!(
                    said.contains(&format!("dst/shut/{name}\": Operation not permitted (1)\n")),
                    "{options:?} {name}: {said}"
                );
            }
            assert!(said.contains("xs: hint: the destination refuses changes even to its owner"), "{said}");
            assert!(lab.has("top") && lab.has("open/small"), "{options:?}: {said}");
            assert_eq!(fs::read_dir(lab.at("dst/shut")).unwrap().count(), 0, "{options:?}");
            // What did not arrive is not removed from the source.
            assert!(lab.at("src/shut/large").exists() && lab.at("src/shut/link").symlink_metadata().is_ok(), "{options:?}");
            assert!(lab.at("src/shut/small").exists() && lab.at("src/shut/new/inner").exists(), "{options:?}");
        }
    }
}

#[test]
fn a_failed_connection_names_the_command_to_try() {
    let lab = Lab::new();
    let shell = lab.at("no shell");
    fs::write(&shell, "#!/bin/sh\necho 'Host key verification failed.' >&2\nexit 255\n").unwrap();
    chmod(&shell, 0o755);
    // More than a pipe holds, so that xs is still writing when the shell ends.
    let rules: String = (0..20_000).map(|n| format!("- a name that is not there {n}\n")).collect();
    fs::write(lab.at("rules"), rules).unwrap();
    for more in [&[][..], &["--exclude-from=rules"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_xs"))
            .current_dir(lab.0.path())
            .env("XSYNC_CONFIG", "")
            .args(["-a", "-e", "'./no shell' -p 22"])
            .args(more)
            .args(["src/", "me@host:dst/"])
            .output()
            .unwrap();
        let said = errors(&output);
        assert_eq!(output.status.code(), Some(255), "{more:?}: {said}");
        assert!(said.ends_with("xs: hint: check the connection by itself with `'./no shell' -p 22 me@host true`\n"), "{said}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_mode_or_time_that_cannot_be_set_is_reported() {
    for remote in [false, true] {
        let lab = Lab::new();
        let path = lab.at("dst/top");
        fs::copy(lab.at("src/top"), &path).unwrap();
        let time = lab.at("src/top").metadata().unwrap().modified().unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        chmod(&path, 0o600);
        assert!(Command::new("chflags").arg("uchg").arg(&path).status().unwrap().success());
        let output = lab.run(remote, &["-a"]);
        assert!(Command::new("chflags").arg("nouchg").arg(&path).status().unwrap().success());
        let said = errors(&output);
        assert_eq!(output.status.code(), Some(23), "{said}");
        assert!(
            said.contains("xs: failed to set permissions on \"") && said.contains("dst/top\": Operation not permitted (1)\n"),
            "{said}"
        );
        assert!(said.contains("xs: hint: only an owner may set these"), "{said}");
        assert!(lab.has("shut/large"));
    }
}
