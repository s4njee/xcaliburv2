//! `--list-only` and the one-path form: the same lines whether the sources are here or on
//! a server (xs-rs, or the C++ xs when XS_BIN is set), and nothing is ever written.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn fixture() -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-rs-listing-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/file"), b"hello").unwrap();
    fs::write(root.join("src/sub/deep"), vec![b'x'; 1_234_567]).unwrap();
    std::os::unix::fs::symlink("file", root.join("src/link")).unwrap();
    let when = fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000));
    for path in ["src/file", "src/sub/deep"] {
        fs::File::options().write(true).open(root.join(path)).unwrap().set_times(when).unwrap();
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o644)).unwrap();
    }
    for path in ["src/sub", "src"] {
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755)).unwrap();
        fs::File::open(root.join(path)).unwrap().set_times(when).unwrap();
    }
    root
}

/// List `paths` (under `root`), remotely through `server` when given.
fn list(root: &Path, args: &[&str], paths: &[&str], server: Option<&Path>) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").env("TZ", "UTC").args(args);
    if let Some(server) = server {
        command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
    }
    for path in paths {
        let full = root.join(path).display().to_string();
        let full = if path.ends_with('/') { format!("{full}/") } else { full };
        command.arg(if server.is_some() { format!("fake:{full}") } else { full });
    }
    command.output().unwrap()
}

fn servers() -> Vec<Option<PathBuf>> {
    let mut servers = vec![None, Some(xs_rs())];
    servers.extend(std::env::var_os("XS_BIN").map(|path| Some(PathBuf::from(path))));
    servers
}

/// The listed lines; a directory's size depends on the file system, so directories are
/// compared by name only.
fn lines(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| if line.starts_with('d') { format!("d {}", line.rsplit(' ').next().unwrap()) } else { line.to_string() })
        .collect()
}

#[test]
fn listings_read_alike_here_and_remotely() {
    let root = fixture();
    for server in servers() {
        let label = format!("{server:?}");
        let output = list(&root, &["-r"], &["src/"], server.as_deref());
        assert!(output.status.success(), "{label}: {}", String::from_utf8_lossy(&output.stderr));
        let mut text = lines(&output);
        // The link's own time is whenever the fixture made it.
        assert!(text[2].starts_with("lrwxrwxrwx              4 ") && text[2].ends_with(" link"), "{label}: {text:?}");
        text[2] = "link".into();
        assert_eq!(
            text,
            [
                "d .",
                "-rw-r--r--              5 2020/09/13 12:26:40 file",
                "link",
                "d sub",
                "-rw-r--r--      1,234,567 2020/09/13 12:26:40 sub/deep",
            ],
            "{label}"
        );

        // Without -r a directory is listed, not entered; -l adds a link's target; this
        // side's --chmod shows; -q prints nothing.
        let output = list(&root, &["-l", "--chmod=F600"], &["src/"], server.as_deref());
        let text = lines(&output);
        assert_eq!(text.len(), 4, "{label}: {text:?}");
        assert!(text[1].starts_with("-rw------- ") && text[2].ends_with("link -> file"), "{label}: {text:?}");
        assert!(list(&root, &["-rq"], &["src/"], server.as_deref()).stdout.is_empty(), "{label}");
        let output = list(&root, &["--no-h", "--list-only"], &["src/sub/deep", "dst"], server.as_deref());
        assert_eq!(lines(&output), ["-rw-r--r--     1234567 2020/09/13 12:26:40 deep"], "{label}");
        assert!(!root.join("dst").exists(), "{label}");

        let output = list(&root, &[], &["missing"], server.as_deref());
        assert_eq!(output.status.code(), Some(23), "{label}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("No such file or directory"), "{label}");
    }
    let _ = fs::remove_dir_all(&root);
}
