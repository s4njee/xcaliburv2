//! The built `xcalibur` binary: links, each tool by its name, and a tool that runs itself again.

use std::path::Path;
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_xcalibur");

fn run(program: &Path, args: &[&str], cwd: &Path) -> Output {
    Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env_remove("XCALIBUR_TOOL")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn every_tool_runs_by_its_link_and_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let installed = stdout(&run(
        Path::new(EXE),
        &["--install-links", bin.to_str().unwrap()],
        dir.path(),
    ));
    for tool in xcalibur::TOOLS {
        assert!(
            installed.contains(&format!("{tool}: linked")),
            "{installed}"
        );
    }
    // Again: nothing to do.
    let again = stdout(&run(
        Path::new(EXE),
        &["--install-links", bin.to_str().unwrap()],
        dir.path(),
    ));
    assert_eq!(
        again.matches("already linked").count(),
        xcalibur::TOOLS.len(),
        "{again}"
    );

    for (tool, args, expect) in [
        ("xc", &["--version"][..], "xc "),
        ("xct", &["--version"][..], "xct "),
        ("xs-rs", &["--version"][..], "xs-rs "),
        ("xdis", &["--version"][..], "xdis "),
        ("xq", &["--version"][..], "xq "),
        ("xtop", &["--version"][..], "xtop "),
        ("xd", &["--xd-help"][..], "xd:"),
    ] {
        let by_link = stdout(&run(&bin.join(tool), args, dir.path()));
        assert!(by_link.starts_with(expect), "{tool} by its link: {by_link}");
        let mut named = vec![tool];
        named.extend_from_slice(args);
        let by_name = stdout(&run(Path::new(EXE), &named, dir.path()));
        assert_eq!(by_name, by_link, "xcalibur {tool}");
    }

    let unknown = run(Path::new(EXE), &["xxplorer"], dir.path());
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
}

#[test]
fn xs_rs_copies_locally_through_the_one_binary() {
    // A local copy runs this executable again as its --server peer: XCALIBUR_TOOL keeps it xs-rs.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/sub")).unwrap();
    std::fs::write(dir.path().join("src/a"), vec![7u8; 100_000]).unwrap();
    std::fs::write(dir.path().join("src/sub/b"), b"hi\n").unwrap();
    let output = run(Path::new(EXE), &["xs-rs", "-a", "src/", "dst/"], dir.path());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(dir.path().join("dst/a")).unwrap(),
        vec![7u8; 100_000]
    );
    assert_eq!(
        std::fs::read(dir.path().join("dst/sub/b")).unwrap(),
        b"hi\n"
    );
}
