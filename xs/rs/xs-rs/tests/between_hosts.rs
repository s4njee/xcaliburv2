//! F11: a copy between two hosts, `xs hostA:src/ hostB:dst/`. The client runs a sender on
//! one and a receiver on the other and passes the frames between them; with `--direct`, the
//! receiving host connects to the sending one and the file data skips the client.
//!
//! Both "hosts" are this machine through fakessh. A host named `isolated` runs in a network
//! namespace of its own (`unshare -rn`), where nothing outside can be reached.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-between-{tag}-{}-{nanos}", std::process::id()));
        let lab = Lab { src: root.join("src"), dst: root.join("dst"), root };
        fs::create_dir_all(lab.src.join("d/e")).unwrap();
        fs::write(lab.src.join("small"), "small").unwrap();
        fs::write(lab.src.join("d/e/empty"), "").unwrap();
        // Several records' worth, split across workers, in bytes that do not repeat.
        let mut big = Vec::with_capacity(24 << 20);
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        while big.len() < 24 << 20 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            big.extend_from_slice(&x.to_le_bytes());
        }
        fs::write(lab.src.join("d/big"), &big).unwrap();
        for i in 0..30 {
            fs::write(lab.src.join(format!("d/f{i}")), format!("file {i}\n").repeat(i * 50)).unwrap();
        }
        // The ssh stand-in: fakessh, in a namespace with no network for the host `isolated`.
        let ssh = lab.root.join("ssh");
        let script = format!(
            "#!/bin/sh\nfor word in \"$@\"; do\n  if [ \"$word\" = isolated ]; then exec unshare -rn '{0}' \"$@\"; fi\ndone\nexec '{0}' \"$@\"\n",
            fakessh().display()
        );
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        lab
    }

    /// `xs ARGS hostA:src/ hostB:dst/`, through `program` on both hosts, for at most a
    /// minute. `SSH_CONNECTION` is what each server sees: where the client reached it.
    fn run_with(&self, args: &[&str], hosts: (&str, &str), program: &Path, ssh_connection: Option<&str>) -> Run {
        let (out, err) = (self.root.join("stdout"), self.root.join("stderr"));
        let mut command = Command::new(xs_rs());
        command
            .args(args)
            .arg("-e")
            .arg(self.root.join("ssh"))
            .arg(format!("--rsync-path={}", program.display()))
            .arg(format!("{}:{}/", hosts.0, self.src.display()))
            .arg(format!("{}:{}/", hosts.1, self.dst.display()))
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("XS_DATA_STREAMS")
            .stdin(Stdio::null())
            .stdout(fs::File::create(&out).unwrap())
            .stderr(fs::File::create(&err).unwrap());
        match ssh_connection {
            Some(value) => command.env("SSH_CONNECTION", value),
            None => command.env_remove("SSH_CONNECTION"),
        };
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let run = Run {
            code: status.and_then(|status| status.code()),
            stdout: fs::read_to_string(out).unwrap_or_default(),
            stderr: fs::read_to_string(err).unwrap_or_default(),
        };
        if status.is_none() {
            // The servers too, before the assertion.
            let _ = Command::new("pkill").arg("-f").arg(self.root.to_string_lossy().as_ref()).status();
            panic!("the copy between hosts hung:\n{}", run.stderr);
        }
        run
    }

    fn run(&self, args: &[&str], ssh_connection: Option<&str>) -> Run {
        self.run_with(args, ("hostA", "hostB"), &xs_rs(), ssh_connection)
    }

    fn assert_same(&self) {
        assert_eq!(tree(&self.src), tree(&self.dst), "the destination differs from the source");
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Every path under `root` with its contents (None for a directory), sorted.
fn tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if path.is_dir() {
                pending.push(path);
                out.push((rel, None));
            } else {
                out.push((rel, Some(fs::read(&path).unwrap())));
            }
        }
    }
    out.sort();
    out
}

/// "Total bytes received: N" (or sent) from `--stats`, as a number.
fn stat(stdout: &str, name: &str) -> u64 {
    let line = stdout.lines().find(|line| line.starts_with(name)).unwrap_or_else(|| panic!("no {name} in:\n{stdout}"));
    line[name.len()..].trim().trim_end_matches(" bytes").replace(',', "").parse().unwrap()
}

#[test]
fn a_tree_copies_between_two_hosts_and_updates() {
    let lab = Lab::new("copy");
    let run = lab.run(&["-a", "--stats"], None);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(run.stderr, "");
    lab.assert_same();
    // The receiving host's counts, though neither end is this machine.
    assert!(run.stdout.contains("Number of files: 36 (reg: 33, dir: 3)"), "{}", run.stdout);
    assert!(run.stdout.contains("Number of regular files transferred: 33"), "{}", run.stdout);
    let size: u64 = tree(&lab.src).iter().filter_map(|(_, data)| data.as_ref()).map(|data| data.len() as u64).sum();
    assert_eq!(stat(&run.stdout, "Total file size:"), size);

    // A change and a file only the destination has: the receiver's events, printed here.
    fs::write(lab.src.join("small"), "changed").unwrap();
    fs::write(lab.dst.join("stale"), "stale").unwrap();
    let run = lab.run(&["-a", "-i", "--delete"], None);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    lab.assert_same();
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert!(lines.contains(&"*deleting   stale"), "{}", run.stdout);
    assert!(lines.iter().any(|line| line.ends_with(" small") && line.starts_with("<f")), "{}", run.stdout);
    assert!(!run.stdout.contains("big"), "an unchanged file was sent: {}", run.stdout);
}

#[test]
fn the_relay_shares_one_delta_seed_across_both_servers() {
    let lab = Lab::new("delta-seed");
    let run = lab.run(&["-a"], None);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let source = fs::read(lab.src.join("d/big")).unwrap();
    let mut changed = source.clone();
    changed[1_500_000..1_600_000].fill(0xaa);
    for direct in [false, true] {
        fs::write(lab.dst.join("d/big"), &changed).unwrap();
        let mut args = vec!["-aI", "--stats"];
        if direct {
            args.extend(["--direct", "-vv"]);
        }
        let run = lab.run(&args, Some("127.0.0.1 40000 127.0.0.1 22"));
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        if direct {
            assert!(run.stderr.contains("file data on"), "{}", run.stderr);
        }
        assert!(stat(&run.stdout, "Matched data:") > source.len() as u64 / 2, "{}", run.stdout);
        lab.assert_same();
    }
}

#[test]
fn direct_data_goes_from_host_to_host() {
    let lab = Lab::new("direct");
    let run = lab.run(&["-a", "-vv", "--stats", "--direct"], Some("127.0.0.1 40000 127.0.0.1 22"));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    lab.assert_same();
    assert!(run.stderr.contains("TCP connections from the receiving host to 127.0.0.1"), "{}", run.stderr);
    // 24 MiB went from host to host; through this machine, only the control frames.
    assert!(stat(&run.stdout, "Total bytes received:") < 1 << 20, "{}", run.stdout);
    assert!(stat(&run.stdout, "Total bytes sent:") < 1 << 20, "{}", run.stdout);
}

#[test]
fn direct_falls_back_when_the_sending_host_cannot_offer_it() {
    let lab = Lab::new("no-offer");
    // No SSH_CONNECTION: the sending host does not know where it was reached.
    let run = lab.run(&["-a", "--stats", "--direct"], None);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    lab.assert_same();
    assert_eq!(
        run.stderr,
        "xs: --direct: the sending host cannot offer it (it needs xs with --direct support, reached over ssh); file data passes through this machine\n"
    );
    assert!(stat(&run.stdout, "Total bytes received:") > 24 << 20, "{}", run.stdout);
}

#[test]
fn direct_falls_back_when_the_receiving_host_cannot_reach_the_sending_one() {
    if !Command::new("unshare").args(["-rn", "true"]).status().is_ok_and(|status| status.success()) {
        eprintln!("skipped: unshare -rn (user and network namespaces) is not available here");
        return;
    }
    let lab = Lab::new("unreachable");
    // The receiver is root in its namespace, so it cannot set owners outside it: no -a.
    let run =
        lab.run_with(&["-rlt", "--stats", "--direct"], ("hostA", "isolated"), &xs_rs(), Some("127.0.0.1 40000 127.0.0.1 22"));
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    lab.assert_same();
    assert!(run.stderr.starts_with("xs: --direct: from the receiving host, no connection to 127.0.0.1:"), "{}", run.stderr);
    assert!(run.stderr.ends_with("; file data passes through this machine\n"), "{}", run.stderr);
    assert!(stat(&run.stdout, "Total bytes received:") > 24 << 20, "{}", run.stdout);
}

#[test]
fn a_missing_source_ends_as_a_push_would() {
    let lab = Lab::new("missing");
    fs::remove_dir_all(&lab.src).unwrap();
    let run = lab.run(&["-a"], None);
    assert_eq!(run.code, Some(23), "{}", run.stderr);
    assert!(run.stderr.contains("No such file or directory"), "{}", run.stderr);
}

#[test]
fn sources_must_all_be_on_one_host() {
    let lab = Lab::new("mixed");
    let mut command = Command::new(xs_rs());
    command
        .args(["-a", "-e"])
        .arg(fakessh())
        .arg(format!("{}/small", lab.src.display()))
        .arg(format!("hostA:{}/d", lab.src.display()))
        .arg(format!("hostB:{}/", lab.dst.display()))
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0");
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "xs: a copy to another host takes its sources from one host, or from this machine: not both\n"
    );

    let mut command = Command::new(xs_rs());
    command
        .args(["-a", "-e"])
        .arg(fakessh())
        .arg(format!("hostA:{}/small", lab.src.display()))
        .arg(format!("hostC:{}/d", lab.src.display()))
        .arg(format!("hostB:{}/", lab.dst.display()))
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0");
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "xs: the sources of a copy between two hosts must all be on one host\n");
}

#[test]
fn a_write_error_on_the_receiving_host_ends_the_copy() {
    let lab = Lab::new("write-error");
    // Both hosts run xs under a 4 MiB file-size limit; only the receiver writes.
    let limited = lab.root.join("limited");
    fs::write(&limited, format!("#!/bin/sh\nulimit -f 4096\ntrap '' XFSZ\nexec '{}' \"$@\"\n", xs_rs().display())).unwrap();
    fs::set_permissions(&limited, fs::Permissions::from_mode(0o755)).unwrap();
    for direct in [None, Some("127.0.0.1 40000 127.0.0.1 22")] {
        let args: &[&str] = if direct.is_some() { &["-a", "--direct"] } else { &["-a"] };
        let run = lab.run_with(args, ("hostA", "hostB"), &limited, direct);
        assert_eq!(run.code, Some(11), "{}", run.stderr);
        let expected = format!("xs: write failed on \"{}\": File too large (27)\n", lab.dst.join("d/big").display());
        assert_eq!(run.stderr, expected, "one message, naming the file");
        let left: Vec<String> = fs::read_dir(lab.dst.join("d"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "temporary files left: {left:?}");
    }
}

/// Options that only the sending or only the receiving host acts on.
#[test]
fn what_one_host_alone_does_works_between_two() {
    use std::os::unix::fs::{symlink, MetadataExt};

    let copy = |lab: &Lab, args: &[&str]| {
        let run = lab.run(args, None);
        assert_eq!(run.code, Some(0), "{args:?}: {}", run.stderr);
        run
    };
    // The receiver's: a backup, a place for unfinished files, and files that another tree has.
    let lab = Lab::new("one-sided");
    fs::create_dir_all(lab.dst.join(".part")).unwrap();
    fs::write(lab.dst.join("small"), "an older one").unwrap();
    let start = &fs::read(lab.src.join("d/big")).unwrap()[..20 << 20];
    fs::create_dir_all(lab.dst.join("d/.part")).unwrap();
    fs::write(lab.dst.join("d/.part/big"), start).unwrap();
    let run = copy(&lab, &["-ab", "--stats", "--partial-dir=.part"]);
    assert!(run.stdout.contains("Matched data: 20,971,520 bytes"), "{}", run.stdout);
    assert_eq!(fs::read(lab.dst.join("small~")).unwrap(), b"an older one");
    assert!(fs::read(lab.dst.join("d/big")).unwrap() == fs::read(lab.src.join("d/big")).unwrap());

    let earlier = lab.root.join("earlier");
    fs::rename(&lab.dst, &earlier).unwrap();
    copy(&lab, &["-a", &format!("--link-dest={}", earlier.display()), "--delay-updates"]);
    lab.assert_same();
    let inode = |path: &Path| fs::metadata(path).unwrap().ino();
    assert_eq!(inode(&lab.dst.join("d/big")), inode(&earlier.join("d/big")), "it is not linked");

    // More than half would go, so nothing does.
    for i in 0..200 {
        fs::write(lab.dst.join(format!("extra{i}")), "").unwrap();
    }
    let run = lab.run(&["-a", "--delete", "--max-delete=50%"], None);
    assert_ne!(run.code, Some(0));
    assert!(lab.dst.join("extra0").exists(), "{}", run.stderr);
    copy(&lab, &["-a", "--delete", "--max-delete=95%"]);
    lab.assert_same();

    // -K, the receiver's, and -k and --copy-unsafe-links, the sender's.
    fs::create_dir_all(lab.root.join("elsewhere")).unwrap();
    fs::write(lab.root.join("elsewhere/inside"), "x").unwrap();
    fs::remove_dir_all(lab.dst.join("d")).unwrap();
    symlink(lab.root.join("elsewhere"), lab.dst.join("d")).unwrap();
    copy(&lab, &["-aK"]);
    assert!(lab.dst.join("d").is_symlink() && lab.root.join("elsewhere/big").exists());
    symlink(lab.root.join("elsewhere"), lab.src.join("link")).unwrap();
    for option in ["-k", "--copy-unsafe-links"] {
        copy(&lab, &["-aK", option]);
        assert!(!lab.dst.join("link").is_symlink() && lab.dst.join("link/inside").exists(), "{option}");
        fs::remove_dir_all(lab.dst.join("link")).unwrap();
    }
}
