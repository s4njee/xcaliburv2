//! Personal defaults: `$XSYNC_CONFIG` or `~/.config/xsync/config`, and `$XSYNC_OPTS` (P1-15).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    fn new(config: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("home/.config/xsync")).unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        for name in ["keep", "a.o", "b.tmp"] {
            fs::write(root.path().join("src").join(name), name).unwrap();
        }
        fs::write(root.path().join("home/.config/xsync/config"), config).unwrap();
        Lab(root)
    }

    fn run(&self, opts: Option<&str>, args: &[&str]) -> Output {
        self.command(opts, args).output().unwrap()
    }

    fn command(&self, opts: Option<&str>, args: &[&str]) -> Command {
        let _ = fs::remove_dir_all(self.0.path().join("dst"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_xs"));
        for name in ["XSYNC_CONFIG", "XDG_CONFIG_HOME", "XSYNC_OPTS", "XSYNC_RSH", "RSYNC_RSH", "XSYNC_PROGRESS"] {
            command.env_remove(name);
        }
        command.current_dir(self.0.path()).env("HOME", self.0.path().join("home")).env("XSYNC_FALLBACK", "0");
        command.envs(opts.map(|opts| ("XSYNC_OPTS", opts))).args(args);
        command
    }

    fn copied(&self) -> Vec<String> {
        let Ok(dir) = fs::read_dir(self.0.path().join("dst")) else { return Vec::new() };
        let mut names: Vec<_> = dir.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

fn errors(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_file_then_the_environment_then_the_command_line() {
    let lab = Lab::new("# defaults\n--exclude '*.o'\n--max-size=1\n");
    // The last --max-size wins, and the filters add up.
    for (opts, args, names) in [
        (None, &["-a", "src/", "dst/"][..], &[][..]),
        (Some("--max-size=4"), &["-a", "src/", "dst/"], &["keep"]),
        (Some("--max-size=4 --exclude=keep"), &["-a", "--max-size=9", "src/", "dst/"], &["b.tmp"]),
        (Some("--max-size=9"), &["-a", "--filter=!", "src/", "dst/"], &["a.o", "b.tmp", "keep"]),
        (Some("--exclude=keep"), &["--no-defaults", "-a", "src/", "dst/"], &["a.o", "b.tmp", "keep"]),
        (Some("--max-size=9"), &["mirror", "src/", "dst/"], &["b.tmp", "keep"]),
    ] {
        let output = lab.run(opts, args);
        assert_eq!(output.status.code(), Some(0), "{opts:?} {args:?}: {}", errors(&output));
        assert_eq!(lab.copied(), names, "{opts:?} {args:?}");
    }
}

#[test]
fn a_run_started_by_another_does_not_add_them_twice() {
    // -hh and -h print sizes differently, and -v twice would name the peer.
    let lab = Lab::new("-v\n--exclude=*.o\n");
    let output = lab.run(None, &["-a", "--reconnect", "-e", "false", "src/", "dst/"]);
    assert_ne!(output.status.code(), Some(0), "--reconnect is for remote copies");
    let plan = lab.run(None, &["-a", "--plan=plan", "src/", "dst/"]);
    assert_eq!(plan.status.code(), Some(0), "{}", errors(&plan));
    let text = fs::read_to_string(lab.0.path().join("plan")).unwrap();
    assert_eq!(text.matches("arg -v\n").count(), 1, "{text}");
    // The plan holds what it was made with, whatever the defaults are by now.
    fs::write(lab.0.path().join("home/.config/xsync/config"), "--exclude=keep\n").unwrap();
    let output = lab.run(None, &["--apply=plan"]);
    assert_eq!(output.status.code(), Some(0), "{}", errors(&output));
    assert_eq!(lab.copied(), ["b.tmp", "keep"]);
}

#[test]
fn a_backup_and_rsync_do_without_them() {
    use std::os::unix::process::CommandExt;
    let lab = Lab::new("--exclude=*.o\n");
    let output = lab.run(None, &["backup", "src/", "dst"]);
    assert_eq!(output.status.code(), Some(0), "{}", errors(&output));
    let name = lab.copied().into_iter().find(|name| !name.starts_with('.') && name != "latest").unwrap();
    assert!(lab.0.path().join("dst").join(name).join("a.o").exists());
    let output = lab.command(None, &["-a", "src/", "dst/"]).arg0("rsync").output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", errors(&output));
    assert_eq!(lab.copied().len(), 3);
}

#[test]
fn a_bad_default_is_named_and_nothing_is_copied() {
    let lab = Lab::new("-a\n--exclud=x\n");
    let output = lab.run(None, &["-a", "src/", "dst/"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(errors(&output).contains("home/.config/xsync/config line 2: --exclud"), "{}", errors(&output));
    let output = lab.run(None, &["--version"]);
    assert_eq!(output.status.code(), Some(0), "{}", errors(&output));

    let lab = Lab::new("-a\n");
    let output = lab.run(Some("elsewhere/"), &["src/", "dst/"]);
    assert_eq!(errors(&output), "xs: XSYNC_OPTS: elsewhere/ is not an option; paths go on the command line\n");
    let missing = lab.command(None, &["src/", "dst/"]).env("XSYNC_CONFIG", "missing").output().unwrap();
    assert_eq!(errors(&missing), "xs: reading missing: No such file or directory (2)\n");
    let none = lab.command(None, &["-a", "src/", "dst/"]).env("XSYNC_CONFIG", "").output().unwrap();
    assert_eq!(none.status.code(), Some(0), "{}", errors(&none));
}

#[test]
fn the_environments_remote_shell_wins_over_the_files() {
    let lab = Lab::new("-e no-such-shell\n");
    let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
    let server = format!("--rsync-path={}", env!("CARGO_BIN_EXE_xs"));
    let dest = format!("fake:{}/dst/", lab.0.path().display());
    let args = ["-a", &server, "src/", &dest];
    assert_ne!(lab.run(None, &args).status.code(), Some(0));
    let output = lab.command(None, &args).env("XSYNC_RSH", &ssh).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", errors(&output));
    assert_eq!(lab.copied().len(), 3);
}
