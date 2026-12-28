//! End-to-end tests for the xnet binary: link tests, hosts pairs, path probes and (on Linux)
//! the process traffic view. Unit tests for parsers and protocol pieces live beside the code.

use std::fs;
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_xnet");

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!(
            "xnet-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn link_test_localhost_reports_phases_cpu_response_and_preflight() {
    let output = Command::new(EXE)
        .args([
            "test",
            "localhost",
            "--duration",
            "1",
            "--streams",
            "1",
            "--limit",
            "20M",
            "--json",
        ])
        .output()
        .expect("run xnet test");
    assert!(
        output.status.success(),
        "status {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Preflight"), "{stderr}");
    assert!(stderr.contains("20.0 Mbit/s"), "{stderr}");
    assert!(stderr.contains("Testing download"), "{stderr}");

    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("json report on stdout");
    assert_eq!(report["host"], "localhost");
    assert_eq!(report["route"], "local");
    assert_eq!(report["preflight"]["estimated_bytes"], 2_500_000.0);
    let phases = report["phases"].as_array().unwrap();
    assert_eq!(phases.len(), 2);
    assert_eq!(phases[0]["direction"], "download");
    assert_eq!(phases[1]["direction"], "upload");
    for phase in phases {
        assert_eq!(phase["streams"], 1);
        let bits = phase["bits_per_second"].as_f64().unwrap();
        // A 20 Mbit/s cap should hold within a generous margin even on a busy runner.
        assert!(
            (5_000_000.0..=30_000_000.0).contains(&bits),
            "throughput {bits} out of range"
        );
        assert!(phase["response_times"].is_object(), "{phase}");
        assert!(phase["bytes"].as_u64().unwrap() > 0);
        assert!(phase["seconds"].as_f64().unwrap() >= 0.4);
    }
    if cfg!(target_os = "linux") {
        assert!(report["diagnostics"]["findings"].as_array().unwrap().len() >= 2);
    }
    // Missing readings are listed, not reported as healthy zeroes.
    assert!(
        report["diagnostics"]["unavailable"]
            .as_array()
            .is_some_and(|u| !u.is_empty())
    );
}

#[test]
fn missing_hosts_file_is_a_configuration_error() {
    let temp = TempDir::new("missing-hosts");
    let missing = temp.path().join("absent.toml");
    let output = Command::new(EXE)
        .args(["test", "--hosts", "all", "--yes", "--duration", "1"])
        .env("XCAL_HOSTS", &missing)
        .output()
        .expect("run xnet test --hosts");
    assert_eq!(output.status.code(), Some(78));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no hosts.toml"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn hosts_pairs_estimate_runtime_ask_and_run_sequentially() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new("pairs");
    let hosts_path = temp.path().join("hosts.toml");
    fs::write(
        &hosts_path,
        r#"
[[host]]
name = "here"
groups = ["lan"]

[[host]]
name = "alpha"
ssh = "alpha"
address = "127.0.0.1"
groups = ["lan"]

[[host]]
name = "beta"
ssh = "beta"
address = "127.0.0.1"
groups = ["lan"]
"#,
    )
    .unwrap();
    let fake_ssh = temp.path().join("fake-ssh");
    fs::write(
        &fake_ssh,
        "#!/bin/sh\nfor last do :; done\nexec /bin/sh -c \"$last\"\n",
    )
    .unwrap();
    fs::set_permissions(&fake_ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let bin_dir = temp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    std::os::unix::fs::symlink(EXE, bin_dir.join("xnet")).unwrap();
    let runtime_dir = temp.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // Declining the prompt sends no test traffic and exits 0.
    let declined = Command::new(EXE)
        .args([
            "test",
            "--hosts",
            "@lan",
            "--duration",
            "1",
            "--streams",
            "1",
        ])
        .env("XCAL_HOSTS", &hosts_path)
        .env("XCAL_SSH", &fake_ssh)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("PATH", &path_env)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run declined pairs");
    assert!(declined.status.success());
    let stderr = String::from_utf8_lossy(&declined.stderr);
    assert!(stderr.contains("Estimated runtime"), "{stderr}");
    assert!(stderr.contains("3 pair(s)"), "{stderr}");
    assert!(stderr.contains("here <-> alpha"), "{stderr}");
    assert!(stderr.contains("Cancelled"), "{stderr}");
    assert!(declined.stdout.is_empty());

    // --yes runs all three pairs sequentially, including the remote-to-remote one over the
    // stand-in ssh client.
    let output = Command::new(EXE)
        .args([
            "test",
            "--hosts",
            "@lan",
            "--yes",
            "--duration",
            "1",
            "--streams",
            "1",
            "--limit",
            "20M",
            "--json",
        ])
        .env("XCAL_HOSTS", &hosts_path)
        .env("XCAL_SSH", &fake_ssh)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("PATH", &path_env)
        .output()
        .expect("run pair tests");
    assert!(
        output.status.success(),
        "status {:?}\nstderr: {}\nstdout: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let pairs: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pair json on stdout");
    let pairs = pairs.as_array().unwrap();
    assert_eq!(pairs.len(), 3);
    for pair in pairs {
        assert!(pair["result"].is_object(), "{pair}");
        assert!(pair["error"].is_null(), "{pair}");
        let phases = pair["result"]["phases"].as_array().unwrap();
        assert_eq!(phases.len(), 2);
        assert!(phases.iter().all(|p| p["bytes"].as_u64().unwrap() > 0));
    }
    let names: Vec<(String, String)> = pairs
        .iter()
        .map(|p| {
            (
                p["pair"][0].as_str().unwrap().to_string(),
                p["pair"][1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("here".into(), "alpha".into()),
            ("here".into(), "beta".into()),
            ("alpha".into(), "beta".into())
        ]
    );
    // The remote-to-remote pair ran the client on alpha against beta.
    assert_eq!(pairs[2]["client"], "alpha");
    assert_eq!(pairs[2]["result"]["route"], "ssh -> ssh");
}

#[test]
fn path_localhost_on_linux_uses_unprivileged_icmp_or_explains_why_not() {
    let output = Command::new(EXE)
        .args([
            "path",
            "127.0.0.1",
            "--json",
            "--probes",
            "2",
            "--max-hops",
            "2",
            "--timeout",
            "1",
        ])
        .output()
        .expect("run xnet path");
    if cfg!(target_os = "linux") {
        if output.status.code() == Some(69) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("ping_group_range") || stderr.contains("ICMP"),
                "{stderr}"
            );
        } else {
            assert!(
                output.status.success(),
                "status {:?}\nstderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            let report: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("path json on stdout");
            assert_eq!(report["reached"], true);
            assert_eq!(report["address"], "127.0.0.1");
            assert_eq!(report["hops"][0]["ttl"], 1);
            assert_eq!(report["hops"][0]["address"], "127.0.0.1");
            assert_eq!(report["hops"][0]["reached_destination"], true);
        }
    } else {
        assert_eq!(output.status.code(), Some(69));
        assert!(String::from_utf8_lossy(&output.stderr).contains("unavailable"));
    }
}

#[test]
fn path_unknown_host_uses_unknown_host_exit_code() {
    let output = Command::new(EXE)
        .args(["path", "definitely.invalid.", "--timeout", "1"])
        .output()
        .expect("run xnet path unknown");
    if cfg!(target_os = "linux") {
        assert_eq!(output.status.code(), Some(68));
    } else {
        // On other platforms Linux path probing is unavailable before DNS is tried.
        assert_eq!(output.status.code(), Some(69));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn traffic_view_json_and_table_attribute_local_tcp_sockets() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let drain = thread::spawn(move || {
        let Ok((mut server, _)) = listener.accept() else {
            return;
        };
        let mut buffer = [0u8; 64 * 1024];
        // Drain without writing back, so the sender never blocks on a full echo buffer.
        while matches!(server.read(&mut buffer), Ok(n) if n > 0) {}
        drop(server);
    });
    let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut writer = client.try_clone().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_writer = stop.clone();
    let write_thread = thread::spawn(move || {
        let buffer = vec![0x5a_u8; 64 * 1024];
        while !stop_writer.load(Ordering::Relaxed) {
            if writer.write_all(&buffer).is_err() {
                break;
            }
        }
    });
    // Let the connection exist before sampling starts.
    thread::sleep(Duration::from_millis(100));

    let output = Command::new(EXE)
        .args(["--once", "--interval", "0.4", "--json"])
        .output()
        .expect("run xnet --json");
    stop.store(true, Ordering::Relaxed);
    let _ = client.shutdown(std::net::Shutdown::Both);
    let _ = write_thread.join();
    let _ = drain.join();

    assert!(
        output.status.success(),
        "status {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("traffic json");
    assert!(report["unreadable_processes"].is_u64());
    assert!(
        report["interface_total"]["download_bytes_per_second"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert!(report["unattributed"]["download_bytes_per_second"].is_number());
    let processes = report["processes"].as_array().unwrap();
    let row = processes
        .iter()
        .find(|p| {
            p["peers"]
                .as_array()
                .is_some_and(|peers| peers.iter().any(|peer| peer["address"] == "127.0.0.1"))
                && p["connections"].as_u64().unwrap_or(0) > 0
        })
        .unwrap_or_else(|| panic!("no process row with loopback peer in {report}"));
    assert!(row["pid"].as_u64().unwrap() > 0);
    assert!(row["start_time"].as_u64().unwrap() > 0);
    // The test process both sends (client socket) and receives (accepted socket) on loopback.
    let download = row["download_bytes_per_second"].as_f64();
    let upload = row["upload_bytes_per_second"].as_f64();
    assert!(
        download.is_some_and(|v| v > 0.0) && upload.is_some_and(|v| v > 0.0),
        "{row}"
    );
    // Peer names are omitted unless --names was requested.
    assert!(row["peers"][0].get("name").is_none(), "{row}");

    // Human output uses the dark theme and shows the remainder note and QUIC mention.
    let human = Command::new(EXE)
        .args(["--once", "--interval", "0.2", "--color", "always"])
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .output()
        .expect("run xnet human");
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("other users and UDP"), "{text}");
    assert!(text.contains("QUIC"), "{text}");
    assert!(
        text.contains("48;2;21;24;27"),
        "xxplorer chrome bar missing: {text}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn interfaces_json_keeps_unknown_and_idle_distinct() {
    // The sampler sleeps one second and reads twice; check the live interface mode's shape
    // and that each interface stays a separate row.
    let output = Command::new(EXE)
        .args(["--interfaces", "--json"])
        .output()
        .expect("run xnet --interfaces --json");
    assert!(output.status.success());
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = rows.as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        assert!(row["interface"].is_string());
        assert!(row.get("receive_bytes_per_second").is_some());
        assert!(row.get("send_bytes_per_second").is_some());
        assert!(row.get("total").is_none(), "interfaces must stay separate");
    }
}
