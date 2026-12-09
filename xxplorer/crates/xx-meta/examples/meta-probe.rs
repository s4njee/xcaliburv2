//! Print what xx-meta reads from each file given: `cargo run -p xx-meta --example meta-probe -- FILE…`.

fn main() {
    for arg in std::env::args_os().skip(1) {
        let path = std::path::PathBuf::from(arg);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(format) = xx_meta::format(&name, None) else {
            println!("{}: no reader", path.display());
            continue;
        };
        let started = std::time::Instant::now();
        let media = xx_meta::read(&path, format);
        println!(
            "{} ({format:?}, {:?}): {media:?}",
            path.display(),
            started.elapsed()
        );
    }
}
