use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[path = "support/signing.rs"]
mod signing;

const XC: &str = env!("CARGO_BIN_EXE_xc");
const COMMANDS: &[&str] = &[
    "create",
    "verify",
    "sign",
    "key",
    "rekey",
    "manifest",
    "convert",
    "recompress",
    "append",
    "add",
    "rm",
    "mv",
    "grep",
    "diff",
    "find",
    "sum",
    "catalog",
    "desktop",
    "list",
    "info",
    "cat",
    "view",
    "browse",
    "extract",
    "compress",
    "decompress",
    "test",
    "worker",
    "config",
    "doctor",
    "help",
];

fn command() -> Command {
    let mut cmd = Command::new(XC);
    cmd.env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .env("PATH", "/dev/null")
        .env_remove("COLUMNS");
    cmd
}

fn text(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn help(args: &[&str]) -> String {
    text(command().args(args).output().unwrap())
}

#[test]
fn short_and_long_help_snapshots() {
    let mut actual = String::new();
    for name in std::iter::once(None).chain(COMMANDS.iter().copied().map(Some)) {
        let args = |option| name.into_iter().chain([option]).collect::<Vec<_>>();
        let long = help(&args("--help"));
        assert!(long.contains("Examples:"));
        let topic_args = ["help"].into_iter().chain(name).collect::<Vec<_>>();
        assert_eq!(help(&topic_args), long);
        let mut views = Vec::new();
        if name != Some("list") {
            let short = help(&args("-h"));
            assert!(!short.contains("Examples:"));
            views.push(("-h", short));
        }
        views.push(("--help", long));
        for (option, output) in views {
            let title = name.map_or_else(|| "xc".to_owned(), |name| format!("xc {name}"));
            writeln!(actual, "[{title} {option}]").unwrap();
            // clap may indent blank lines. Keep the visible content in the snapshot.
            for line in output.lines() {
                writeln!(actual, "{}", line.trim_end()).unwrap();
            }
            actual.push('\n');
        }
    }
    if std::env::var_os("XC_BLESS").is_some() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/help.txt");
        fs::write(path, &actual).unwrap();
        return;
    }
    assert_eq!(actual, include_str!("snapshots/help.txt"));
}

#[test]
fn topic_help_snapshots() {
    let mut actual = String::new();
    for topic in ["formats", "levels", "presets"] {
        writeln!(actual, "[xc help {topic}]\n{}", help(&["help", topic])).unwrap();
    }
    let mut expected = include_str!("snapshots/help-topics.txt").to_owned();
    if cfg!(feature = "experimental-bzip3") {
        expected = expected.replace("no (needs the experimental-bzip3 feature)", "yes");
        expected = expected.replace(
            "\nThis build can't write bzip3. It needs the experimental-bzip3 feature.\n",
            "",
        );
    }
    if !cfg!(feature = "rar-create") {
        expected = expected.replace(
            "no (needs rar on PATH)",
            "no (needs the rar-create feature)",
        );
    }
    if !cfg!(feature = "libarchive") {
        let unavailable = "no (needs the libarchive feature)";
        let zip = "    Create: yes\n    List/extract: yes\n    Info/cat: yes\n  7z";
        expected = expected.replace(zip, &format!("    Create: {unavailable}\n    List/extract: {unavailable}\n    Info/cat: yes\n  7z"));
        let seven_zip = "    Create: yes\n    List/extract: yes\n    Info/cat: yes\n    Creation is buffered before writing to stdout.\n  RAR";
        expected = expected.replace(seven_zip, &format!("    Create: {unavailable}\n    List/extract: {unavailable}\n    Info/cat: {unavailable}\n  RAR"));
        let rar = "    List/extract: yes\n    Info/cat: yes\n\nList/extract accept";
        expected = expected.replace(rar, &format!("    List/extract: {unavailable}\n    Info/cat: {unavailable}\n\nList/extract accept"));
    }
    assert_eq!(actual, expected);
}

fn setup(root: &Path, archive: bool) {
    fs::create_dir_all(root.join("project/src")).unwrap();
    fs::write(root.join("project/README.md"), "project readme\n").unwrap();
    fs::write(root.join("project/src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("notes.txt"), "release notes\n").unwrap();
    fs::create_dir_all(root.join("build/out")).unwrap();
    fs::write(root.join("build/out/app"), "program").unwrap();
    fs::write(root.join("build/LICENSE"), "terms").unwrap();
    fs::write(root.join("input.log"), "sample log line\n").unwrap();
    if archive {
        for args in [
            &[
                "create",
                "backup.tar.zst",
                "project",
                "--checksum",
                "--progress=never",
            ][..],
            &[
                "create",
                "backup.tar.gz",
                "project",
                "--checksum",
                "--progress=never",
            ],
            &["compress", "input.log", "input.log.xz"],
            &["compress", "input.log", "input.log.gz"],
        ] {
            text(command().current_dir(root).args(args).output().unwrap());
        }
    }
}

#[test]
fn preset_commands_work_in_this_build() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), false);
    let help = help(&["help", "presets"]);
    let mut count = 0;
    for line in help.lines().filter_map(|line| line.strip_prefix("  xc ")) {
        text(
            command()
                .current_dir(dir.path())
                .args(line.split_whitespace())
                .output()
                .unwrap(),
        );
        count += 1;
    }
    assert_eq!(count, 3);
}

#[test]
fn level_measurements_match_the_recorded_sweep() {
    let table = help(&["help", "levels"]);
    let csv = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench/results/codecs-csearchv3.csv"),
    )
    .unwrap();
    let mut count = 0;
    for line in table.lines().filter(|line| line.starts_with("  tar.")) {
        let fields: Vec<_> = line.split_whitespace().collect();
        let (codec, setting) = match fields[0] {
            "tar.zst" => ("zstd", format!("-{}", fields[1])),
            "tar.xz" => ("xz", format!("-{}", fields[1])),
            "tar.bz3" => ("xc-bzip3", format!("--level {}", fields[1])),
            format => panic!("no benchmark source for {format}"),
        };
        let row = csv
            .lines()
            .skip(1)
            .map(|line| line.split(',').collect::<Vec<_>>())
            .find(|row| row[0] == codec && row[1] == setting)
            .expect("benchmark row");
        let ratio: f64 = row[5].parse().unwrap();
        let seconds: f64 = row[6].parse().unwrap();
        assert_eq!(fields[2], format!("{ratio:.2}×"));
        assert_eq!(fields[3], format!("{seconds:.1}"));
        count += 1;
    }
    assert_eq!(count, 6);
}

#[test]
fn every_help_example_runs_as_printed() {
    for name in std::iter::once(None).chain(COMMANDS.iter().copied().map(Some)) {
        if name == Some("browse") {
            // This command needs a controlling terminal. Its examples are
            // exercised by the browser PTY test.
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        setup(root, name.is_some());
        if name == Some("create") {
            signing::signing_keys(root, "release");
        }
        if name == Some("sign") {
            signing::signing_keys(root, "release");
            text(
                command()
                    .current_dir(root)
                    .args([
                        "create",
                        "backup.tar.zst",
                        "project",
                        "--manifest",
                        "--overwrite",
                    ])
                    .output()
                    .unwrap(),
            );
        }
        if name == Some("find") {
            fs::copy(root.join("notes.txt"), root.join("project/renamed.txt")).unwrap();
            for archive in ["backup.tar.zst", "backup.tar.gz"] {
                let args = ["create", archive, "project", "--manifest", "--overwrite"];
                text(command().current_dir(root).args(args).output().unwrap());
            }
        }
        if matches!(name, Some("rekey" | "convert" | "verify")) {
            fs::create_dir(root.join("backups")).unwrap();
            for args in [
                &["key", "new", "laptop"][..],
                &["key", "new", "new-laptop"],
                &["create", "backup.zip", "project"],
                &[
                    "create",
                    "backups/1.tar.zst.age",
                    "project",
                    "-r",
                    "new-laptop",
                    "--manifest",
                ],
            ] {
                let output = command()
                    .env("XDG_DATA_HOME", root.join("data"))
                    .current_dir(root)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
            }
            if name != Some("convert") {
                fs::copy(
                    root.join("backups/1.tar.zst.age"),
                    root.join("private.tar.zst.age"),
                )
                .unwrap();
            }
        }
        let output = help(&name.into_iter().chain(["--help"]).collect::<Vec<_>>());
        let examples = output
            .split_once("Examples:\n")
            .unwrap()
            .1
            .split_once("\nSee also:")
            .unwrap()
            .0;
        let mut count = 0;
        for block in examples
            .split("\n  xc ")
            .filter(|block| !block.trim().is_empty())
        {
            let lines = block.trim().lines().collect::<Vec<_>>();
            let first = lines[0];
            let command_line = if first.starts_with("xc ") {
                first.to_owned()
            } else {
                format!("xc {first}")
            };
            let actual = if name == Some("worker") {
                let mut child = command()
                    .current_dir(root)
                    .args(command_line.split_whitespace().skip(1))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut stdin = child.stdin.take().unwrap();
                for line in &lines[1..] {
                    writeln!(stdin, "{}", line.trim()).unwrap();
                }
                // Keep the pipe open while collecting the result, just as a GUI does.
                let output = child.wait_with_output().unwrap();
                drop(stdin);
                let output = text(output);
                let last: serde_json::Value =
                    serde_json::from_str(output.lines().last().unwrap()).unwrap();
                assert_eq!(last["result"]["status"], "succeeded", "{output}");
                output
            } else {
                assert_eq!(lines.len(), 1, "{block}");
                let output = Command::new("/bin/sh")
                    .env("XC", XC)
                    .env("PATH", "/dev/null")
                    .env("LC_ALL", "C")
                    .env("XDG_CACHE_HOME", root.join("cache"))
                    .env("XDG_DATA_HOME", root.join("data"))
                    .env("XDG_CONFIG_HOME", root.join("config"))
                    .current_dir(root)
                    .args([
                        "-ec",
                        &format!("xc() {{ \"$XC\" \"$@\"; }}\n{command_line}"),
                    ])
                    .output()
                    .unwrap();
                if matches!(name, Some("convert" | "recompress")) {
                    assert!(output.status.success(), "{command_line}: {output:?}");
                    assert!(
                        String::from_utf8_lossy(&output.stderr)
                            .lines()
                            .all(|line| line.starts_with("xc: warning: ")),
                        "{command_line}: {output:?}"
                    );
                    String::from_utf8(output.stdout).unwrap()
                } else {
                    text(output)
                }
            };
            if command_line.contains("| xc list") {
                assert!(
                    actual.contains("project/README.md"),
                    "{command_line}: {actual}"
                );
            }
            count += 1;
        }
        assert!(
            count >= 2 && (name.is_none() || count <= 4),
            "{name:?}: {count}"
        );
        match name {
            Some("extract") => assert_eq!(
                fs::read(root.join("contents/README.md")).unwrap(),
                b"project readme\n"
            ),
            Some("decompress") => assert_eq!(
                fs::read(root.join("restored-from-pipe.log")).unwrap(),
                b"sample log line\n"
            ),
            _ => {}
        }
    }
}

/// `--help-llm` (backlog-LLM.md, LLM-D2).
#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_xc"))
        .arg("--help-llm")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xc: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
