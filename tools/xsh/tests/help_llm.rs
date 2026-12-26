//! `--help-llm` (backlog-LLM.md, LLM-D2).

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_xsh"))
        .arg("--help-llm")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    assert!(text.starts_with("# xsh: "), "{text}");
    assert!(text.trim_end().ends_with("/docs/llm/index.md"), "{text}");
}
