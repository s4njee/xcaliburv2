//! What xct says about command lines that GNU tar 1.35 refuses (XCT-2).

use std::process::Command;

const MODES: &str = "'-Acdtrux', '--delete' or";

#[test]
fn refused_command_lines_say_what_gnu_tar_says() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "contents").unwrap();
    let none = format!("You must specify one of the {MODES} '--test-label' options");
    let two = format!("You may not specify more than one {MODES}  '--test-label' option");
    let clamp = "--clamp-mtime needs a date specified using --mtime";
    let no_folder = ": Cannot open: No such file or directory";
    let cases: &[(&[&str], &str, bool)] = &[
        (&["-f", "a.tar"], &none, true),
        (&["-c", "-x", "-f", "a.tar"], &two, true),
        (&["--delete", "-t", "-f", "a.tar"], &two, true),
        (
            &["-cf", "new.tar", "--occurrence", "file"],
            "'--occurrence' cannot be used with '-c'",
            true,
        ),
        (
            &["-rf", "a.tar", "-K", "x", "file"],
            "'--starting-file' cannot be used with '-r'",
            true,
        ),
        (&["-tf", "a.tar", "--clamp-mtime"], clamp, true),
        (&["-xf", "a.tar", "--clamp-mtime"], clamp, true),
        (
            &["-cf", "new.tar", "--format=x", "file"],
            "x: Invalid archive format",
            true,
        ),
        (
            &["-cf", "new.tar", "--level=x", "file"],
            "Invalid incremental level value",
            true,
        ),
        (
            &["-cf", "new.tar", "--sparse-version=x", "file"],
            "Invalid sparse version value",
            true,
        ),
        (
            &["-tf", "a.tar", "--occurrence=x", "file"],
            "x: Invalid number",
            false,
        ),
        (
            &["-tf", "a.tar", "--checkpoint=x"],
            "--checkpoint value is not an integer",
            false,
        ),
        (&["-cf", "new.tar", "-C", "", "file"], no_folder, false),
        (&["-xf", "a.tar", "--directory="], no_folder, false),
        (
            &["-cf", "new.tar", "--sort=size", "file"],
            "invalid argument 'size' for '--sort'\nValid arguments are:\n  - 'none'\n  - 'name'\n  - 'inode'",
            false,
        ),
        (
            &["-cf", "new.tar", "--hole-detection=x", "file"],
            "invalid argument 'x' for '--hole-detection'\nValid arguments are:\n  - 'raw'\n  - 'seek'",
            false,
        ),
    ];
    let run = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xct"));
        command
            .args(args)
            .current_dir(dir.path())
            .env_remove("TAR_OPTIONS");
        command.output().unwrap()
    };
    assert!(run(&["-cf", "a.tar", "file"]).status.success());
    for (args, message, try_help) in cases {
        let output = run(args);
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {err}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(
            err.starts_with(&format!("xct: {message}\n")),
            "{args:?}: {err}"
        );
        assert_eq!(
            err.contains("Try 'xct --help'"),
            *try_help,
            "{args:?}: {err}"
        );
        assert!(!dir.path().join("new.tar").exists(), "{args:?}");
    }
    // GNU tar takes this too: there is nothing to do for it.
    assert!(
        run(&["-G", "--delete", "-f", "a.tar", "file"])
            .status
            .success()
    );
}

/// Dates and the times that GNU tar 1.35 stores for them in Chicago, shown in UTC. None is a date
/// that it can't read.
const DATES: &[(&str, Option<&str>)] = &[
    ("2020-1-2", Some("2020-01-02 06:00:00")),
    ("20200102", Some("2020-01-02 06:00:00")),
    ("2020-01-02 03:04:05.5", Some("2020-01-02 09:04:05.5")),
    ("2020-01-02T03:04:05Z", Some("2020-01-02 03:04:05")),
    ("2020-01-02T03:04:05+0200", Some("2020-01-02 01:04:05")),
    ("2020-01-02 03:04 EST", Some("2020-01-02 08:04:00")),
    ("2020-01-02 03:04 CEST", Some("2020-01-02 01:04:00")),
    ("2020-01-02 03:04 A", Some("2020-01-02 02:04:00")),
    ("1/2/2020", Some("2020-01-02 06:00:00")),
    ("1/2/20", Some("2020-01-02 06:00:00")),
    ("2-Jan-20", Some("2020-01-02 06:00:00")),
    ("Jan 2, 2020", Some("2020-01-02 06:00:00")),
    ("Jan 2 2020 5:06pm", Some("2020-01-02 23:06:00")),
    ("Jan 2 2020 12am", Some("2020-01-02 06:00:00")),
    (
        "Thu, 2 Jan 2020 03:04:05 +0100",
        Some("2020-01-02 02:04:05"),
    ),
    ("@1577934245.25", Some("2020-01-02 03:04:05.25")),
    ("@-5", Some("1969-12-31 23:59:55")),
    ("2020-01-31 1 month", Some("2020-03-02 06:00:00")),
    ("2020-01-02 next year", Some("2021-01-02 06:00:00")),
    ("2020-01-02 1 day ago", Some("2020-01-01 06:00:00")),
    ("2020-01-02 03:04 -2 hours", Some("2020-01-02 06:04:00")),
    ("2020-01-02 fortnight", Some("2020-01-16 06:00:00")),
    ("2020-01-02 third day", Some("2020-01-05 06:00:00")),
    ("2020-01-02 noon", None),
    ("2020-01-02 monday", Some("2020-01-02 06:00:00")),
    ("2020-01-02 last friday", Some("2020-01-02 06:00:00")),
    ("2020-01-02 2 monday", Some("2020-01-02 06:00:00")),
    ("2020-01-02 (comment) 03:04", Some("2020-01-02 09:04:00")),
    ("69-01-01", Some("1969-01-01 06:00:00")),
    ("68-01-01", Some("2068-01-01 06:00:00")),
    ("9999-12-31", Some("9999-12-31 06:00:00")),
    ("20200102T030405Z", None),
    (r#"TZ="Asia/Tokyo" 2020-07-01"#, Some("2020-06-30 15:00:00")),
    ("2020-07-01", Some("2020-07-01 05:00:00")),
    ("2020-03-08 02:30", None),
    (
        "2020-01-02 1 year 2 months 3 days ago",
        Some("2021-02-27 06:00:00"),
    ),
    ("2020-01-02 03:04 +0530 1 day", Some("2020-01-02 21:34:00")),
    ("2020-01-02 +1.5 sec", Some("2020-01-02 06:00:01.5")),
    ("epoch", None),
    ("2020-13-01", None),
    ("2020-02-30", None),
    ("2020-01-02 25:00", None),
    ("2020-01-02 13pm", None),
    ("2020-W01-2", None),
];

#[test]
fn dates_mean_what_they_mean_to_gnu_tar() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f"), "x").unwrap();
    let run = |zone: &str, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xct"));
        command.args(args).current_dir(dir.path());
        command.env_remove("TAR_OPTIONS").env("TZ", zone);
        let output = command.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        assert!(output.status.success(), "{args:?}");
        (text(output.stdout), text(output.stderr))
    };
    for (date, expected) in DATES {
        let mtime = format!("--mtime={date}");
        let args = ["-cf", "a.tar", "--format=pax", &mtime, "f"];
        let (_, err) = run("America/Chicago", &args);
        let unknown = err.contains("for unknown date format");
        assert_eq!(unknown, expected.is_none(), "{date}: {err}");
        if let Some(expected) = expected {
            let (list, _) = run("UTC0", &["-tvf", "a.tar", "--full-time"]);
            let words: Vec<_> = list.split_whitespace().collect();
            assert_eq!(words[3..5].join(" "), *expected, "{date}");
        }
    }
}
