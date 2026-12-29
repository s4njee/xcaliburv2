#![cfg(windows)]

use std::path::{Component, PathBuf, Prefix};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use xx_sys::dbus::{OpenTarget, Request};
use xx_sys::windows_app::{Instance, Service};

#[test]
fn opening_arguments_reach_the_running_instance_as_native_paths() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = xx_core::paths::canonicalize(dir.path()).unwrap();
    let Some(Component::Prefix(prefix)) = cwd.components().next() else {
        panic!("the test needs a drive-based temporary folder");
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        panic!("the test needs a drive-based temporary folder");
    };
    let drive_relative = format!("{}:one two.txt", char::from(drive));
    let key = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let instance = Instance::for_test(Service::Browser, key).unwrap();
    let (tx, rx) = async_channel::unbounded();
    let _running = instance
        .launch(&[], tx, Default::default())
        .unwrap()
        .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_xxplorer"))
            .current_dir(&cwd)
            .env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .env_remove("XXPLORER_MULTI_INSTANCE")
            .args(args)
            .output()
            .unwrap()
    };

    let cases: &[(&[&str], PathBuf, OpenTarget, bool)] = &[
        (
            &["plain folder"],
            cwd.join("plain folder"),
            OpenTarget::Current,
            false,
        ),
        (
            &["--new-tab", "--select", &drive_relative],
            cwd.join("one two.txt"),
            OpenTarget::Tab,
            true,
        ),
        (
            &[
                "--new-window",
                "file://server/shared%20folder/%E9%9B%AA%23x",
            ],
            PathBuf::from(r"\\server\shared folder\雪#x"),
            OpenTarget::Window,
            false,
        ),
        (
            &["file:///C:/one%20two.txt", "--select"],
            PathBuf::from(r"C:\one two.txt"),
            OpenTarget::Current,
            true,
        ),
        (
            &[r#"C:""#],
            PathBuf::from(r"C:\"),
            OpenTarget::Current,
            false,
        ),
    ];
    for (args, path, target, select) in cases {
        let output = run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert_eq!(
            rx.try_recv().unwrap(),
            Request::Open {
                paths: vec![path.clone()],
                select: *select,
                target: *target,
                activation_token: None,
            },
            "{args:?}"
        );
    }
    let output = run(&["file://user:example-password@server/share"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr.contains("expected a local drive or UNC file URI"));
    assert!(!stderr.contains("example-password"));
    assert_eq!(run(&[r#"C:\not-a-drive-root""#]).status.code(), Some(2));
    assert_eq!(run(&[r"\\.\PhysicalDrive0"]).status.code(), Some(2));
    assert!(rx.is_empty());
}
