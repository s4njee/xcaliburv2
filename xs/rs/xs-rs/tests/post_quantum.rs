//! `--require-pq`: ssh is told to accept only post-quantum key exchanges (`-o KexAlgorithms=`
//! with those its `ssh -Q kex` lists), xs-helper gets XS_HELPER_REQUIRE_PQ, and anything else is
//! refused rather than run without the requirement.
//!
//! The "ssh" here is a script named ssh: it answers `-Q kex` from $FAKE_KEX, writes the rest of
//! its arguments to a log, and hands them to tests/fakessh.sh.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

struct Lab {
    root: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-rs-pq-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(root.join("src/d")).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("src/d/file"), "contents").unwrap();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = -Q ]; then printf '%s\\n' $FAKE_KEX; exit 0; fi\necho \"$@\" >> '{}'\nexec '{}' \"$@\"\n",
            root.join("ssh.log").display(),
            fakessh().display()
        );
        for name in ["ssh", "other-shell"] {
            let path = root.join("bin").join(name);
            fs::write(&path, &script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Lab { root }
    }

    fn command(&self, rsh: &str, kex: &str) -> Command {
        let mut command = Command::new(xs_rs());
        command
            .arg("-e")
            .arg(self.root.join("bin").join(rsh))
            .env("XSYNC_CONFIG", "")
            .env("FAKE_KEX", kex)
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("XSYNC_REQUIRE_PQ")
            .stdin(Stdio::null());
        command
    }

    fn push(&self, rsh: &str, kex: &str, extra: &[&str]) -> Output {
        self.command(rsh, kex)
            .args(["-a", "--require-pq"])
            .args(extra)
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(format!("{}/", self.root.join("src").display()))
            .arg(format!("fake:{}/", self.root.join("dst").display()))
            .output()
            .unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("ssh.log")).unwrap_or_default()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const OPENSSH_10: &str = "curve25519-sha256 mlkem768x25519-sha256 sntrup761x25519-sha512 sntrup761x25519-sha512@openssh.com";

#[test]
fn ssh_is_told_to_use_only_post_quantum_key_exchanges() {
    let lab = Lab::new("ssh");
    let output = lab.push("ssh", OPENSSH_10, &[]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        lab.log()
            .contains("-S none -o KexAlgorithms=mlkem768x25519-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com fake"),
        "{}",
        lab.log()
    );
    assert_eq!(fs::read(lab.root.join("dst/d/file")).unwrap(), b"contents");
}

#[test]
fn an_older_ssh_gets_the_exchange_it_has() {
    let lab = Lab::new("ssh9");
    let output = lab.push("ssh", "curve25519-sha256 sntrup761x25519-sha512@openssh.com", &[]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(lab.log().contains("-o KexAlgorithms=sntrup761x25519-sha512@openssh.com fake"), "{}", lab.log());
}

#[test]
fn an_ssh_without_post_quantum_exchanges_is_refused() {
    let lab = Lab::new("old");
    let output = lab.push("ssh", "curve25519-sha256 diffie-hellman-group14-sha256", &[]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no post-quantum key exchange"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(lab.log().is_empty(), "ssh ran: {}", lab.log());
    assert!(!lab.root.join("dst").exists());
}

#[test]
fn personal_pq_rules_match_each_host_after_explicit_overrides() {
    let lab = Lab::new("pq-defaults");
    let config = lab.root.join("config");
    fs::write(&config, "# personal defaults\n--jobs=2\n--require-pq-for protected transitional\n--no-require-pq-for transitional\n").unwrap();
    let push = |host: &str, flag: Option<&str>, value: Option<&str>| {
        let mut command = lab.command("ssh", "curve25519-sha256");
        command
            .args(["-a", "--no-fallback"])
            .args(flag)
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(format!("{}/", lab.root.join("src").display()))
            .arg(format!("{host}:{}/", lab.root.join("dst").display()))
            .env("XSYNC_CONFIG", &config);
        if let Some(value) = value {
            command.env("XSYNC_REQUIRE_PQ", value);
        }
        command.output().unwrap()
    };

    let blocked = push("user@PROTECTED", None, None);
    assert_eq!(blocked.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("no post-quantum key exchange"));
    assert!(lab.log().is_empty());

    for result in [
        push("other", None, None),
        push("transitional", None, None),
        push("protected", None, Some("0")),
        push("protected", Some("--no-require-pq"), Some("1")),
    ] {
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    }

    let previous_log = lab.log();
    let install = lab.command("ssh", "curve25519-sha256")
        .args(["--install", "protected"])
        .env("XSYNC_CONFIG", &config)
        .output()
        .unwrap();
    assert!(!install.status.success());
    assert!(String::from_utf8_lossy(&install.stderr).contains("no post-quantum key exchange"));
    assert_eq!(lab.log(), previous_log, "the install opened a shell before checking its policy");
}

#[test]
fn remote_to_remote_copies_enforce_the_policy_only_on_matching_hosts() {
    let lab = Lab::new("pq-relay");
    let config = lab.root.join("config");
    fs::write(&config, "--require-pq-for source\n").unwrap();
    let result = lab.command("ssh", OPENSSH_10)
        .arg("-a")
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .arg(format!("source:{}/", lab.root.join("src").display()))
        .arg(format!("destination:{}/", lab.root.join("dst").display()))
        .env("XSYNC_CONFIG", &config)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read(lab.root.join("dst/d/file")).unwrap(), b"contents");
    let log = lab.log();
    for host in ["source", "destination"] {
        let command = log.lines().find(|line| line.contains(&format!("{host} ")) && line.ends_with("--server"));
        assert_eq!(command.is_some_and(|line| line.contains("-S none -o KexAlgorithms=")), host == "source", "{log}");
        assert!(command.is_some(), "{log}");
    }
}

#[test]
fn a_remote_shell_that_cannot_be_told_is_refused() {
    let lab = Lab::new("other");
    let output = lab.push("other-shell", OPENSSH_10, &[]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("works with ssh and xs-helper"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(lab.log().is_empty(), "the shell ran: {}", lab.log());
}

#[test]
fn xs_helper_is_asked_to_require_it_for_iroh_addresses() {
    let lab = Lab::new("iroh");
    let helper = lab.root.join("bin/xs-helper");
    let seen = lab.root.join("seen");
    fs::write(
        &helper,
        format!(
            "#!/bin/sh\nif [ \"$1\" = supports-require-pq ]; then echo X25519MLKEM768; exit; fi\n\
             echo \"$XS_HELPER_REQUIRE_PQ\" > '{}'\nexit 1\n",
            seen.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let id = "a".repeat(64);
    let _ = Command::new(xs_rs())
        .args(["-a", "--require-pq"])
        .arg(format!("{}/", lab.root.join("src").display()))
        .arg(format!("iroh:{id}/{}/", lab.root.join("dst").display()))
        .env("XSYNC_CONFIG", "")
        .env("XS_HELPER", &helper)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(fs::read_to_string(&seen).unwrap().trim(), "1");
}

#[test]
fn an_old_helper_never_starts_a_required_pq_transfer() {
    let lab = Lab::new("old-helper");
    let helper = lab.root.join("bin/xs-helper");
    let seen = lab.root.join("connected");
    fs::write(
        &helper,
        format!("#!/bin/sh\ncase $1 in connect) touch '{}' ;; *) exit 2 ;; esac\n", seen.display()),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let id = "a".repeat(64);
    let output = Command::new(xs_rs())
        .args(["-a", "--require-pq"])
        .arg(format!("{}/", lab.root.join("src").display()))
        .arg(format!("iroh:{id}/{}/", lab.root.join("dst").display()))
        .env("XSYNC_CONFIG", "")
        .env("XS_HELPER", &helper)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("update the local helper"));
    assert!(!seen.exists());
}
