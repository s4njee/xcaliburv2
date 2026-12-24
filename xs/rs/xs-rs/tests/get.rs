//! `xs get` (UX-U41) and `--explain-cmd` (UX-U43).

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Lab(tempfile::TempDir);

impl Lab {
    /// An ssh on which each host has a folder of its own, but `gone`, which cannot be reached.
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        let root = lab.0.path().display();
        let ssh = format!("#!/bin/sh\nhost=\"$1\"; shift\n[ \"$host\" = gone ] && {{ echo 'no route' >&2; exit 255; }}\ncd '{root}/hosts/'\"$host\" || exit 255\nexec sh -c \"$*\"\n");
        fs::write(lab.0.path().join("ssh"), ssh).unwrap();
        fs::set_permissions(lab.0.path().join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();
        for host in ["web1", "web2", "web3"] {
            fs::create_dir_all(lab.0.path().join("hosts").join(host).join("log")).unwrap();
            fs::write(lab.0.path().join("hosts").join(host).join("log/app.log"), host).unwrap();
            fs::write(lab.0.path().join("hosts").join(host).join("log/other"), host).unwrap();
        }
        lab
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(support::xs_rs());
        command.current_dir(self.0.path()).env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").arg("get");
        command.arg("-e").arg(self.0.path().join("ssh")).arg(format!("--rsync-path={}", support::xs_rs().display())).args(args);
        command
    }

    fn get(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.path().join(path)).unwrap_or_default()
    }
}

#[test]
fn each_host_gets_a_folder() {
    let lab = Lab::new();
    let output = lab.get(&["-v", "--hosts=2", "web{1..3}:log/*.log", "logs/{host}/"]);
    assert!(output.status.success(), "{output:?}");
    for host in ["web1", "web2", "web3"] {
        assert_eq!(lab.read(&format!("logs/{host}/app.log")), host);
        assert!(!lab.0.path().join("logs").join(host).join("other").exists());
        assert!(String::from_utf8_lossy(&output.stdout).lines().any(|line| line == format!("{host}: app.log")), "{output:?}");
    }
    assert!(String::from_utf8_lossy(&output.stderr).contains("copied from all 3 computers"));
}

#[test]
fn one_that_fails_holds_up_no_other() {
    let lab = Lab::new();
    let output = lab.get(&["web1:log/", "gone:log/", "web2:log/", "logs/{host}"]);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && said.contains("1 of 3 computers failed: gone (exit") && said.contains("gone: no route"),
        "{said}"
    );
    assert!(lab.read("logs/web1/app.log") == "web1" && lab.read("logs/web2/app.log") == "web2");
    for wrong in [
        &["web{1,2}:log", "logs"][..],
        &["log", "logs/{host}"],
        &["web1:log"],
        &["--watch", "web1:log", "x"],
        &["--hosts=0", "web1:log", "x"],
    ] {
        assert_eq!(lab.get(wrong).status.code(), Some(1), "{wrong:?}");
    }
}

#[test]
fn stopping_it_stops_every_copy() {
    let lab = Lab::new();
    for host in ["web1", "web2"] {
        let noise: Vec<u8> = (0..1_000_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes()).collect();
        fs::write(lab.0.path().join("hosts").join(host).join("log/big"), noise).unwrap();
    }
    let started = Instant::now();
    let child = lab
        .command(&["--bwlimit=200K", "web{1,2}:log/", "logs/{host}"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    Command::new("kill").arg(child.id().to_string()).status().unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(20));
    assert!(started.elapsed() < Duration::from_secs(10));
    let left = Command::new("pgrep").arg("-f").arg(lab.0.path().join("ssh")).output().unwrap();
    assert!(left.stdout.is_empty(), "copies are still running");
}

#[test]
fn a_command_is_explained_in_words() {
    let explain = |args: &[&str]| {
        let output = Command::new(support::xs_rs()).env("XSYNC_CONFIG", "").arg("--explain-cmd").args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    // Nothing is looked at: neither path is there.
    let said = explain(&["-avz", "--delete", "--exclude", "*.o", "src", "host:dst"]);
    for part in [
        "Copy src, itself",
        "A folder src arrives as host:dst/src.",
        "host is another computer",
        "not in the source is deleted",
        "\n  -a ",
        "\n  -v ",
        "\n  -z ",
        "\n  --exclude *.o  leave out what matches",
        "\n  --delete ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("see rsync's manual"), "{said}");
    let said = explain(&["-t", "src/", "dst"]);
    assert!(
        said.contains("what is in src/, but not the folder itself")
            && said.contains("Folders are left out")
            && said.contains("Nothing is deleted"),
        "{said}"
    );
    assert!(explain(&["-an", "--delete", "src/", "dst"]).contains("only a trial"));
}
