//! Installs checked runtime versions in the user's own folders over the fleet's SSH transport.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, ensure};
use x_hosts::{
    Hosts,
    ssh::{self, Ssh, sh_quote},
};
use xdis_pipeline::files;
use xs_engine::api::Cancel;

use crate::{
    host::{options_for, shell_program},
    transfer::Remote,
};

fn remote_for(name: &str) -> Result<Remote> {
    let hosts = Hosts::load()?.unwrap_or_default();
    let host = hosts
        .get(name)
        .with_context(|| format!("unknown host {name}; check hosts.toml"))?;
    let options = options_for(host)?;
    ssh::write_host_options(&hosts)?;
    Ok(Remote::Ssh {
        ssh: Ssh::for_host(&ssh::shared_dir()?.join("xdis2-deploy"), host)?,
        xs: options.xs.unwrap_or_else(|| "xs-rs".into()),
    })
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

pub(crate) fn platform() -> String {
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
pub fn runtime(host: &str, source: &Path, to: Option<&str>, fingerprint: &str) -> Result<String> {
    let remote = remote_for(host)?;
    let ssh = remote
        .ssh()
        .context("runtime installation needs an SSH destination")?;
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
