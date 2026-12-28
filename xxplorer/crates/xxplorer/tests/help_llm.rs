//! `--help-llm` (backlog-LLM.md, LLM-D2). It opens no window.

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_xxplorer"))
        .arg("--help-llm")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xxplorer: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
