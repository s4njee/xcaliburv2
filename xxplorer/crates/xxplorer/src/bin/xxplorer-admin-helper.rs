//! The administrator helper (PLAN-ADMIN), run as root by pkexec to try a refused file operation
//! again. All it may do is in `xx_ops`'s `admin` module.

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(xx_ops::admin_helper_main());
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("xxplorer-admin-helper is for Linux");
    std::process::exit(1);
}
