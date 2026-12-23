//! The mount helper for kernel SMB and NFS mounts (share backlog N16), run as root by pkexec.
//! It mounts only what `xx_sys::kernel_mount::Request::check` allows; see that module.

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("xxplorer-mount-helper: arguments must be UTF-8");
            std::process::exit(xx_sys::kernel_mount::REFUSED);
        }
    };
    std::process::exit(xx_sys::kernel_mount::helper_main(&args));
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("xxplorer-mount-helper is for Linux");
    std::process::exit(1);
}
