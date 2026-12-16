//! Assemble the checked-in Linux runtime layout and keep installed versions available to agents.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Args;
use sha2::{Digest, Sha256};
use xdis_core::Tools;
use xdis_pipeline::{files, tools::expand};

const PINS: &str = include_str!("runtime-pins.sha256");
const INPUTS: &[(&str, &str)] = &[
    ("tools/ffmpeg", "bin/ffmpeg"),
    ("tools/ffprobe", "bin/ffprobe"),
    ("tools/vspipe-bestsource", "bin/vspipe"),
    (
        "tools/bestsource-ffmpeg-d46d6eba39ec",
        "bin/bestsource-ffmpeg-d46d6eba39ec",
    ),
    ("plugins", "plugins"),
    ("python", "python"),
    (
        "ocr-venv/lib/python3.12/site-packages",
        "ocr-venv/lib/python3.12/site-packages",
    ),
    ("@python/bin/python3.12", "ocr-python/bin/python3.12"),
    (
        "@python/lib/libpython3.12.so.1.0",
        "ocr-python/lib/libpython3.12.so.1.0",
    ),
    ("@python/lib/python3.12", "ocr-python/lib/python3.12"),
];
const OCR: &str = r#"#!/bin/sh
set -eu
root=$(CDPATH= cd -- "${0%/*}/../.." && pwd -P)
unset PYTHONHOME
export PYTHONDONTWRITEBYTECODE=1 PYTHONNOUSERSITE=1
export PYTHONPATH="$root/ocr-venv/lib/python3.12/site-packages"
exec "$root/ocr-python/bin/python3.12" -P "$@"
"#;

#[derive(Debug, Args)]
pub(crate) struct Inputs {
    /// Reference runtime [default: ~/.local/share/xdis-war]
    #[arg(long, value_name = "DIR")]
    from: Option<PathBuf>,
    /// CPython 3.12 install [default: the reference OCR venv's interpreter]
    #[arg(long, value_name = "DIR")]
    python: Option<PathBuf>,
}

impl Inputs {
    fn resolve(self) -> Result<(PathBuf, PathBuf)> {
        let root = self
            .from
            .map_or_else(|| expand("~/.local/share/xdis-war"), expand_path);
        let python = match self.python {
            Some(dir) => expand_path(dir),
            None => {
                let interpreter = root
                    .join("ocr-venv/bin/python")
                    .canonicalize()
                    .context("find the OCR venv interpreter or pass --python")?;
                interpreter
                    .parent()
                    .and_then(Path::parent)
                    .context("cannot locate the OCR venv interpreter's installation")?
                    .to_owned()
            }
        };
        Ok((root, python))
    }
}

pub(super) fn expand_path(path: PathBuf) -> PathBuf {
    if let Ok(tail) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(tail);
    }
    path
}

pub(crate) fn default_path(tools: &Tools) -> PathBuf {
    tools
        .runtime
        .as_deref()
        .map_or_else(xdis_pipeline::tools::default_runtime, expand)
}

fn input(name: &str, root: &Path, python: &Path) -> PathBuf {
    name.strip_prefix("@python/")
        .map_or_else(|| root.join(name), |p| python.join(p))
}

pub(crate) fn pin(inputs: Inputs) -> Result<i32> {
    let (root, python) = inputs.resolve()?;
    for (name, _) in INPUTS {
        let hash = input_digest(&input(name, &root, &python))?;
        println!("{hash}  {name}");
    }
    Ok(0)
}

fn parse_pins(pins: &str) -> Result<BTreeMap<&str, &str>> {
    let mut parsed = BTreeMap::new();
    for (n, line) in pins.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (hash, name) = line
            .split_once("  ")
            .with_context(|| format!("invalid pin at line {}", n + 1))?;
        ensure!(
            hash.len() == 64
                && hash.bytes().all(|c| c.is_ascii_hexdigit())
                && INPUTS.iter().any(|(key, _)| *key == name)
                && parsed.insert(name, hash).is_none(),
            "invalid or repeated input pin at line {}",
            n + 1
        );
    }
    ensure!(
        parsed.len() == INPUTS.len(),
        "the pins must cover every runtime input"
    );
    Ok(parsed)
}

pub(crate) fn build(
    tools: &Tools,
    inputs: Inputs,
    pins: Option<PathBuf>,
    to: Option<PathBuf>,
) -> Result<i32> {
    let (root, python) = inputs.resolve()?;
    let pins = pins
        .map(fs::read_to_string)
        .transpose()?
        .unwrap_or_else(|| PINS.to_owned());
    let pins = parse_pins(&pins)?;
    let to = std::path::absolute(to.map_or_else(|| default_path(tools), expand_path))?;
    let parent = to.parent().context("runtime destination has no parent")?;
    let name = to
        .file_name()
        .context("runtime destination has no name")?
        .to_string_lossy();
    fs::create_dir_all(parent)?;
    let versions = parent.join(format!(".{name}.versions"));
    allow_install(&to, &versions)?;
    fs::create_dir_all(&versions)?;
    let work = tempfile::Builder::new()
        .prefix(".build-")
        .tempdir_in(&versions)?;
    for (name, destination) in INPUTS {
        let source = input(name, &root, &python);
        let destination = work.path().join(destination);
        copy(&source, &destination).with_context(|| format!("copy {}", source.display()))?;
        let actual = input_digest(&destination)?;
        ensure!(
            actual.eq_ignore_ascii_case(pins[name]),
            "{} differs from its pinned SHA256 ({})",
            source.display(),
            pins[name]
        );
    }
    let wrapper = work.path().join("ocr-venv/bin/python");
    fs::create_dir_all(wrapper.parent().expect("a static relative path"))?;
    fs::write(&wrapper, OCR)?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    let checksums = sha256_listing(work.path())?;
    fs::write(work.path().join("SHA256SUMS"), checksums)?;
    let fingerprint = super::fingerprint(work.path())?;
    let installed = versions.join(&fingerprint);
    match fs::rename(work.path(), &installed) {
        Ok(()) => {}
        Err(error) if installed.is_dir() => {
            ensure!(
                super::fingerprint(&installed)? == fingerprint
                    && fs::read(installed.join("SHA256SUMS"))?
                        == fs::read(work.path().join("SHA256SUMS"))?,
                "{} differs from the built version: {error}",
                installed.display()
            );
        }
        Err(error) => return Err(error).context("install the checked runtime version"),
    }
    // Keep the pointer update on the same filesystem and leave prior versions available.
    let pointer = tempfile::Builder::new()
        .prefix(".activate-")
        .tempdir_in(parent)?;
    let link = pointer.path().join("runtime");
    symlink(&installed, &link)?;
    allow_install(&to, &versions)?;
    fs::rename(link, &to)?;
    println!("{}  {}", fingerprint, to.display());
    Ok(0)
}

fn allow_install(to: &Path, versions: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(to) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        metadata.is_symlink() && fs::read_link(to)?.parent() == Some(versions),
        "{} is occupied by an unmanaged file or directory",
        to.display()
    );
    Ok(())
}

fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    entries.retain(|entry| {
        let name = entry.file_name();
        name != "__pycache__" && !name.to_string_lossy().ends_with(".pyc")
    });
    Ok(entries)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    let kind = metadata.file_type();
    if kind.is_dir() {
        fs::create_dir_all(to)?;
        for entry in entries(from)? {
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        ensure!(
            kind.is_file(),
            "{} is not a regular runtime input",
            from.display()
        );
        fs::create_dir_all(to.parent().context("no parent for runtime file")?)?;
        fs::copy(from, to)?;
        let mode = if metadata.permissions().mode() & 0o111 == 0 {
            0o644
        } else {
            0o755
        };
        fs::set_permissions(to, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn input_digest(path: &Path) -> Result<String> {
    if path.is_dir() {
        Ok(format!("{:x}", Sha256::digest(sha256_listing(path)?)))
    } else {
        Ok(files::sha256_file(path).with_context(|| format!("hash {}", path.display()))?)
    }
}

pub(super) fn verify(root: &Path) -> Result<()> {
    let expected = fs::read_to_string(root.join("SHA256SUMS"))
        .context("read the checksums written by xdis2 runtime build")?;
    let actual = sha256_listing(root)?
        .lines()
        .filter(|line| {
            line.split_once("  ")
                .is_none_or(|(_, path)| path != "SHA256SUMS")
        })
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    ensure!(
        actual == expected,
        "the runtime differs from its recorded checksums"
    );
    Ok(())
}

/// The canonical, sorted `sha256sum --check` input for a directory of runtime files.
pub(super) fn sha256_listing(root: &Path) -> Result<String> {
    fn walk(root: &Path, dir: &Path, listing: &mut String) -> Result<()> {
        use std::fmt::Write;
        for entry in entries(dir)? {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, listing)?;
            } else {
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .context("runtime file names must be UTF-8")?;
                ensure!(
                    kind.is_file() && !relative.contains(['\n', '\r', '\\']),
                    "invalid runtime file {}",
                    path.display()
                );
                writeln!(listing, "{}  {relative}", files::sha256_file(&path)?)?;
            }
        }
        Ok(())
    }
    let mut listing = String::new();
    walk(root, root, &mut listing).with_context(|| format!("hash {}", root.display()))?;
    Ok(listing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn builds_a_pinned_runtime_and_keeps_the_active_link_on_failure() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("source");
        let python = fixture.path().join("python");
        let build_inputs = || Inputs {
            from: Some(root.clone()),
            python: Some(python.clone()),
        };
        let mut pins = String::new();
        for (name, _) in INPUTS {
            let file = input(name, &root, &python);
            let file = if Path::new(name).extension().is_none() && !name.starts_with("tools/") {
                file.join("data")
            } else {
                file
            };
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, name).unwrap();
            writeln!(
                pins,
                "{}  {name}",
                input_digest(&input(name, &root, &python)).unwrap()
            )
            .unwrap();
        }
        let pin_file = fixture.path().join("pins");
        fs::write(&pin_file, pins).unwrap();
        let destination = fixture.path().join("runtime");
        let build_runtime = || {
            build(
                &Tools::default(),
                build_inputs(),
                Some(pin_file.clone()),
                Some(destination.clone()),
            )
        };
        build_runtime().unwrap();
        let installed = destination.canonicalize().unwrap();
        assert!(installed.join("bin/ffmpeg").is_file());
        assert!(installed.join("ocr-venv/bin/python").is_file());
        verify(&installed).unwrap();
        build_runtime().unwrap();
        assert_eq!(destination.canonicalize().unwrap(), installed);
        fs::write(root.join("tools/ffmpeg"), "changed").unwrap();
        assert!(
            build_runtime()
                .unwrap_err()
                .to_string()
                .contains("pinned SHA256")
        );
        assert_eq!(destination.canonicalize().unwrap(), installed);
    }
}
