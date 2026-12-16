//! Stamps xsum with the Git revision of its source.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let result = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-env-changed=XSUM_GIT_HASH");
    println!("cargo:rerun-if-changed=src");
    for file in ["HEAD", "index"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", file])
            && Path::new(&path).is_file()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            &reference,
        ])
        && Path::new(&path).is_file()
    {
        println!("cargo:rerun-if-changed={path}");
    }
    let stamp = std::env::var("XSUM_GIT_HASH").ok().or_else(|| {
        let hash = git(&["log", "-1", "--format=%h", "--abbrev=12", "HEAD", "--", "."])
            .filter(|hash| !hash.is_empty())
            .or_else(|| git(&["rev-parse", "--short=12", "HEAD"]))?;
        let dirty =
            git(&["status", "--porcelain", "--", "."]).is_some_and(|files| !files.is_empty());
        Some(if dirty { format!("{hash}-dirty") } else { hash })
    });
    println!(
        "cargo:rustc-env=XSUM_GIT={}",
        stamp.as_deref().unwrap_or("unknown")
    );
}
