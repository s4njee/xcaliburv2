#[cfg(unix)]
#[path = "unix/zfs.rs"]
mod implementation;

#[cfg(unix)]
fn main() {
    implementation::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("This example requires a Unix system.");
    std::process::ExitCode::FAILURE
}
