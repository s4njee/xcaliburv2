//! `--eject` (UX-U15): unmount the destination's removable disk once a copy is done.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cli::{self, Cli};

/// Why `--eject` cannot go with the rest of the command line.
pub fn usage(cli: &Cli) -> Result<(), String> {
    if !cli.eject || cli.server {
        return Ok(());
    }
    if cli.watch {
        return Err("--eject cannot be used with --watch, which does not end".into());
    }
    match cli.paths.last() {
        Some(dest) if cli.paths.len() > 1 && !cli::parse_remote(dest).remote => Ok(()),
        _ => Err("--eject needs a destination on this computer".into()),
    }
}

/// After a run without errors: unmount if asked. The exit code.
pub fn run(cli: &Cli) -> i32 {
    // A run that starts others leaves it to them.
    if !cli.eject || cli.options.dry_run || cli.options.list_only || cli.reconnect.is_some() && !cli.reconnect_child {
        return 0;
    }
    let dest = Path::new(cli.paths.last().expect("checked by usage"));
    match eject(dest) {
        Ok(()) => {
            if cli.verbose >= 0 {
                crate::output::info("Ejected.");
            }
            0
        }
        Err(text) => {
            eprintln!("xs: --eject: {text}");
            11
        }
    }
}

fn eject(dest: &Path) -> Result<(), String> {
    if !crate::device::is_removable(dest) {
        return Err(format!("{} is not on a removable disk, so it stays mounted", dest.display()));
    }
    let point = mount_point(dest).map_err(|error| crate::errors::describe(&error))?;
    // Neither works from inside the disk.
    let tools: &[&[&str]] =
        if cfg!(target_os = "macos") { &[&["/usr/sbin/diskutil", "eject"]] } else { &[&["gio", "mount", "-e"], &["umount"]] };
    let mut why = String::new();
    for tool in tools {
        let output = Command::new(tool[0]).args(&tool[1..]).arg(&point).current_dir("/").stdin(Stdio::null()).output();
        match output {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => why = String::from_utf8_lossy(&[output.stderr, output.stdout].concat()).trim().to_string(),
            Err(error) => why = format!("{}: {}", tool[0], crate::errors::describe(&error)),
        }
    }
    Err(format!("{} is still mounted: {why}", String::from_utf8_lossy(point.as_os_str().as_bytes())))
}

/// The highest folder above `path` that is on the same filesystem.
fn mount_point(path: &Path) -> std::io::Result<PathBuf> {
    let mut point = path.canonicalize()?;
    let dev = point.metadata()?.dev();
    while let Some(parent) = point.parent().filter(|parent| parent.metadata().is_ok_and(|meta| meta.dev() == dev)) {
        point = parent.to_path_buf();
    }
    Ok(point)
}
