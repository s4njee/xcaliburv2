//! Stamps `xq --version` with the newest commit that touched xq/ (plan.md §5.1), plus `-dirty`
//! when the folder has uncommitted changes.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-env-changed=XQ_GIT_HASH");
    println!("cargo:rerun-if-changed=src");
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        let head = Path::new(&dir).join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
        }
    }
    let stamp = std::env::var("XQ_GIT_HASH").ok().unwrap_or_else(|| {
        match git(&["log", "-1", "--format=%h", "--abbrev=12", "HEAD", "--", "."])
            .filter(|h| !h.is_empty())
        {
            None => "unknown".into(),
            Some(hash) => {
                let clean = Command::new("git")
                    .args(["diff", "--quiet", "HEAD", "--", "."])
                    .current_dir(env!("CARGO_MANIFEST_DIR"))
                    .status()
                    .is_ok_and(|s| s.success());
                if clean { hash } else { format!("{hash}-dirty") }
            }
        }
    });
    println!("cargo:rustc-env=XQ_GIT={stamp}");
}
