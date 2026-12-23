//! MAC-H3, both ways, with the main run loop that Foundation delivers progress on: one process
//! publishes download progress on a file as an app like Safari does, and this one, watching the
//! folder, has to see it go to a quarter and then away.
//!
//! `cargo run -p xx-sys --example file_progress` on a Mac; prints PASS or exits non-zero.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("file_progress: macOS only");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::time::{Duration, Instant};

    use xx_sys::activity::{FileProgress, FileWork, Watch};

    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|a| a == "publish") {
        let path = std::path::PathBuf::from(&args[2]);
        let progress = FileProgress::publish(&path, FileWork::Downloading, 1000);
        progress.set(250);
        std::thread::sleep(Duration::from_secs(4));
        progress.set(1000);
        return;
    }
    let spin = |seconds: f64| {
        // SAFETY: the default mode is a Core Foundation constant; this is the main thread.
        unsafe {
            objc2_core_foundation::CFRunLoop::run_in_mode(
                objc2_core_foundation::kCFRunLoopDefaultMode,
                seconds,
                false,
            )
        };
    };
    let dir = tempfile::tempdir().unwrap();
    // /var is a link to /private/var; Foundation matches the resolved path.
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("grand é.download");
    std::fs::write(&file, b"partial").unwrap();
    let watch = Watch::folder(&root);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("publish")
        .arg(&file)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut seen = Vec::new();
    while seen.is_empty() && Instant::now() < deadline {
        spin(0.1);
        seen = watch.now();
    }
    println!("seen: {seen:?}");
    let quarter = seen.len() == 1
        && seen[0].path.ends_with("grand é.download")
        && (seen[0].fraction - 0.25).abs() < 0.01;
    child.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !watch.now().is_empty() && Instant::now() < deadline {
        spin(0.1);
    }
    let gone = watch.now().is_empty();
    println!("gone after the publisher ended: {gone}");
    if quarter && gone {
        println!("PASS");
    } else {
        println!("FAIL");
        std::process::exit(1);
    }
}
