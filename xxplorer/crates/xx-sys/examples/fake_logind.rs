#[cfg(target_os = "linux")]
#[path = "unix/fake_logind.rs"]
mod implementation;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    implementation::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("This example requires Linux.");
    std::process::ExitCode::FAILURE
}
