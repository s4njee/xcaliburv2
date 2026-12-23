//! Records the xv commit and the Streetlight commit this build uses, for `xv --version`.

use std::path::Path;
use std::process::Command;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

    let git_head = root.join(".git/HEAD");
    if git_head.exists() {
        println!("cargo:rerun-if-changed={}", git_head.display());
        println!(
            "cargo:rerun-if-changed={}",
            root.join(".git/refs/heads").display()
        );
    }
    let commit = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=XV_GIT_COMMIT={commit}");

    let lock = root.join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock.display());
    let streetlight = std::fs::read_to_string(&lock)
        .ok()
        .and_then(|l| streetlight_commit(&l))
        .unwrap_or_else(|| "local checkout".into());
    println!("cargo:rustc-env=XV_STREETLIGHT_COMMIT={streetlight}");
}

/// The commit `streetlight-proto` resolved to, or None when it is patched to a local path.
fn streetlight_commit(lock: &str) -> Option<String> {
    let block = lock
        .split("[[package]]")
        .find(|b| b.contains("name = \"streetlight-proto\""))?;
    let source = block
        .lines()
        .find_map(|l| l.strip_prefix("source = \"git+"))?;
    let sha = source.trim_end_matches('"').rsplit('#').next()?;
    Some(sha.chars().take(12).collect())
}
