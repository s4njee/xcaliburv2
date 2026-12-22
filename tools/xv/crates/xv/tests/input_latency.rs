//! Each input kind crosses the actual control connection and changes the decoded video.

use std::process::Command;

#[test]
fn measures_each_input_to_its_own_marker() {
    let output = Command::new(env!("CARGO_BIN_EXE_xv"))
        .args(["bench", "input", "--seconds", "2"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["endpoint"], "decoded_marker");
    assert_eq!(report["controller"]["stimulus"], "button");
    for input in ["key", "mouse_click", "relative_mouse", "controller"] {
        let probe = &report[input]["input_to_decoded_marker"];
        let sent = probe["sent"].as_u64().unwrap();
        let received = probe["received"].as_u64().unwrap();
        assert!((1..=sent).contains(&received), "{input}: {probe}");
        let p = &probe["latency_ms"];
        let p50 = p["p50"].as_f64().unwrap();
        let p95 = p["p95"].as_f64().unwrap();
        let p99 = p["p99"].as_f64().unwrap();
        assert!(0.0 < p50 && p50 <= p95 && p95 <= p99, "{input}: {p}");
    }
}

#[test]
fn preserves_relative_counts_through_the_control_channel() {
    let output = Command::new(env!("CARGO_BIN_EXE_xv"))
        .args(["bench", "sweep", "--seconds", "2"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let counts = &report["relative_counts"];
    assert_eq!(counts["received_x"], 10_000);
    assert_eq!(counts["received_y"], -10_000);
}
