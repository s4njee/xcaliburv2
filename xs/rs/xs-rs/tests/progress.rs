//! Progress output, `--stats` and `-h`: what a transfer prints when stderr is not a
//! terminal (the live display is exercised by hand in a pty; its parts have unit tests).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

/// A source of 3 regular files (1,000,006 bytes), a subdirectory and a symlink: 6 entries
/// with the top directory.
fn fixture(tag: &str) -> PathBuf {
    let mut root = std::env::temp_dir();
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    root.push(format!("xs-rs-progress-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/big"), vec![7u8; 1_000_000]).unwrap();
    fs::write(root.join("src/a"), b"abc").unwrap();
    fs::write(root.join("src/sub/b"), b"def").unwrap();
    std::os::unix::fs::symlink("a", root.join("src/link")).unwrap();
    root
}

fn run(root: &Path, args: &[&str], remote: Option<&Path>) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").env_remove("XSYNC_PROGRESS").args(args);
    let (src, dst) = (format!("{}/src/", root.display()), format!("{}/dst/", root.display()));
    match remote {
        None => command.arg(src).arg(dst),
        Some(server) => command
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", server.display()))
            .arg(format!("fake:{src}"))
            .arg(dst),
    };
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    output
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn reports_ssh_negotiation_in_progress_and_the_library() {
    let root = tempfile::tempdir().unwrap();
    let ssh = root.path().join("ssh");
    let source = root.path().join("source");
    let destination = root.path().join("destination");
    fs::write(&source, b"file to copy").unwrap();
    fs::write(
        &ssh,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = -G ]; then printf 'loglevel INFO\\n'; exit; fi\n\
             while [ $# -gt 0 ]; do\n\
                 case $1 in\n\
                     -E) printf '%s\\n' 'debug1: kex: algorithm: mlkem768x25519-sha256' \\\n+                        'debug1: kex: client->server cipher: aes128-gcm@openssh.com MAC: <implicit> compression: none' > \"$2\"; shift 2;;\n\
                     -o) shift 2;;\n\
                     *) break;;\n\
                 esac\n\
             done\n\
             exec \"{}\" \"$@\"\n",
            fakessh().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let remote = format!("transport-report-test:{}", destination.display());
    let output = Command::new(xs_rs())
        .args(["-av", "--progress=json", "--no-fallback", "-e"])
        .arg(&ssh)
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .arg(&source)
        .arg(&remote)
        .env("XDG_CACHE_HOME", root.path())
        .env("XSYNC_CONFIG", "")
        .env_remove("XSYNC_REQUIRE_PQ")
        .output()
        .unwrap();
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let details = "\"transport\":{\"kind\":\"ssh\",\"kex\":\"mlkem768x25519-sha256\",\"cipher\":\"aes128-gcm@openssh.com\",\"post_quantum\":true,\"shared\":false}";
    for kind in ["connection", "done"] {
        assert!(stderr.lines().any(|line| line.starts_with(&format!("{{\"type\":\"{kind}\"")) && line.contains(details)), "{stderr}");
    }
    assert!(text(&output.stdout).contains("transport is ssh mlkem768x25519-sha256 (post-quantum), cipher aes128-gcm"));

    let (tx, rx) = std::sync::mpsc::channel();
    let report = xs_engine::Transfer::new(source, remote)
        .arg("--no-require-pq")
        .rsh(ssh.into_os_string())
        .rsync_path(xs_rs().into_os_string())
        .run_with_connection(&xs_engine::Cancel::new(), |_| {}, move |info| tx.send(info.clone()).unwrap());
    assert!(report.success(), "{}", report.describe());
    let info = rx.try_recv().unwrap();
    assert_eq!(info.kind, xs_engine::TransportKind::Ssh);
    assert_eq!(info.kex.as_deref(), Some("mlkem768x25519-sha256"));
    assert_eq!(info.post_quantum, Some(true));
    assert_eq!(report.transport, Some(info));
}

/// Local, pulling from xs-rs, and pulling from the C++ xs when XS_BIN is set.
fn peers() -> Vec<Option<PathBuf>> {
    let mut peers = vec![None, Some(xs_rs())];
    peers.extend(std::env::var_os("XS_BIN").map(|path| Some(PathBuf::from(path))));
    peers
}

#[test]
fn stats_counts_what_was_listed_created_and_transferred() {
    for peer in peers() {
        let root = fixture("stats");
        let output = run(&root, &["-a", "--stats"], peer.as_deref());
        let stdout = text(&output.stdout);
        for line in [
            "Number of files: 6 (reg: 3, dir: 2, link: 1)",
            "Number of created files: 6 (reg: 3, dir: 2, link: 1)",
            "Number of deleted files: 0",
            "Number of regular files transferred: 3",
            "Total file size: 1,000,007 bytes",
            "Total transferred file size: 1,000,006 bytes",
            "Literal data: 1,000,006 bytes",
            "Matched data: 0 bytes",
        ] {
            assert!(stdout.contains(line), "{peer:?}: no {line:?} in\n{stdout}");
        }
        assert!(stdout.contains("\nsent ") && stdout.contains(" bytes/sec\ntotal size is 1,000,007  speedup is "), "{stdout}");
        assert!(output.stderr.is_empty(), "no progress unless asked on a pipe: {}", text(&output.stderr));

        // Nothing to do the second time; with -h the sizes are scaled.
        fs::write(root.join("dst/extra"), b"x").unwrap();
        let output = run(&root, &["-a", "--delete", "--stats", "-h"], peer.as_deref());
        let stdout = text(&output.stdout);
        assert!(stdout.contains("Number of regular files transferred: 0"), "{stdout}");
        assert!(stdout.contains("Number of deleted files: 1 (reg: 1)\n"), "{stdout}");
        assert!(stdout.contains("Total file size: 1.00M bytes"), "{stdout}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn verbose_ends_with_rsyncs_summary_and_hh_uses_binary_units() {
    let root = fixture("verbose");
    let output = run(&root, &["-av"], None);
    let stdout = text(&output.stdout);
    let tail: Vec<&str> = stdout.lines().rev().take(2).collect();
    assert!(tail[0].starts_with("total size is 1,000,007  speedup is "), "{stdout}");
    assert!(tail[1].starts_with("sent ") && tail[1].ends_with(" bytes/sec"), "{stdout}");
    let _ = fs::remove_dir_all(root.join("dst"));
    let stdout = text(&run(&root, &["-a", "--stats", "-hh"], None).stdout);
    assert!(stdout.contains("Total file size: 976.57Ki bytes"), "{stdout}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn progress_modes_on_a_pipe() {
    for peer in peers() {
        let root = fixture("modes");
        // --progress: a line a second, then the completion line.
        let stderr = text(&run(&root, &["-a", "--progress"], peer.as_deref()).stderr);
        assert!(stderr.trim_end().ends_with("files/s") && stderr.contains("3 files"), "{peer:?}: {stderr}");
        assert!(!stderr.contains('\x1b'), "no escapes on a pipe: {stderr:?}");

        // --info=progress2: rsync's line, the last one always printed.
        let _ = fs::remove_dir_all(root.join("dst"));
        let stderr = text(&run(&root, &["-a", "--info=progress2"], peer.as_deref()).stderr);
        let last = stderr.lines().last().unwrap_or_default();
        assert!(last.trim_start().starts_with("1,000,006 100%"), "{peer:?}: {stderr}");
        assert!(last.ends_with("(xfr#3, to-chk=0/3)"), "{peer:?}: {stderr}");

        // --progress=json: the suite's events (plan.md §5.2), one object per line, from start to done,
        // every one with the same envelope and job.
        let _ = fs::remove_dir_all(root.join("dst"));
        let stderr = text(&run(&root, &["-a", "--progress=json"], peer.as_deref()).stderr);
        assert!(stderr.lines().all(|line| line.starts_with('{') && line.ends_with('}')), "{stderr}");
        let first = stderr.lines().next().unwrap_or_default();
        assert!(first.starts_with("{\"type\":\"start\",\"tool\":\"xs-rs\",\"version\":"), "{first}");
        let job = &first[first.find("\"job\":").unwrap()..];
        let job = &job[..job.find(',').unwrap()];
        assert!(stderr.lines().all(|line| line.contains(job) && line.contains("\"ts\":\"")), "{stderr}");
        let last = stderr.lines().last().unwrap_or_default();
        assert!(last.starts_with("{\"type\":\"done\""), "{last}");
        assert!(last.contains("\"files\":3,\"files_total\":3,\"bytes\":1000006"), "{last}");
        assert!(last.contains("\"exit_code\":0,\"success\":true"), "{last}");

        // With -i, an item event for each file sent.
        let _ = fs::remove_dir_all(root.join("dst"));
        let stderr = text(&run(&root, &["-ai", "--progress=json"], peer.as_deref()).stderr);
        assert_eq!(stderr.lines().filter(|line| line.starts_with("{\"type\":\"item\"")).count(), 3, "{stderr}");

        // -q wins over --progress.
        let _ = fs::remove_dir_all(root.join("dst"));
        let output = run(&root, &["-aq", "--progress"], peer.as_deref());
        assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_file_that_fails_is_an_error_event() {
    use std::os::unix::fs::PermissionsExt;
    let root = fixture("json-error");
    let locked = root.join("src/locked");
    fs::write(&locked, b"secret").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let output = Command::new(xs_rs())
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .args(["-a", "--progress=json"])
        .arg(format!("{}/src/", root.display()))
        .arg(format!("{}/dst/", root.display()))
        .output()
        .unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(23), "{stderr}");
    let error = stderr.lines().find(|line| line.starts_with("{\"type\":\"error\"")).unwrap_or_default();
    assert!(error.contains("\"code\":\"partial\"") || error.contains("\"code\":\"io\""), "{stderr}");
    assert!(error.contains("locked"), "{error}");
    let last = stderr.lines().last().unwrap_or_default();
    assert!(last.starts_with("{\"type\":\"done\"") && last.contains("\"exit_code\":23,\"success\":false"), "{last}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn info_takes_rsyncs_topics() {
    let root = fixture("info");
    let stdout = text(&run(&root, &["-a", "--info=stats2,progress0"], None).stdout);
    assert!(stdout.contains("Number of files: 6"), "{stdout}");
    let info =
        |words: &str| Command::new(xs_rs()).args(["-a", words]).arg(root.join("src/")).arg(root.join("x/")).output().unwrap();
    let output = info("--info=flist2");
    assert_eq!(text(&output.stdout), "sending incremental file list\n", "{}", text(&output.stderr));
    assert!(text(&info("--info=name2").stdout).contains(" is uptodate\n"));
    assert!(text(&info("--info=help").stdout).contains("BACKUP     Mention files backed up\n"));
    let output = info("--info=name,bogus2");
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("Unknown --info item: \"bogus\""), "{}", text(&output.stderr));
    let _ = fs::remove_dir_all(&root);
}
