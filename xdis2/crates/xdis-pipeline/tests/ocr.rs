//! The rules that turn two readings of a subtitle into one.

#[test]
fn ocr_rules() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ocr_rules.py");
    let output = std::process::Command::new("python3")
        .args(["-X", "utf8", script])
        .output()
        .expect("python3 runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
