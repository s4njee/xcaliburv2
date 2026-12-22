//! Reaching a remote: the lookup that finds the remote program, the rsync fallback when
//! there is none, and `--install`. Each "remote" is this machine through fakessh, with its
//! own HOME and a PATH holding only the tools the test allows.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn which(tool: &str) -> Option<PathBuf> {
    let output = Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().ok()?;
    output.status.success().then(|| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
}

struct Host {
    root: PathBuf,
}

impl Host {
    /// A HOME, a PATH of `tools`, and a source tree.
    fn new(tag: &str, tools: &[&str]) -> Host {
        let mut root = std::env::temp_dir();
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        root.push(format!("xs-rs-reach-{tag}-{}-{nanos}", std::process::id()));
        for dir in ["home", "bin", "src/sub"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("src/a"), b"a").unwrap();
        fs::write(root.join("src/sub/b"), b"b").unwrap();
        let host = Host { root };
        for tool in ["sh", "cat", "head", "mkdir", "mktemp", "chmod", "mv", "rm", "uname", "env"].iter().chain(tools) {
            if let Some(path) = which(tool) {
                host.add_tool(tool, &path);
            }
        }
        host
    }

    fn add_tool(&self, name: &str, path: &Path) {
        let _ = fs::remove_file(self.root.join("bin").join(name));
        symlink(path, self.root.join("bin").join(name)).unwrap();
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn run(&self, args: &[String], env: &[(&str, String)]) -> Output {
        let mut command = Command::new(xs_rs());
        command.env_clear().env("HOME", self.path("home")).env("PATH", self.path("bin")).env("XSYNC_CONFIG", "");
        for (key, value) in env {
            command.env(key, value);
        }
        command.args(args).arg("-e").arg(fakessh()).output().unwrap()
    }

    fn push(&self, dest: &str, extra: &[&str], env: &[(&str, String)]) -> Output {
        let mut args: Vec<String> = vec!["-a".into()];
        args.extend(extra.iter().map(|arg| arg.to_string()));
        args.push(format!("{}/", self.path("src").display()));
        args.push(format!("fake:{}/", self.path(dest).display()));
        self.run(&args, env)
    }

    fn copied(&self, dest: &str) -> bool {
        fs::read(self.path(dest).join("sub/b")).is_ok_and(|bytes| bytes == b"b")
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[test]
fn receiver_sandbox_confines_the_filesystem_copy() {
    let host = Host::new("sandbox", &[]);
    let root = host.path("confined");
    fs::create_dir(&root).unwrap();
    fs::create_dir(host.path("outside")).unwrap();
    symlink(host.path("outside"), root.join("absolute-alias")).unwrap();
    symlink("../outside", root.join("relative-alias")).unwrap();
    let command = format!("--rsync-path='{}' --receiver-sandbox='{}'", xs_rs().display(), root.display());
    let options = [command.as_str(), "--no-fallback", "--fsync", "-j3"];
    let blocked = host.push("outside/direct", &options, &[]);
    assert_eq!(blocked.status.code(), Some(4), "{}", stderr(&blocked));
    assert!(stderr(&blocked).contains("destination is outside the receiver sandbox"));

    let copied = host.push("confined/destination", &options, &[]);
    let error = stderr(&copied);
    if error.contains("creating a user namespace: Operation not permitted")
        // Ubuntu 24.04's AppArmor lets one be made, and nothing be done in it.
        || error.contains("mapping the sandbox uid: Operation not permitted")
        || error.contains("preparing the Landlock ruleset: Function not implemented")
        || error.contains("preparing the Landlock ruleset: Operation not supported")
        || error.contains("receiver sandbox requires Landlock ABI 3")
    {
        assert_eq!(copied.status.code(), Some(4), "{error}");
        assert!(!host.path("confined/destination").exists(), "{error}");
        return;
    }
    assert!(copied.status.success() && host.copied("confined/destination"), "{error}");
    for path in ["confined/absolute-alias/redirected", "confined/relative-alias/redirected"] {
        let output = host.push(path, &options, &[]);
        assert!(!output.status.success(), "{}", stderr(&output));
    }
    assert!(fs::read_dir(host.path("outside")).unwrap().next().is_none());

    let source = root.join("tree");
    let backup = source.join("backup");
    fs::create_dir_all(&backup).unwrap();
    fs::write(source.join("file"), b"new").unwrap();
    fs::write(backup.join("kept"), b"old").unwrap();
    let output = host.run(
        &["-a".into(), command, "--no-fallback".into(), format!("{}/", source.display()), format!("fake:{}/", backup.display())],
        &[],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fs::read(backup.join("file")).unwrap(), b"new");
    assert_eq!(fs::read(backup.join("kept")).unwrap(), b"old");
    assert!(!backup.join("backup").exists());
}

#[test]
fn the_remote_program_is_found_in_lookup_order() {
    let host = Host::new("lookup", &[]);
    // Nothing installed, and no fallback: 127 and how to install.
    let output = host.push("none", &["--no-fallback"], &[]);
    assert_eq!(output.status.code(), Some(127), "{}", stderr(&output));
    assert!(stderr(&output).contains("xs-rs is not installed on fake (install it with: xs-rs --install fake)"));
    // ~/.local/bin/xs-rs, where --install puts it.
    fs::create_dir_all(host.path("home/.local/bin")).unwrap();
    symlink(xs_rs(), host.path("home/.local/bin/xs-rs")).unwrap();
    let output = host.push("local-bin", &["--no-fallback"], &[]);
    assert!(output.status.success() && host.copied("local-bin"), "{}", stderr(&output));
    fs::remove_file(host.path("home/.local/bin/xs-rs")).unwrap();
    // $XSYNC_REMOTE_PATH, with ~/ expanded on the remote.
    fs::create_dir_all(host.path("home/opt")).unwrap();
    symlink(xs_rs(), host.path("home/opt/xsr")).unwrap();
    let output = host.push("override", &["--no-fallback"], &[("XSYNC_REMOTE_PATH", "~/opt/xsr".into())]);
    assert!(output.status.success() && host.copied("override"), "{}", stderr(&output));
    // xs-rs on the remote PATH comes first: a broken one there proves it is chosen.
    fs::write(host.path("bin/xs-rs"), "#!/bin/sh\necho 'the PATH copy ran' >&2\nexit 9\n").unwrap();
    Command::new("chmod").arg("755").arg(host.path("bin/xs-rs")).status().unwrap();
    let output = host.push("path", &["--no-fallback"], &[("XSYNC_REMOTE_PATH", "~/opt/xsr".into())]);
    assert!(stderr(&output).contains("the PATH copy ran"), "{}", stderr(&output));
}

#[test]
fn a_cpp_xs_is_used_when_there_is_no_xs_rs() {
    let Some(cpp) = std::env::var_os("XS_BIN") else { return };
    let host = Host::new("cpp", &[]);
    host.add_tool("xs", Path::new(&cpp));
    let output = host.push("dest", &["--no-fallback"], &[]);
    assert!(output.status.success() && host.copied("dest"), "{}", stderr(&output));
}

#[test]
fn without_a_remote_program_the_transfer_falls_back_to_rsync() {
    if which("rsync").is_none() {
        return;
    }
    let host = Host::new("fallback", &["rsync"]);
    let output = host.push("dest", &["-j2", "--no-clone"], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("xs-rs: falling back to rsync: xs-rs is not installed on fake"));
    assert!(host.copied("dest"));
    // XSYNC_FALLBACK=0, and an explicit --rsync-path, keep it strict.
    let output = host.push("strict", &[], &[("XSYNC_FALLBACK", "0".into())]);
    assert_eq!(output.status.code(), Some(127));
    let output = host.push("named", &["--rsync-path=/no/such/xs-rs"], &[]);
    assert_eq!(output.status.code(), Some(127));
    assert!(stderr(&output).contains("the remote program /no/such/xs-rs was not found on fake"));
    assert!(!host.path("strict").exists() && !host.path("named").exists());
}

#[test]
fn install_puts_a_local_release_at_local_bin_and_respects_newer_versions() {
    let host = Host::new("install", &[]);
    let asset = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "xs-rs-linux-amd64",
        ("linux", "aarch64") => "xs-rs-linux-arm64",
        _ => return,
    };
    let releases = host.path("releases");
    fs::create_dir_all(&releases).unwrap();
    fs::copy(xs_rs(), releases.join(asset)).unwrap();
    let directory = [("XSYNC_RELEASE_DIR", releases.display().to_string())];
    let install = |extra: &[&str]| {
        let mut args = vec!["--install".to_string(), "fake".to_string()];
        args.extend(extra.iter().map(|arg| arg.to_string()));
        host.run(&args, &directory)
    };
    let output = install(&[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let target = host.path("home/.local/bin/xs-rs");
    let version = Command::new(&target).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&version.stdout).starts_with(&format!("xs-rs {} ", env!("CARGO_PKG_VERSION"))));
    let output = host.push("after", &["--no-fallback"], &[]);
    assert!(output.status.success() && host.copied("after"), "{}", stderr(&output));

    // A newer version stays without --force.
    // By rename: the server of the last transfer may still be running from the old file.
    let newer = host.path("home/.local/bin/newer");
    fs::write(&newer, "#!/bin/sh\necho 'xs-rs 99.0.0 (protocol 4, git x)'\n").unwrap();
    Command::new("chmod").arg("755").arg(&newer).status().unwrap();
    fs::rename(&newer, &target).unwrap();
    let output = install(&[]);
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    assert!(fs::read_to_string(&target).unwrap().contains("99.0.0"));
    assert!(install(&["--force"]).status.success());
    assert!(!fs::read_to_string(&target).unwrap_or_default().contains("99.0.0"));

    // A binary that does not run there leaves the installed one alone, and no temp file.
    fs::write(releases.join(asset), b"not a program").unwrap();
    let before = fs::read(&target).unwrap();
    let output = install(&["--force"]);
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    assert!(stderr(&output).contains("does not run on this host"));
    assert_eq!(fs::read(&target).unwrap(), before);

    // A version string is insufficient when the staged program fails.
    fs::write(
        releases.join(asset),
        format!("#!/bin/sh\necho 'xs-rs {} (protocol 4, git x)'\nexit 1\n", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let output = install(&["--force"]);
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    assert!(stderr(&output).contains("does not run on this host"));
    assert_eq!(fs::read(&target).unwrap(), before);
    let names: Vec<_> = fs::read_dir(host.path("home/.local/bin")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names, ["xs-rs"]);
}

#[test]
fn an_unsigned_file_mirror_fails_even_with_the_explicit_opt_in() {
    if which("curl").is_none() {
        return;
    }
    let host = Host::new("unsigned-mirror", &["curl"]);
    let mirror = host.path("mirror");
    fs::create_dir_all(&mirror).unwrap();
    fs::write(mirror.join("SHA256SUMS"), b"# xs-rs release 0.1.0\n").unwrap();
    let env = [("XSYNC_RELEASE_URL", format!("file://{}", mirror.display()))];
    let mut args = vec!["--install".into(), "fake".into()];
    let output = host.run(&args, &env);
    assert_eq!(output.status.code(), Some(11), "{}", stderr(&output));
    assert!(stderr(&output).contains("--insecure-mirror"), "{}", stderr(&output));
    args.extend(["--insecure-mirror".into(), "--force".into()]);
    let output = host.run(&args, &env);
    assert_eq!(output.status.code(), Some(11), "{}", stderr(&output));
    let error = stderr(&output);
    assert!(error.contains("no trusted release public keys") || error.contains("SHA256SUMS.ed25519.sig"), "{error}");
    assert!(!host.path("home/.local/bin/xs-rs").exists());
}
