//! `xdis2 runtime manifest` (plan.md G0.3): every file of the runtime bundle with its size and
//! xxh3-128, and one fingerprint for all of it. Two hosts with the same fingerprint run the same
//! tools. Python's byte-code caches are left out: they differ by host and change nothing.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use x_term::exit;

mod bundle;
pub(crate) use bundle::{Inputs, build, default_path, pin};

pub(crate) fn push(
    tools: &xdis_core::Tools,
    host: &str,
    from: Option<PathBuf>,
    to: Option<&str>,
) -> Result<i32> {
    let machine = xdis_fleet::deploy::Machine::find(host)?;
    let (fingerprint, installed) = push_to(tools, &machine, from, to)?;
    println!("{fingerprint}  {host}:{installed}");
    Ok(exit::OK)
}

/// Sends the checked bundle, and returns its fingerprint and where it is there.
pub(crate) fn push_to(
    tools: &xdis_core::Tools,
    machine: &xdis_fleet::deploy::Machine,
    from: Option<PathBuf>,
    to: Option<&str>,
) -> Result<(String, String)> {
    let from = from
        .map(bundle::expand_path)
        .unwrap_or_else(|| bundle::default_path(tools))
        .canonicalize()
        .context("open the local runtime; run xdis2 runtime build first")?;
    bundle::verify(&from)?;
    let fingerprint = fingerprint(&from)?;
    let installed = xdis_fleet::deploy::runtime(machine, &from, to, &fingerprint)?;
    Ok((fingerprint, installed))
}

#[derive(serde::Serialize)]
struct Entry {
    path: String,
    size: u64,
    xxh3: String,
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<Entry>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| dir.display().to_string())?
        .collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if name == "__pycache__" || name.to_string_lossy().ends_with(".pyc") {
            continue;
        }
        let path: PathBuf = e.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let kind = e.file_type()?;
        if kind.is_dir() {
            walk(root, &path, out)?;
        } else if kind.is_symlink() {
            let target = std::fs::read_link(&path)?;
            let text = target.to_string_lossy();
            out.push(Entry {
                path: rel,
                size: 0,
                xxh3: format!("-> {text}"),
            });
        } else if kind.is_file() {
            let (size, xxh3) = xdis_pipeline::files::hash_file(&path)
                .with_context(|| path.display().to_string())?;
            out.push(Entry {
                path: rel,
                size,
                xxh3,
            });
        }
    }
    Ok(())
}

pub(crate) fn manifest(dir: &Path, json: bool) -> Result<i32> {
    let (entries, listing, fingerprint) = get_manifest(dir)?;
    if json {
        println!(
            "{}",
            serde_json::json!({"dir": dir, "fingerprint": fingerprint, "files": entries})
        );
    } else {
        print!("{listing}");
        eprintln!("{} files; fingerprint {fingerprint}", entries.len());
    }
    Ok(exit::OK)
}

pub(crate) fn fingerprint(dir: &Path) -> Result<String> {
    get_manifest(dir).map(|(_, _, fingerprint)| fingerprint)
}

fn get_manifest(dir: &Path) -> Result<(Vec<Entry>, String, String)> {
    let mut entries = Vec::new();
    walk(dir, dir, &mut entries)?;
    let listing: String = entries
        .iter()
        .map(|e| format!("{}  {}  {}\n", e.xxh3, e.size, e.path))
        .collect();
    let fingerprint = xdis_core::hash_hex(listing.as_bytes())[..16].to_string();
    Ok((entries, listing, fingerprint))
}
