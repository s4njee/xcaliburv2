//! Reaching ssh workers (plan.md E4.2) and putting the coordinator's own xdis build on them
//! (E11.1).
//!
//! Every ssh connection to a worker host (the probe, the deploy, the worker channel and each xs-rs
//! transfer) goes through the suite's `x_hosts::ssh`: `ssh -F <private config>` with `BatchMode`,
//! strict host key checking, keepalives and one control master per host, shared with every other
//! xcalibur tool that reaches it. A master left behind by a killed coordinator exits a minute
//! after its last use. hosts.toml's `ssh_options`, then `~/.ssh/config` (`HostName`, `User`,
//! keys), still apply, after these.
//!
//! Deploying: the worker runs `<scratch>/bin/xdis-<version>-<hash>`, never an `xdis` from `PATH`
//! (which may be another build, or an unrelated program of the same name). A worker with the coordinator's OS and CPU gets
//! the coordinator's own executable, hashed by content; build the coordinator for
//! `x86_64-unknown-linux-musl` so the copy runs whatever the worker's glibc. Any other macOS
//! worker gets the source tree, hashed by content, and builds it with its own cargo.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use xdis_jobs::process::{self, ToolError};
use xdis_jobs::CancelToken;
use xdis_transport::{Outcome, XsRsTransport};

/// The ssh client: `$XCAL_XDIS_SSH` (tests use a stand-in), otherwise the suite's (`$XCAL_SSH`, or
/// `ssh` from `PATH`).
pub fn ssh_program() -> PathBuf {
    crate::cli::env_var("ssh")
        .map(PathBuf::from)
        .unwrap_or_else(x_hosts::ssh::program)
}

pub use x_hosts::ssh::sh_quote;

/// A path for the worker's shell: `~/x` becomes `"$HOME"/'x'`, anything else is quoted.
pub fn sh_path(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", sh_quote(rest)),
        None => sh_quote(path),
    }
}

/// One ssh worker host: the suite's [`x_hosts::ssh::Ssh`], run under xdis's cancellation.
#[derive(Debug, Clone)]
pub struct Ssh(x_hosts::ssh::Ssh);

impl std::ops::Deref for Ssh {
    type Target = x_hosts::ssh::Ssh;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Ssh {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Ssh {
    /// Writes the private config for worker `name` into `dir`.
    pub fn new(dir: &Path, name: &str, host: &str) -> io::Result<Ssh> {
        x_hosts::ssh::Ssh::with_program(ssh_program(), dir, name, host).map(Ssh)
    }

    /// Runs `script` and returns its stdout.
    pub fn run(&self, script: &str, cancel: &CancelToken) -> Result<String, String> {
        match process::run(&mut self.command(script), cancel) {
            Ok(out) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            Err(ToolError::Cancelled) => Err("cancelled".into()),
            Err(e) => Err(format!("ssh {}: {}", self.host, e.to_string().trim())),
        }
    }
}

/// `uname -sm` as this host would print it.
pub fn local_uname() -> String {
    let os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        other => other,
    };
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "arm64",
        (_, arch) => arch,
    };
    format!("{os} {arch}")
}

/// Where the worker's xdis is, once deployed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    /// The worker's scratch root, absolute.
    pub scratch: String,
    /// The worker's xdis executable, absolute.
    pub exe: String,
    /// True if this call copied or built it.
    pub installed: bool,
}

/// What to deploy, decided on the coordinator.
pub struct DeploySource {
    /// The executable to copy to workers like this host.
    pub exe: PathBuf,
    /// The source tree for other macOS workers: `$XCAL_XDIS_SOURCE_DIR`, or the tree this build came
    /// from if it is still there.
    pub source_dir: Option<PathBuf>,
    /// Copies and build trees are prepared here.
    pub cache: PathBuf,
}

impl DeploySource {
    pub fn from_env(cache: PathBuf) -> io::Result<DeploySource> {
        let source_dir = crate::cli::env_var("source_dir")
            .map(PathBuf::from)
            .or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .canonicalize()
                    .ok()
                    .filter(|d| d.join("Cargo.lock").is_file())
            });
        Ok(DeploySource {
            exe: crate::paths::xdis_executable()?,
            source_dir,
            cache,
        })
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Makes sure the worker host has this coordinator's xdis, and returns where it is (E11.1).
/// `scratch` is the configured scratch root, which may start with `~/`.
/// The command that starts a worker session deployed with [`deploy`].
pub fn worker_script(
    deployed: &Deployed,
    slots: Option<usize>,
    remote_xs_rs: &str,
    extra: &[String],
) -> String {
    let mut script = format!(
        "exec {} worker --stdio --scratch {}",
        sh_quote(&deployed.exe),
        sh_quote(&deployed.scratch)
    );
    if let Some(n) = slots {
        script.push_str(&format!(" --slots {n}"));
    }
    script.push_str(&format!(" --xs-rs {}", sh_path(remote_xs_rs)));
    for arg in extra {
        script.push(' ');
        script.push_str(&sh_quote(arg));
    }
    script
}

pub fn deploy(
    ssh: &Ssh,
    xs: &XsRsTransport,
    scratch: &str,
    from: &DeploySource,
    cancel: &CancelToken,
) -> Result<Deployed, String> {
    let probe = format!(
        "s={}; mkdir -p \"$s/bin\" && cd \"$s\" && uname -sm && pwd -P && ls bin",
        sh_path(scratch)
    );
    let out = ssh.run(&probe, cancel)?;
    let mut lines = out.lines();
    let (Some(uname), Some(abs)) = (lines.next(), lines.next()) else {
        return Err(format!("unexpected answer from {}: {out:?}", ssh.host));
    };
    let abs = abs.to_string();
    let present: Vec<&str> = lines.collect();
    let force_source = crate::cli::env_string("deploy").is_some_and(|v| v == "source");
    let bin = format!("{abs}/bin");
    if uname == local_uname() && !force_source {
        let (_, hash) =
            xdis_zip::hash_file(&from.exe).map_err(|e| format!("hash {}: {e}", from.exe.display()))?;
        let name = format!("xdis-{VERSION}-{}", &hash[..12]);
        let exe = format!("{bin}/{name}");
        if present.contains(&name.as_str()) {
            return Ok(Deployed {
                scratch: abs,
                exe,
                installed: false,
            });
        }
        let dir = from.cache.join("bin");
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let copy = dir.join(&name);
        if !copy.is_file() {
            let tmp = dir.join(format!(".{name}.{}", std::process::id()));
            // A hard link costs nothing; another filesystem needs a copy.
            fs::hard_link(&from.exe, &tmp)
                .or_else(|_| fs::copy(&from.exe, &tmp).map(drop))
                .and_then(|()| fs::rename(&tmp, &copy))
                .map_err(|e| format!("copy {}: {e}", from.exe.display()))?;
        }
        transfer(xs.send_files(&dir, &[PathBuf::from(&name)], &format!("{bin}/.upload")))?;
        let install = format!(
            "cd {} && chmod 755 .upload/{n} && mv -f .upload/{n} {n} && {{ rmdir .upload 2>/dev/null || true; }} && \
             ./{n} --version",
            sh_quote(&bin),
            n = sh_quote(&name)
        );
        check_version(&ssh.run(&install, cancel)?)?;
        return Ok(Deployed {
            scratch: abs,
            exe,
            installed: true,
        });
    }
    if !uname.starts_with("Darwin") && !force_source {
        return Err(format!(
            "{} runs {uname}: xdis can deploy itself only to hosts like this one ({}) or to macOS",
            ssh.host,
            local_uname()
        ));
    }
    let Some(source_dir) = &from.source_dir else {
        return Err(format!(
            "{} runs {uname}, which needs xdis built there from source: set XCAL_XDIS_SOURCE_DIR to the xdis \
             source tree",
            ssh.host
        ));
    };
    let files = source_files(source_dir).map_err(|e| format!("list {}: {e}", source_dir.display()))?;
    let hash = tree_hash(source_dir, &files).map_err(|e| format!("hash {}: {e}", source_dir.display()))?;
    let name = format!("xdis-{VERSION}-src{}", &hash[..12]);
    let exe = format!("{bin}/{name}");
    if present.contains(&name.as_str()) {
        return Ok(Deployed {
            scratch: abs,
            exe,
            installed: false,
        });
    }
    let tree = format!("{abs}/src/{}", &hash[..12]);
    transfer(xs.send_files(source_dir, &files, &tree))?;
    let build = format!(
        "cd {tree} && c=cargo && if [ -x \"$HOME/.cargo/bin/cargo\" ]; then c=\"$HOME/.cargo/bin/cargo\"; fi && \
         XDIS_GIT_REV={rev} CARGO_TARGET_DIR={target} \"$c\" build --release --locked -p xdis --bin xdis >&2 && \
         cp {target}/release/xdis {bin}/.upload-{n} && mv -f {bin}/.upload-{n} {bin}/{n} && \
         rm -rf {tree} && {bin}/{n} --version",
        tree = sh_quote(&tree),
        rev = sh_quote(env!("XDIS_GIT_REV")),
        target = sh_quote(&format!("{abs}/src/target")),
        bin = sh_quote(&bin),
        n = sh_quote(&name),
    );
    check_version(&ssh.run(&build, cancel)?)?;
    Ok(Deployed {
        scratch: abs,
        exe,
        installed: true,
    })
}

fn transfer(outcome: Outcome) -> Result<(), String> {
    match outcome {
        Outcome::Success => Ok(()),
        Outcome::Cancelled => Err("cancelled".into()),
        Outcome::Failed(e) | Outcome::Unknown(e) => Err(format!("copy xdis to the worker: {e}")),
    }
}

fn check_version(out: &str) -> Result<(), String> {
    let expected = format!("xdis {VERSION}");
    if out.lines().any(|l| l.trim() == expected) {
        Ok(())
    } else {
        Err(format!(
            "the deployed xdis answered {:?}, not {expected:?}",
            out.trim()
        ))
    }
}

/// The files of the source tree that a build needs: everything except `target` and hidden
/// entries, relative to `root`, sorted.
pub fn source_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(root.join(rel))? {
            let entry = entry?;
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s.starts_with('.') || name_s == "target" {
                continue;
            }
            let path = rel.join(&name);
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out)?;
    out.sort();
    Ok(out)
}

/// A content hash of `files` under `root`: names and bytes.
fn tree_hash(root: &Path, files: &[PathBuf]) -> io::Result<String> {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    for f in files {
        h.update(f.as_os_str().as_encoded_bytes());
        h.update(&[0]);
        h.update(&fs::read(root.join(f))?);
        h.update(&[0]);
    }
    Ok(format!("{:032x}", h.digest128()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quoting() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), r#"'it'\''s'"#);
        assert_eq!(sh_path("~/.cache/xdis"), "\"$HOME\"/'.cache/xdis'");
        assert_eq!(sh_path("/srv/x y"), "'/srv/x y'");
    }

    #[test]
    fn private_config_is_strict_and_shared() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = Ssh::new(dir.path(), "apollo", "192.168.1.115").unwrap();
        let text = fs::read_to_string(&ssh.config).unwrap();
        for line in [
            "BatchMode yes",
            "StrictHostKeyChecking yes",
            "ServerAliveInterval 5",
            "ControlMaster auto",
        ] {
            assert!(text.contains(line), "{line} missing from\n{text}");
        }
        // ssh takes the first value it sees, so the user's config must come last.
        assert!(text.trim_end().ends_with("Include ~/.ssh/config"));
        assert!(ssh.rsh().ends_with(&format!("-F {}", ssh.config.display())));
    }

    #[test]
    fn source_files_skip_build_output_and_hidden_entries() {
        let dir = tempfile::tempdir().unwrap();
        for f in [
            "Cargo.toml",
            "crates/a/src/lib.rs",
            "target/release/xdis",
            ".git/HEAD",
            "crates/a/.hidden",
        ] {
            let p = dir.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let files = source_files(dir.path()).unwrap();
        assert_eq!(
            files,
            [PathBuf::from("Cargo.toml"), PathBuf::from("crates/a/src/lib.rs")]
        );
        let before = tree_hash(dir.path(), &files).unwrap();
        fs::write(dir.path().join("Cargo.toml"), "changed").unwrap();
        assert_ne!(before, tree_hash(dir.path(), &files).unwrap());
    }

    /// E4.2: an unknown host key fails at once, without a prompt. Needs `ssh` and an sshd on
    /// 127.0.0.1; skipped otherwise.
    #[test]
    fn an_unknown_host_key_fails_fast_without_a_prompt() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut ssh = Ssh::new(dir.path(), "t", "127.0.0.1").unwrap();
        // Command-line options win over the config: forget every known host key.
        let wrapper = dir.path().join("ssh");
        fs::write(
            &wrapper,
            "#!/bin/sh\nexec ssh -o UserKnownHostsFile=/dev/null \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        ssh.program = wrapper;
        let started = std::time::Instant::now();
        let result = ssh.run("true", &CancelToken::new());
        let took = started.elapsed();
        let Err(e) = result else {
            panic!("connected without a known host key");
        };
        if e.contains("could not run") || e.contains("Connection refused") || e.contains("not found") {
            eprintln!("skipped: no ssh or sshd here ({e})");
            return;
        }
        assert!(e.contains("Host key verification failed"), "{e}");
        assert!(took < std::time::Duration::from_secs(1), "took {took:?}");
    }

    #[test]
    fn this_host_has_a_uname() {
        assert!(local_uname().contains(' '));
    }
}
