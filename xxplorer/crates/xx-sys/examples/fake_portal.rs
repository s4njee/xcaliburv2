#[cfg(unix)]
#[path = "unix/fake_portal.rs"]
mod implementation;

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    implementation::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("This example requires a Unix system.");
    std::process::ExitCode::FAILURE
}
