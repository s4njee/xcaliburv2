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
