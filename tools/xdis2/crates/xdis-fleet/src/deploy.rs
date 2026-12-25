//! Installs checked runtime versions in the user's own folders over the fleet's SSH transport.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, ensure};
use x_hosts::{
    Host, Hosts, Transport,
    ssh::{self, Ssh, sh_quote},
};
use xdis_pipeline::files;
use xs_engine::api::Cancel;

use crate::{
    host::{options_for, shell_program},
    transfer::Remote,
};

/// A machine to install things on.
pub struct Machine {
    pub name: String,
    /// What starts the agent there, as hosts.toml has it.
    program: Option<String>,
    runtime: Option<String>,
    remote: Remote,
}

/// What a machine offers, to propose settings from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    pub threads: u32,
    pub memory_mib: u64,
    /// Free MiB and path of each filesystem that the user may write to, with the home folder's
    /// first.
    pub disks: Vec<(Option<u64>, String)>,
}

pub struct Installed {
    pub path: String,
    /// False when the same program was there already.
    pub changed: bool,
}

/// `sum FILE` prints its SHA-256, also where there is only macOS's own tool.
const SUM: &str = r#"set -eu
sum() {
    if command -v sha256sum >/dev/null; then sha256sum -- "$1"; else shasum -a 256 -- "$1"; fi |
        cut -d ' ' -f 1
}
is_xdis2() {
    case "$("$1" --version 2>/dev/null)" in "xdis2 "*) return 0 ;; esac
    printf '%s is not an xdis2 that runs here\n' "$1" >&2
    return 1
}
"#;

const RESOURCES: &str = r#"threads=$(nproc 2>/dev/null || sysctl -n hw.logicalcpu)
printf 'threads %s\n' "$threads"
if [ -r /proc/meminfo ]; then
    awk '/^MemTotal:/ { printf "memory %d\n", $2 / 1024 }' /proc/meminfo
else
    printf 'memory %s\n' "$(($(sysctl -n hw.memsize) / 1048576))"
fi
free() { df -Pk "$1" 2>/dev/null | awk 'NR == 2 { print int($4 / 1024) }'; }
printf 'disk %s %s\n' "$(free "$HOME")" "$HOME"
df -Pk 2>/dev/null | awk 'NR > 1 && $1 ~ /^\// { sub(/^.*% +/, ""); print }' |
while IFS= read -r mount; do
    if [ -d "$mount" ] && [ -w "$mount" ]; then
        printf 'disk %s %s\n' "$(free "$mount")" "$mount"
    fi
done
"#;

/// What this machine offers.
pub fn resources_here() -> Result<Resources> {
    let out = std::process::Command::new("sh")
        .args(["-c", RESOURCES])
        .output()?;
    let out = String::from_utf8_lossy(&out.stdout);
    Resources::read(&out).with_context(|| format!("cannot tell what this machine has: {out}"))
}

impl Resources {
    fn read(out: &str) -> Option<Self> {
        let mut found = Resources::default();
        for line in out.lines() {
            match line.split_once(' ') {
                Some(("threads", n)) => found.threads = n.trim().parse().unwrap_or(0),
                Some(("memory", n)) => found.memory_mib = n.trim().parse().unwrap_or(0),
                Some(("disk", rest)) => {
                    // The first is the home folder, also when its free space is not known.
                    if let Some((free, path)) = rest.split_once(' ') {
                        found.disks.push((free.parse().ok(), path.to_owned()));
                    }
                }
                _ => {}
            }
        }
        (found.threads > 0 && found.memory_mib > 0).then_some(found)
    }
}

impl Machine {
    pub fn find(name: &str) -> Result<Self> {
        let hosts = Hosts::load()?.unwrap_or_default();
        let host = hosts
            .get(name)
            .with_context(|| format!("unknown host {name}; check hosts.toml"))?;
        Self::new(host, &hosts)
    }

    /// `host` is one of `hosts`, which may be the file's machines and one more.
    pub fn new(host: &Host, hosts: &Hosts) -> Result<Self> {
        ensure!(
            host.ssh.is_some(),
            "{} is this machine, or has no ssh destination in hosts.toml",
            host.name
        );
        let options = options_for(host)?;
        ssh::write_host_options(hosts)?;
        // The service that xsh starts finds its program on the PATH.
        let by_name = host.transport == Transport::Xsh;
        Ok(Self {
            name: host.name.clone(),
            program: options.agent.or_else(|| by_name.then(|| "xdis2".into())),
            runtime: options.runtime,
            remote: Remote::Ssh {
                ssh: Ssh::for_host(&ssh::shared_dir()?.join("xdis2-deploy"), host)?,
                xs: options.xs.unwrap_or_else(|| "xs-rs".into()),
                pace: Default::default(),
            },
        })
    }

    pub(crate) fn ssh(&self) -> &Ssh {
        self.remote.ssh().expect("made with SSH")
    }

    /// Such as `Linux x86_64`.
    pub fn platform(&self) -> Result<String> {
        run(self.ssh(), "uname -sm").map(|out| out.trim().to_owned())
    }

    pub fn resources(&self) -> Result<Resources> {
        let out = run(self.ssh(), RESOURCES)?;
        Resources::read(&out)
            .with_context(|| format!("{} did not say what it has: {out}", self.name))
    }

    /// The path of the program there, with links followed, so that they stay links.
    fn program(&self) -> Result<String> {
        let program = self.program.as_deref().with_context(|| {
            format!(
                "{}: the coordinator copies its own program there; restart the coordinator to \
                 update it",
                self.name
            )
        })?;
        let out = run(
            self.ssh(),
            &format!(
                r#"set -eu
to={}
case "$to" in
    */*) ;;
    *) to=$(command -v -- "$to") || {{ printf '%s is not on the PATH\n' {} >&2; exit 1; }} ;;
esac
if [ -L "$to" ]; then to=$(readlink -f -- "$to"); fi
printf '%s\n' "$to"
"#,
                shell_program(program),
                sh_quote(program)
            ),
        )?;
        let path = out.strip_suffix('\n').unwrap_or_default();
        ensure!(
            path.starts_with('/') && !path.contains('\n'),
            "{} returned no path for {program}",
            self.name
        );
        Ok(path.to_owned())
    }

    /// Runs its own xdis2 there with `args`, gives it `input`, and returns what it printed.
    pub fn xdis2(&self, args: &str, input: &[u8]) -> Result<Vec<u8>> {
        use std::io::Write;
        let program = shell_program(self.program.as_deref().unwrap_or("xdis2"));
        let mut child = self
            .ssh()
            .command(&format!("exec {program} {args}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        // It may refuse before it has read everything; its message says why.
        let _ = stdin.write_all(input);
        drop(stdin);
        let output = child.wait_with_output()?;
        ensure!(
            output.status.success(),
            "{}: {}",
            self.name,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(output.stdout)
    }

    /// Copies a file, or everything in a folder, to an absolute path there.
    pub fn copy_to(&self, from: &Path, to: &Path) -> Result<()> {
        let folder = from.is_dir();
        let named = |path: &std::ffi::OsStr| {
            let mut path = path.to_owned();
            if folder {
                path.push("/");
            }
            path
        };
        let transfer = self
            .remote
            .transfer(named(from.as_os_str()), named(&self.remote.path(to)));
        let transfer = if folder { transfer.arg("-r") } else { transfer };
        let report = transfer.run(&Cancel::new(), |_| {});
        ensure!(report.success(), "{}: {}", self.name, report.describe());
        Ok(())
    }

    /// Whether [`Self::install`] has something to replace: hosts.toml names the program.
    pub fn has_program(&self) -> bool {
        self.program.is_some()
    }

    /// Replaces the program with `from`, once the copy is checked and runs there. Whatever runs
    /// keeps the old one, which stays beside it for [`Self::roll_back`].
    pub fn install(&self, from: &Path) -> Result<Installed> {
        let path = self.program()?;
        let hash = files::sha256_file(from).with_context(|| from.display().to_string())?;
        let to = sh_quote(&path);
        let there = run(
            self.ssh(),
            &format!(
                r#"{SUM}
to={to}
if [ -e "$to" ]; then
    case "$(basename -- "$to")" in xdis2*) ;; *) is_xdis2 "$to" ;; esac
    sum "$to"
fi
"#
            ),
        )?;
        if there.trim() == hash {
            return Ok(Installed {
                path,
                changed: false,
            });
        }
        // Through ssh itself: xs on both sides may be of the two builds that differ.
        let output = self
            .ssh()
            .command(&format!(
                r#"{SUM}
to={to}
umask 022
mkdir -p -- "$(dirname -- "$to")"
part="$to.new-$$"
trap 'rm -f -- "$part"' EXIT
cat > "$part"
if [ "$(sum "$part")" != {hash} ]; then
    printf 'the copy is not complete\n' >&2
    exit 1
fi
chmod 755 "$part"
is_xdis2 "$part"
if [ -e "$to" ]; then ln -f -- "$to" "$to.previous"; fi
mv -f -- "$part" "$to"
"#
            ))
            .stdin(std::fs::File::open(from)?)
            .output()?;
        ensure!(
            output.status.success(),
            "{}: {} was not replaced: {}",
            self.name,
            path,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(Installed {
            path,
            changed: true,
        })
    }

    /// Changes the program for the one before it. Doing it again undoes that.
    pub fn roll_back(&self) -> Result<Installed> {
        let path = self.program()?;
        run(
            self.ssh(),
            &format!(
                r#"{SUM}
to={}
if [ ! -e "$to.previous" ]; then
    printf 'there is no earlier program beside %s\n' "$to" >&2
    exit 1
fi
is_xdis2 "$to.previous"
ln -f -- "$to" "$to.swap"
mv -f -- "$to.previous" "$to"
mv -f -- "$to.swap" "$to.previous"
"#,
                sh_quote(&path)
            ),
        )?;
        Ok(Installed {
            path,
            changed: true,
        })
    }

    /// Where the runtime is there, quoted for its shell.
    pub(crate) fn runtime_path(&self) -> String {
        self.runtime.as_deref().map_or_else(
            || r#""${XDG_DATA_HOME:-$HOME/.local/share}/xdis-runtime""#.to_owned(),
            shell_program,
        )
    }

    /// The fingerprint of the runtime that [`runtime`] installed there.
    pub fn runtime(&self) -> Result<Option<String>> {
        let to = self.runtime_path();
        let out = run(self.ssh(), &format!("readlink -- {to} || true"))?;
        let link = Path::new(out.trim_end_matches('\n'));
        let managed = link
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder.to_string_lossy().ends_with(".versions"));
        Ok(link
            .file_name()
            .filter(|_| managed)
            .map(|name| name.to_string_lossy().into_owned()))
    }
}

pub(crate) fn run(ssh: &Ssh, script: &str) -> Result<String> {
    let output = ssh
        .command(script)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("start SSH to {}", ssh.host))?;
    ensure!(
        output.status.success(),
        "{}: SSH command exited with {}: {}",
        ssh.host,
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

/// This machine's, as [`Machine::platform`] says it.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        other => other,
    };
    let arch = match (os, std::env::consts::ARCH) {
        ("Darwin", "aarch64") => "arm64",
        (_, arch) => arch,
    };
    format!("{os} {arch}")
}

/// Transfer the version to a private staging directory, check it and atomically set the active link.
pub fn runtime(
    machine: &Machine,
    source: &Path,
    to: Option<&str>,
    fingerprint: &str,
) -> Result<String> {
    let (host, remote, ssh) = (&machine.name, &machine.remote, machine.ssh());
    let to = to.or(machine.runtime.as_deref());
    let default;
    let to = match to {
        Some(to) => to,
        None => {
            default = run(
                ssh,
                r#"case "${XDG_DATA_HOME:-}" in
                    /*) printf '%s/xdis-runtime\n' "$XDG_DATA_HOME" ;;
                    *) printf '%s/.local/share/xdis-runtime\n' "$HOME" ;;
                esac"#,
            )?;
            default
                .strip_suffix('\n')
                .context("host did not return a runtime path")?
        }
    };
    ensure!(
        fingerprint.len() == 16 && fingerprint.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid runtime fingerprint"
    );
    ensure!(
        Path::new(to).file_name().is_some()
            && (to.starts_with('/') || to.starts_with("~/"))
            && !to.ends_with('/')
            && !to.contains(['\r', '\n']),
        "the remote runtime destination must be an absolute path or begin with ~/"
    );
    let found = run(ssh, "uname -sm")?;
    ensure!(
        found.trim() == platform(),
        "{host} runs {}; install a runtime built for that platform",
        found.trim()
    );
    let manifest = files::sha256_file(&source.join("SHA256SUMS"))?;
    let destination = shell_program(to);
    let prepare = format!(
        r#"set -eu
dest={destination}
parent=$(dirname -- "$dest")
name=$(basename -- "$dest")
umask 077
mkdir -p -- "$parent"
parent=$(cd -- "$parent" && pwd -P)
versions="$parent/.$name.versions"
mkdir -p -- "$versions"
stage=$(mktemp -d -- "$versions/.upload-XXXXXX")
mkdir -- "$stage/files"
printf '%s\n' "$stage"
"#
    );
    let stage = run(ssh, &prepare)?;
    let stage = stage
        .strip_suffix('\n')
        .context("host did not return its staging path")?;
    ensure!(
        valid_stage(
            stage,
            Path::new(to).file_name().expect("validated destination")
        ),
        "invalid remote staging path"
    );
    let mut from = OsString::from(source);
    from.push("/");
    let target = Path::new(stage).join("files/");
    let transfer = remote
        .transfer(from, remote.path(&target))
        .archive()
        .run(&Cancel::new(), |_| {});
    let quoted_stage = sh_quote(stage);
    let result = (|| {
        ensure!(
            transfer.success(),
            "runtime transfer to {host}: {}",
            transfer.describe()
        );
        run(
            ssh,
            &format!(
                r#"set -eu
dest={destination}
stage={quoted_stage}
versions=$(dirname -- "$stage")
final="$versions/{fingerprint}"
verify() {{
    (
        cd -- "$1"
        printf '%s  SHA256SUMS\n' {manifest} | sha256sum --status --check -
        sha256sum --quiet --check SHA256SUMS
    )
}}
if [ -L "$dest" ]; then
    case "$(readlink -- "$dest")" in
        "$versions/"*) ;;
        *) printf '%s is an unmanaged symlink\n' "$dest" >&2; exit 1 ;;
    esac
elif [ -e "$dest" ]; then
    printf '%s is already occupied\n' "$dest" >&2
    exit 1
fi
verify "$stage/files"
if [ ! -d "$final" ]; then
    mv -T -- "$stage/files" "$final" || verify "$final"
else
    verify "$final"
fi
ln -s -- "$final" "$stage/active"
mv -Tf -- "$stage/active" "$dest"
printf '%s\n' "$dest"
"#
            ),
        )
        .map(|path| path.trim_end_matches('\n').to_owned())
    })();
    // This unique directory was created for the transfer. It has no installed versions in it.
    let _ = run(ssh, &format!("rm -rf -- {quoted_stage}"));
    result
}

fn valid_stage(stage: &str, name: &std::ffi::OsStr) -> bool {
    let path = Path::new(stage);
    let versions = format!(".{}.versions", name.to_string_lossy());
    path.is_absolute()
        && !stage.contains(['\r', '\n'])
        && path.parent().and_then(Path::file_name) == Some(versions.as_ref())
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.strip_prefix(".upload-").is_some_and(|suffix| {
                    suffix.len() == 6 && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
                })
            })
}

/// Copy an agent to hosts like the coordinator. Other platforms must install their own executable.
pub(crate) fn agent(remote: &Remote, scratch: &Path, from: &Path) -> Result<String> {
    let ssh = remote
        .ssh()
        .context("agent installation needs an SSH destination")?;
    let found = run(ssh, "uname -sm")?;
    if found.trim() != platform() {
        return run(ssh, "command -v xdis2")
            .map(|path| path.trim().to_owned())
            .with_context(|| {
                format!(
                    "{} runs {}; install xdis2 there or set [host.xdis] agent to its path",
                    ssh.host,
                    found.trim()
                )
            });
    }
    let hash =
        files::sha256_file(from).with_context(|| format!("hash agent {}", from.display()))?;
    let name = format!("xdis2-{}", &hash[..24]);
    let scratch = shell_program(
        scratch
            .to_str()
            .context("deployment scratch must be UTF-8")?,
    );
    let out = run(
        ssh,
        &format!(
            r#"set -eu
scratch={scratch}
umask 077
mkdir -p -- "$scratch/xdis2/bin"
cd -- "$scratch/xdis2/bin"
pwd -P
if [ -f {name} ] && printf '%s  %s\n' {hash} {name} | sha256sum --status --check -; then
    printf 'installed\n'
fi
"#
        ),
    )?;
    let mut lines = out.lines();
    let bin = lines
        .next()
        .filter(|value| Path::new(value).is_absolute())
        .context("agent host did not return its executable directory")?;
    let target = Path::new(bin).join(&name);
    let target = target.to_str().context("remote agent path is not UTF-8")?;
    let quoted = sh_quote(target);
    if lines.next() != Some("installed") {
        let part = format!("{target}.upload");
        let report = remote
            .transfer(from.into(), remote.path(Path::new(&part)))
            .run(&Cancel::new(), |_| {});
        let part = sh_quote(&part);
        let install = if report.success() {
            format!(
                "if verify {part}; then chmod 755 -- {part} && mv -Tf -- {part} {quoted} || verify {quoted}; \
                 else verify {quoted}; fi"
            )
        } else {
            format!("verify {quoted}")
        };
        run(
            ssh,
            &format!(
                "verify() {{ printf '%s  %s\n' {hash} \"$1\" | sha256sum --status --check -; }}; {install}"
            ),
        )
        .with_context(|| format!("install the checked agent on {}: {}", ssh.host, report.describe()))?;
    }
    let version = run(ssh, &format!("exec {quoted} --version"))
        .context("the copied agent could not run on the host; install a native build and set [host.xdis] agent")?;
    ensure!(
        version.starts_with("xdis2 "),
        "unexpected agent version from {}: {version}",
        ssh.host
    );
    Ok(target.to_owned())
}
