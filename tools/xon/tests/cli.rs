use std::ffi::OsString;
use std::fs;
use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const XON: &str = env!("CARGO_BIN_EXE_xon");

struct Fleet {
    dir: tempfile::TempDir,
    hosts: PathBuf,
    ssh: PathBuf,
}

impl Fleet {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("hosts.toml");
        let ssh = dir.path().join("stand-in ssh");
        fs::write(
            &hosts,
            r#"
[[host]]
name = "local"
groups = ["lan"]
[[host]]
name = "alpha"
ssh = "alpha"
groups = ["lan", "remote"]
[[host]]
name = "beta"
ssh = "beta"
groups = ["lan", "remote"]
"#,
        )
        .unwrap();

        // Accept the same -F / -T / -- and trailing command words as OpenSSH.
        executable(
            &ssh,
            r#"#!/bin/sh
if [ "$1" = "-F" ]; then shift 2; fi
if [ "$1" = "-T" ]; then shift; fi
if [ "$1" = "--" ]; then shift; fi
export XON_TEST_HOST="$1"
shift
exec /bin/sh -c "$*"
"#,
        );
        Self { dir, hosts, ssh }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(XON);
        command
            .current_dir(self.path())
            .env("XCAL_HOSTS", &self.hosts)
            .env("XCAL_SSH", &self.ssh)
            .env("XDG_RUNTIME_DIR", self.path())
            .env("XON_TEST_HOST", "local");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

#[test]
fn grouped_order_and_highest_exit_status_match_selected_hosts() {
    let fleet = Fleet::new();
    let result = fleet.run(&["all", "--", "sh", "-c",
        "echo \"$XON_TEST_HOST output\"; case $XON_TEST_HOST in alpha) exit 4;; beta) exit 17;; esac"]);
    assert_eq!(result.status.code(), Some(17), "{result:?}");
    assert_eq!(
        result.stdout,
        b"== local ==\nlocal output\n== alpha ==\nalpha output\n== beta ==\nbeta output\n"
    );
    assert!(String::from_utf8_lossy(&result.stderr).contains("local=0  alpha=4  beta=17"));
    let result = success(fleet.run(&["all,-alpha", "--", "printf", "included"]));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("alpha"));
    let result = success(fleet.run(&["-alpha", "--", "printf", "also selected"]));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("alpha"));
}

#[test]
fn prefix_streams_concurrent_results_and_stderr() {
    let fleet = Fleet::new();
    let result = success(
        fleet
            .command()
            .args([
                "@remote",
                "--prefix",
                "--",
                "sh",
                "-c",
                r#"touch "$1/$XON_TEST_HOST"
for i in 1 2 3 4 5 6 7 8 9 10; do
    [ -e "$1/alpha" ] && [ -e "$1/beta" ] && break
    sleep .1
done
[ -e "$1/alpha" ] && [ -e "$1/beta" ] || exit 90
echo ready; echo diagnostic >&2
"#,
                "xon-test",
            ])
            .arg(fleet.path())
            .output()
            .unwrap(),
    );
    let text = String::from_utf8_lossy(&result.stdout);
    for host in ["alpha", "beta"] {
        assert!(text.contains(&format!("[{host}] ready")), "{text}");
        assert!(
            text.contains(&format!("[{host} stderr] diagnostic")),
            "{text}"
        );
    }
}

#[test]
fn ssh_argv_is_literal_and_preserves_bytes() {
    let fleet = Fleet::new();
    let bytes = OsString::from_vec(b"quote' ; $(touch unwanted) \njunk\xff".to_vec());
    let result = success(
        fleet
            .command()
            .args(["alpha", "--", "printf", "%s"])
            .arg(&bytes)
            .output()
            .unwrap(),
    );
    let mut expected = b"== alpha ==\n".to_vec();
    expected.extend_from_slice(bytes.as_encoded_bytes());
    expected.push(b'\n');
    assert_eq!(result.stdout, expected);
    assert!(!fleet.path().join("unwanted").exists());
}

#[test]
fn json_carries_bytes_streams_and_per_host_status() {
    let fleet = Fleet::new();
    let result = fleet.run(&[
        "--progress=json",
        "all",
        "--",
        "sh",
        "-c",
        "printf '\\377'; printf 'warning\\n' >&2; [ \"$XON_TEST_HOST\" != alpha ]",
    ]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    let text = String::from_utf8(result.stdout).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[0]["type"], "start");
    assert!(
        rows.iter().any(|row| row["host"] == "alpha"
            && row["state"] == "finished"
            && row["exit_code"] == 1)
    );
    assert!(rows.iter().any(|row| row["host"] == "beta"
        && row["stream"] == "stdout"
        && row["data_base64"] == "/w=="));
    assert!(
        rows.iter()
            .any(|row| row["stream"] == "stderr" && row["data"] == "warning\n")
    );
    assert_eq!(rows.last().unwrap()["exit_code"], 1);
}

#[test]
fn check_uses_fingerprints_and_reports_missing_versions() {
    let fleet = Fleet::new();
    let tool = fleet.path().join("check tool");
    executable(
        &tool,
        "#!/bin/sh\n[ \"$1\" = '-version' ] || exit 7\nprintf '\\ncheck-tool 2 (%s)\\n' \"$XON_TEST_HOST\" >&2\n",
    );
    let test = fleet
        .command()
        .args(["all", "--check"])
        .arg(&tool)
        .arg("missing-xon-test-program")
        .output()
        .unwrap();
    assert_eq!(test.status.code(), Some(1), "{test:?}");
    let text = String::from_utf8(test.stdout).unwrap();
    for host in ["local", "alpha", "beta"] {
        assert!(text.contains(&format!("check-tool 2 ({host})")), "{text}");
    }
    assert!(text.contains("compared with local"), "{text}");
    assert!(text.contains("missing-xon-test-program"), "{text}");
    let result = success(
        fleet
            .command()
            .args(["@remote", "--check"])
            .arg(&tool)
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("fingerprint"));
}

#[test]
fn local_stage_copies_files_by_basename_and_removes_scratch_on_failure() {
    let fleet = Fleet::new();
    fs::create_dir(fleet.path().join("source")).unwrap();
    let script = fleet.path().join("source/task script");
    executable(&script, "#!/bin/sh\npwd > \"$1\"; cat 'payload'; exit 9\n");
    fs::write(fleet.path().join("source/payload"), b"staged input").unwrap();
    let marker = fleet.path().join("location");
    let result = fleet
        .command()
        .args([
            "local",
            "--put",
            "source/task script",
            "--put",
            "source/payload",
            "--",
            "./task script",
        ])
        .arg(&marker)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(9), "{result:?}");
    assert!(result.stdout.ends_with(b"staged input\n"), "{result:?}");
    let location = fs::read_to_string(marker).unwrap();
    assert!(
        !Path::new(location.trim_end()).exists(),
        "scratch directory survived {location:?}"
    );
}

#[test]
fn dry_run_neither_executes_nor_connects() {
    let fleet = Fleet::new();
    fs::remove_file(&fleet.ssh).unwrap();
    let result = success(fleet.run(&[
        "--dry-run",
        "@remote",
        "--put",
        "not-yet-created",
        "--",
        "touch",
        "must-not-exist",
    ]));
    assert!(String::from_utf8_lossy(&result.stdout).contains("alpha"));
    assert!(!fleet.path().join("must-not-exist").exists());
    assert!(!fleet.path().join("xcalibur-ssh").exists());
}

#[test]
fn interrupting_the_invocation_removes_local_scratch() {
    let fleet = Fleet::new();
    let script = fleet.path().join("run");
    executable(&script, "#!/bin/sh\npwd > \"$1\"; exec sleep 30\n");
    let marker = fleet.path().join("location");
    let mut child = fleet
        .command()
        .args(["local", "--put", "run", "--prefix", "--", "./run"])
        .arg(&marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let location = loop {
        if let Ok(location) = fs::read_to_string(&marker)
            && location.ends_with('\n')
        {
            break location;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("command did not start");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // SAFETY: the process belongs to this test and has not been reaped.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    assert_eq!(child.wait().unwrap().code(), Some(20));
    assert!(!Path::new(location.trim_end()).exists());
}

#[test]
fn invalid_selector_returns_usage_status() {
    let fleet = Fleet::new();
    let output = fleet.run(&["--progress=json", "no-such-host", "--", "false"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[1]["type"], "error");
    assert_eq!(rows.last().unwrap()["exit_code"], 2);
}

#[test]
fn interrupt_closes_the_ssh_control_stream_and_stops_the_remote_command() {
    let fleet = Fleet::new();
    let marker = fleet.path().join("remote-pid");
    let mut child = fleet
        .command()
        .args([
            "alpha",
            "--",
            "sh",
            "-c",
            "echo $$ > \"$1\"; exec sleep 30",
            "xon-test",
        ])
        .arg(&marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let remote_pid = loop {
        if let Ok(mark) = fs::read_to_string(&marker)
            && mark.ends_with('\n')
        {
            break mark.trim_end().parse::<i32>().unwrap();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("remote command did not start");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // SAFETY: both process IDs belong to this fixture.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let status = child.wait().unwrap();
    let alive = unsafe { libc::kill(remote_pid, 0) == 0 };
    if alive {
        unsafe { libc::kill(remote_pid, libc::SIGKILL) };
    }
    assert_eq!(status.code(), Some(20));
    assert!(!alive, "remote command survived the interrupt");
}

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = Command::new(XON).arg("--help-llm").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xon: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
