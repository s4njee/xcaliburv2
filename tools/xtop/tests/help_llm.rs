//! `xtop --help-llm` (backlog-LLM.md, LLM-D2), which needs no terminal.

use std::process::Command;

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtop"))
        .arg("--help-llm")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xtop: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}

#[test]
fn a_reader_that_stops_early_is_no_failure() {
    for option in ["--help", "--version", "--list-themes", "--help-llm"] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_xtop"))
            .arg(option)
            .stdout(writer)
            .output()
            .unwrap();
        assert!(output.status.success(), "{option}: {output:?}");
        assert!(output.stderr.is_empty(), "{option}: {output:?}");
    }
}

#[test]
fn json_needs_no_terminal() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_xtop"))
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let pid = std::process::id().to_string();
    let output = run(&[
        "--json",
        "--no-preferences",
        "--interval",
        "0.5",
        "--filter",
        &pid,
    ]);
    assert!(output.status.success(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        value["memory"]["used_bytes"].as_u64().unwrap() > 0,
        "{value}"
    );
    assert!(value["cpu"]["percent"].is_number(), "{value}");
    let processes = value["processes"].as_array().unwrap();
    assert_eq!(processes.len(), 1, "{value}");
    assert_eq!(processes[0]["pid"], std::process::id());

    let output = run(&["--json", "--host", "alpha"]);
    assert_eq!(output.status.code(), Some(1));
}
