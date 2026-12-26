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
        ("xs", &["--version"][..], "xs "),
        ("xs-rs", &["--version"][..], "xs "),
        ("xsend", &["--version"][..], "xsend "),
        ("xrecv", &["--version"][..], "xrecv "),
        ("xdis", &["--version"][..], "xdis "),
        ("xdu", &["--version"][..], "xdu "),
        ("xon", &["--version"][..], "xon "),
        ("xq", &["--version"][..], "xq "),
        ("xsum", &["--version"][..], "xsum "),
        ("xt", &["--version"][..], "xt "),
        ("xtop", &["--version"][..], "xtop "),
        ("xd", &["--xd-help"][..], "xd:"),
        ("xc", &["--help-llm"][..], "# xc: "),
        ("xct", &["--help-llm"][..], "# xct: "),
        ("xd", &["--help-llm"][..], "# xd: "),
        ("xdis", &["--help-llm"][..], "# xdis: "),
        ("xsend", &["--help-llm"][..], "# xsend and xrecv: "),
        ("xrecv", &["--help-llm"][..], "# xsend and xrecv: "),
        ("xdu", &["--help-llm"][..], "# xdu: "),
        ("xon", &["--help-llm"][..], "# xon: "),
        ("xq", &["--help-llm"][..], "# xq: "),
        ("xsum", &["--help-llm"][..], "# xsum: "),
        ("xs", &["--help-llm"][..], "# xs: "),
        ("xt", &["--help-llm"][..], "# xt: "),
        ("xtop", &["--help-llm"][..], "# xtop: "),
    ] {
        let by_link = stdout(&run(&bin.join(tool), args, dir.path()));
        assert!(by_link.starts_with(expect), "{tool} by its link: {by_link}");
        let mut named = vec![tool];
        named.extend_from_slice(args);
        let by_name = stdout(&run(Path::new(EXE), &named, dir.path()));
        assert_eq!(by_name, by_link, "xcalibur {tool}");
    }

    let own = stdout(&run(Path::new(EXE), &["--help-llm"], dir.path()));
    assert!(own.starts_with("# xcalibur: "), "{own}");

    let unknown = run(Path::new(EXE), &["xxplorer"], dir.path());
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
}

#[test]
fn a_reader_that_stops_early_is_no_failure() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--install-links", "bin"][..],
        &["--help"],
        &["--version"],
        &["--help-llm"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(EXE)
            .args(args)
            .current_dir(dir.path())
            .stdout(writer)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    }
    assert!(dir.path().join("bin/xtop").is_symlink());
}

#[test]
fn xs_copies_locally_through_the_one_binary() {
    // A local copy runs this executable again as its --server peer: XCALIBUR_TOOL keeps it xs.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/sub")).unwrap();
    std::fs::write(dir.path().join("src/a"), vec![7u8; 100_000]).unwrap();
    std::fs::write(dir.path().join("src/sub/b"), b"hi\n").unwrap();
    let output = run(Path::new(EXE), &["xs", "-a", "src/", "dst/"], dir.path());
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

#[test]
fn xon_stages_with_the_multicall_xs_peer_and_cleans_remote_scratch() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let bin = dir.join("bin");
    stdout(&run(
        Path::new(EXE),
        &["--install-links", bin.to_str().unwrap()],
        dir,
    ));
    let hosts = dir.join("hosts.toml");
    std::fs::write(&hosts, "[[host]]\nname = \"worker\"\nssh = \"worker\"\n").unwrap();
    let ssh = dir.join("ssh stand-in");
    std::fs::write(&ssh, "#!/bin/sh\n[ \"$1\" = '-F' ] && shift 2\n[ \"$1\" = '-T' ] && shift\n[ \"$1\" = '--' ] && shift\n[ \"$1\" = worker ] || exit 99\nshift\nexec /bin/sh -c \"$*\"\n").unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let job = dir.join("task");
    std::fs::write(&job, "#!/bin/sh\npwd > \"$1\"; cat input; exit 7\n").unwrap();
    std::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.join("input"), "bytes from xs-engine\n").unwrap();
    let marker = dir.join("remote-directory");
    let result = Command::new(EXE)
        .current_dir(dir)
        .env_remove("XCALIBUR_TOOL")
        .env("XCAL_SSH", &ssh)
        .env("XCAL_HOSTS", &hosts)
        .env("XDG_RUNTIME_DIR", dir)
        .env("XCAL_XON_REMOTE_XS_RS", bin.join("xs-rs"))
        .args([
            "xon", "worker", "--put", "task", "--put", "input", "--", "./task",
        ])
        .arg(&marker)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(7), "{result:?}");
    assert_eq!(result.stdout, b"== worker ==\nbytes from xs-engine\n");
    let remote_dir = std::fs::read_to_string(marker).unwrap();
    assert!(!Path::new(remote_dir.trim_end()).exists(), "{remote_dir}");
}
