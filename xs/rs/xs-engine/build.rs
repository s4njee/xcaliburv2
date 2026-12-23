use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    // Release builds use the project's pinned archives. Development and
    // interop builds can use the system libraries as before.
    println!("cargo:rerun-if-env-changed=XS_RS_STATIC_LIB_DIR");
    if let Ok(dir) = std::env::var("XS_RS_STATIC_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=static=xxhash");
        println!("cargo:rustc-link-lib=static=zstd");
    } else {
        homebrew_libraries();
        println!("cargo:rustc-link-lib=dylib=xxhash");
        println!("cargo:rustc-link-lib=dylib=zstd");
    }
    println!("cargo:rustc-env=XS_RS_GIT={}", git_revision());
    release_keys();
}

/// The linker on a Mac does not look in Homebrew's folders, so ask pkg-config where they are.
fn homebrew_libraries() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    for library in ["libxxhash", "libzstd"] {
        let Ok(output) = Command::new("pkg-config").args(["--variable=libdir", library]).output() else { return };
        let folder = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if output.status.success() && !folder.is_empty() {
            println!("cargo:rustc-link-search=native={folder}");
        }
    }
}

fn release_keys() {
    println!("cargo:rerun-if-env-changed=XS_RS_RELEASE_KEY_DIR");
    let input = std::env::var_os("XS_RS_RELEASE_KEY_DIR").map(PathBuf::from);
    let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for name in ["ed25519.der", "ml-dsa-65.der"] {
        let bytes = if let Some(directory) = &input {
            let file = directory.join(name);
            println!("cargo:rerun-if-changed={}", file.display());
            let bytes = std::fs::read(&file).unwrap_or_else(|error| panic!("cannot read {}: {error}", file.display()));
            assert!(!bytes.is_empty(), "empty release public key {}", file.display());
            bytes
        } else {
            Vec::new()
        };
        std::fs::write(output.join(name), bytes).expect("write embedded release public key");
    }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).current_dir(env!("CARGO_MANIFEST_DIR")).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The commit `--version` reports, with `-dirty` when the Rust sources differ from it, as
/// the C++ `XSYNC_GIT_HASH` does. A source tree without git can pass `XS_RS_GIT_HASH`.
///
/// In the xcalibur monorepo, HEAD moves with every project's commits. The stamp is the newest
/// commit that touched xs's own tree (`xs/rs/`), so a commit to another project does not
/// change it and xdis's cross-host version check compares like with like (plan.md, MONO-10).
fn git_revision() -> String {
    println!("cargo:rerun-if-env-changed=XS_RS_GIT_HASH");
    if let Ok(hash) = std::env::var("XS_RS_GIT_HASH") {
        return hash;
    }
    let Some(hash) = git(&["log", "-1", "--format=%h", "--abbrev=12", "HEAD", "--", ".."]).filter(|hash| !hash.is_empty()) else {
        return "unknown".into();
    };
    // Rerun when HEAD moves or a source changes (which may make the tree dirty). Only
    // existing paths: cargo reruns on every build for one that is missing.
    let mut watched: Vec<PathBuf> = vec!["src".into(), "../xs-wire/src".into()];
    if let (Some(dir), Some(common)) = (git(&["rev-parse", "--absolute-git-dir"]), git(&["rev-parse", "--git-common-dir"])) {
        let common = Path::new(env!("CARGO_MANIFEST_DIR")).join(common);
        watched.push(Path::new(&dir).join("HEAD"));
        watched.push(common.join("packed-refs"));
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watched.push(common.join(branch));
        }
    }
    for path in watched {
        if Path::new(env!("CARGO_MANIFEST_DIR")).join(&path).exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    let clean = Command::new("git")
        .args(["diff", "--quiet", "HEAD", "--", "..", ":!../backlog*.md"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .is_ok_and(|status| status.success());
    if clean {
        hash
    } else {
        format!("{hash}-dirty")
    }
}
