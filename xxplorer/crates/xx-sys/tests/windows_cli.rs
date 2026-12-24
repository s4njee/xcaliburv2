//! WIN-S02: native argv, without connecting to the path or starting GPUI.
#![cfg(windows)]

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Component, Path, PathBuf, Prefix},
    process::Command as Process,
};
use xx_sys::{
    windows_cli::{Command, parse},
    windows_instance::OpenTarget,
};

fn args<const N: usize>(args: [&str; N]) -> impl Iterator<Item = OsString> {
    args.into_iter().map(OsString::from)
}

#[test]
fn launcher_argv_table() -> io::Result<()> {
    for (argv, target, select, expected) in [
        (
            &[r"C:\Projects"][..],
            OpenTarget::Current,
            false,
            r"\\?\C:\Projects",
        ),
        (
            &["--new-window", "file:///C:/Photos/a%20b"],
            OpenTarget::Window,
            false,
            r"\\?\C:\Photos\a b",
        ),
        (
            &[
                "--new-tab",
                "--select",
                "file://server/share/Snow%20Day.avi",
            ],
            OpenTarget::Tab,
            true,
            r"\\?\UNC\server\share\Snow Day.avi",
        ),
        (
            &[r"\\server\share\a", "--select"],
            OpenTarget::Current,
            true,
            r"\\?\UNC\server\share\a",
        ),
    ] {
        let Command::Open(open) = parse(argv.iter().copied().map(OsString::from))? else {
            panic!("{argv:?} did not open");
        };
        assert_eq!((open.target, open.select), (target, select), "{argv:?}");
        assert_eq!(open.paths, [PathBuf::from(expected)], "{argv:?}");
        assert!(open.disk_usage.is_none());
    }
    assert_eq!(parse(args(["--locations"]))?, Command::Locations);
    for argv in [
        &["--locations", r"C:\projects"][..],
        &["--select"],
        &["--select", r"C:\"],
        &["--select", "file://server/share"],
        &["--unknown"],
        &["-"],
        &["file://server"],
        &[r"\\.\PhysicalDrive0"],
        &[r"C:\file:stream"],
    ] {
        assert_eq!(
            parse(argv.iter().copied().map(OsString::from))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput,
            "{argv:?}"
        );
    }

    let Command::Open(fallback) = parse(args(["--new-window"]))? else {
        panic!("the fallback should open a window");
    };
    assert_eq!(fallback.target, OpenTarget::Window);
    assert_eq!(fallback.paths, [xx_core::windows_listing::start_folder()?]);

    let paths = parse(args(["--new-tab", r"C:\one", r"\\server\share\two"]))?;
    assert!(matches!(paths, Command::Open(open) if open.paths.len() == 2));
    Ok(())
}

#[test]
fn caller_drive_context_and_native_units_are_resolved_before_forwarding() -> io::Result<()> {
    const CHILD: &str = "XXPLORER_WIN_S02_ARGV_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let cwd = std::env::current_dir()?;
        let Some(Component::Prefix(prefix)) = cwd.components().next() else {
            panic!("no drive prefix in {cwd:?}");
        };
        let Prefix::Disk(drive) = prefix.kind() else {
            panic!("not a DOS drive in {cwd:?}");
        };
        let raw = OsString::from_wide(&[b'a' as u16, 0xd800]);
        let mut relative = OsString::from(format!("{}:", char::from(drive)));
        relative.push(&raw);
        let Command::Open(open) = parse([OsString::from("--select"), relative])? else {
            panic!("drive-relative argument did not open");
        };
        let wanted = xx_core::windows_path::resolve_folder_argument(&cwd.join(raw))?;
        assert!(open.select);
        assert_eq!(open.paths, [wanted]);

        let Command::Open(literal) = parse(args(["--", "--new-tab"]))? else {
            panic!("literal argument did not open");
        };
        assert_eq!(literal.target, OpenTarget::Current);
        assert_eq!(
            literal.paths[0].file_name(),
            Path::new("--new-tab").file_name()
        );

        let bad_option = OsString::from_wide(&[b'-' as u16, b'-' as u16, 0xd801]);
        assert!(parse([bad_option]).is_err());
        return Ok(());
    }
    let run = Process::new(std::env::current_exe()?)
        .args([
            "--exact",
            "caller_drive_context_and_native_units_are_resolved_before_forwarding",
        ])
        .env(CHILD, "1")
        .current_dir(std::env::temp_dir())
        .output()?;
    assert!(
        run.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    Ok(())
}
