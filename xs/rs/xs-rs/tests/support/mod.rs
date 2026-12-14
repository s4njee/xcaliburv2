use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn xs_rs() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| fixture_binary("xs-rs", PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))))
}

pub fn fakessh() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| fixture_binary("fakessh.sh", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")))
}

fn fixture_binary(name: &str, default: PathBuf) -> PathBuf {
    std::env::var_os("XS_TEST_BIN_DIR").map_or(default, |directory| PathBuf::from(directory).join(name))
}

/// Add directory arguments that keep the same semantics in a push and a pull.
#[allow(dead_code)] // The listing binary uses xsh_path for paths that may name files.
pub fn xsh_paths(command: &mut Command, peer: &str, source: &Path, dest: &Path, pull: bool) {
    let directory = |path: &Path| {
        let mut result = path.as_os_str().to_owned();
        result.push("/");
        result
    };
    let source = directory(source);
    let dest = directory(dest);
    if pull {
        command.arg(xsh_path(peer, &source)).arg(dest);
    } else {
        command.arg(source).arg(xsh_path(peer, &dest));
    }
}

pub fn xsh_path(peer: &str, path: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut address = OsString::from(format!("xsh:{peer}:"));
    address.push(path);
    address
}
