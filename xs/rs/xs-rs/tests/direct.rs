//! `--direct` (F9): file data on sealed TCP connections beside the ssh session.
//!
//! fakessh hands the "remote" xs this process's environment, so SSH_CONNECTION here is
//! what a real sshd would set: the server listens on its third field, 127.0.0.1.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

struct Lab {
    root: PathBuf,
    src: PathBuf,
    dst: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-direct-{tag}-{}-{nanos}", std::process::id()));
        let lab = Lab { src: root.join("src"), dst: root.join("dst"), root };
        fs::create_dir_all(lab.src.join("d/e")).unwrap();
        fs::write(lab.src.join("small"), "small").unwrap();
        fs::write(lab.src.join("d/e/empty"), "").unwrap();
        // Larger than several records and split across workers, in bytes that do not repeat.
        let mut big = Vec::with_capacity(40 << 20);
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        while big.len() < 40 << 20 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            big.extend_from_slice(&x.to_le_bytes());
        }
        fs::write(lab.src.join("d/big"), &big).unwrap();
        for i in 0..50 {
            fs::write(lab.src.join(format!("d/f{i}")), format!("file {i}\n").repeat(i * 100)).unwrap();
        }
        lab
    }

    /// `xs -a ARGS` from `from` to `to`, either of which may be `fake:PATH`.
    fn run(&self, args: &[&str], from: &str, to: &str, ssh_connection: Option<&str>) -> Output {
        let mut command = Command::new(xs_rs());
        command
            .arg("-a")
            .args(args)
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(from)
            .arg(to)
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("XS_DATA_STREAMS")
            .stdin(Stdio::null());
        match ssh_connection {
            Some(value) => command.env("SSH_CONNECTION", value),
            None => command.env_remove("SSH_CONNECTION"),
        };
        command.output().unwrap()
    }

    fn push(&self, args: &[&str], ssh_connection: Option<&str>) -> Output {
        self.run(args, &format!("{}/", self.src.display()), &format!("fake:{}/", self.dst.display()), ssh_connection)
    }

    fn pull(&self, args: &[&str], ssh_connection: Option<&str>) -> Output {
        self.run(args, &format!("fake:{}/", self.src.display()), &format!("{}/", self.dst.display()), ssh_connection)
    }

    fn assert_copied(&self) {
        for rel in ["small", "d/e/empty", "d/big", "d/f7", "d/f49"] {
            assert_eq!(fs::read(self.src.join(rel)).unwrap(), fs::read(self.dst.join(rel)).unwrap(), "{rel} differs");
        }
        assert_eq!(fs::read_dir(self.dst.join("d")).unwrap().count(), 52);
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const LOOPBACK: &str = "127.0.0.1 40000 127.0.0.1 22";

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_push_sends_file_data_on_direct_connections() {
    let lab = Lab::new("push");
    let output = lab.push(&["--direct", "-vv", "-j4"], Some(LOOPBACK));
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("file data on 4 TCP connections to 127.0.0.1"), "{}", stderr(&output));
    lab.assert_copied();
}

#[test]
fn a_pull_receives_file_data_on_direct_connections() {
    let lab = Lab::new("pull");
    let output = lab.pull(&["--direct", "-vv"], Some(LOOPBACK));
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("TCP connections to 127.0.0.1"), "{}", stderr(&output));
    lab.assert_copied();
}

#[test]
fn a_port_already_taken_leaves_the_data_on_ssh() {
    let lab = Lab::new("taken");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let output = lab.push(&[&format!("--direct-port={port}")], Some(LOOPBACK));
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stderr(&output);
    assert!(text.contains("cannot listen on 127.0.0.1:") && text.contains("file data stays on ssh"), "{text}");
    lab.assert_copied();
}

#[test]
fn a_server_with_no_ssh_address_declines_and_the_copy_goes_on() {
    let lab = Lab::new("plain");
    let output = lab.pull(&["--direct"], None);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("the server cannot offer it"), "{}", stderr(&output));
    lab.assert_copied();
}

#[test]
fn a_local_copy_ignores_direct() {
    let lab = Lab::new("local");
    let output = Command::new(xs_rs())
        .args(["-a", "--direct"])
        .arg(format!("{}/", lab.src.display()))
        .arg(format!("{}/", lab.dst.display()))
        .env("XSYNC_CONFIG", "")
        .env("SSH_CONNECTION", LOOPBACK)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("ignored for a local copy"), "{}", stderr(&output));
    lab.assert_copied();
}

/// A push to the host `nas` by its name in hosts.toml, with no `-e`. `ssh` on PATH is fakessh, and
/// `xsh` only notes that it was asked. Returns the output, and whether xsh was asked.
fn push_to_named_host(lab: &Lab, hosts: &str, args: &[&str]) -> (Output, bool) {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (bin, asked) = (lab.root.join("bin"), lab.root.join("asked-xsh"));
    if !bin.exists() {
        fs::create_dir(&bin).unwrap();
        symlink(xs_rs(), bin.join("xs-rs")).unwrap();
        symlink(fakessh(), bin.join("ssh")).unwrap();
        fs::write(bin.join("xsh"), format!("#!/bin/sh\ntouch '{}'\nexit 1\n", asked.display())).unwrap();
        fs::set_permissions(bin.join("xsh"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = fs::remove_file(&asked);
    let _ = fs::remove_dir_all(&lab.dst);
    fs::write(lab.root.join("hosts.toml"), hosts).unwrap();
    let output = Command::new(xs_rs())
        .args(["-a", "-vv"])
        .args(args)
        .arg(format!("{}/", lab.src.display()))
        .arg(format!("nas:{}/", lab.dst.display()))
        .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
        .env("XS_XSH_BIN", bin.join("xsh"))
        .env("XCAL_HOSTS", lab.root.join("hosts.toml"))
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .env("XDG_CACHE_HOME", lab.root.join("cache"))
        .env("SSH_CONNECTION", LOOPBACK)
        .env_remove("XS_DATA_STREAMS")
        .env_remove("XSYNC_RSH")
        .env_remove("RSYNC_RSH")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (output, asked.exists())
}

const PLAIN: &str = "[[host]]\nname = \"nas\"\nssh = \"nas\"\n";
const DIRECT: &str = "[[host]]\nname = \"nas\"\nssh = \"nas\"\n[host.xs]\ndirect = true\n";

#[test]
fn a_host_can_have_direct_by_default() {
    let lab = Lab::new("host");
    // (hosts.toml, arguments, whether file data goes direct, whether xsh is tried first)
    for (hosts, args, direct, xsh) in [
        (PLAIN, &[][..], false, true),
        (DIRECT, &[], true, false),
        (DIRECT, &["--no-direct"], false, true),
        (PLAIN, &["--direct"], true, false),
    ] {
        let (mut output, mut asked) = push_to_named_host(&lab, hosts, args);
        // xs gives xsh 300 ms and then goes on over ssh. On a busy machine the script here may not
        // have started by then.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while xsh && !asked && std::time::Instant::now() < end {
            (output, asked) = push_to_named_host(&lab, hosts, args);
        }
        let text = stderr(&output);
        assert!(output.status.success(), "{args:?}: {text}");
        assert_eq!(text.contains("TCP connections to 127.0.0.1"), direct, "{hosts} {args:?}: {text}");
        assert_eq!(asked, xsh, "{hosts} {args:?}: {text}");
        lab.assert_copied();
    }
}

#[test]
fn a_wrong_xs_table_is_refused_before_anything_is_copied() {
    let lab = Lab::new("wrong");
    for (table, says) in [
        ("[host.xs]\ndirect = 1\n", "xs.direct must be true or false"),
        ("[host.xs]\ndirekt = true\n", "xs.direkt: unknown key"),
        ("transport = \"xsh\"\n[host.xs]\ndirect = true\n", "xs.direct needs ssh"),
    ] {
        let (output, asked) = push_to_named_host(&lab, &format!("{PLAIN}{table}"), &[]);
        let text = stderr(&output);
        assert!(!output.status.success() && text.contains("host \"nas\"") && text.contains(says), "{table}: {text}");
        assert!(!asked && !lab.dst.exists(), "{table}: {text}");
    }
}
