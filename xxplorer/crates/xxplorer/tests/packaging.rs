//! `scripts/install-system.sh`, which the Arch packages are made with (PLAN-PKG).
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const PROGRAMS: [&str; 5] = [
    "xxplorer",
    "xxplorer-thumbnailer",
    "xxdu",
    "xximg",
    "xxplorer-mount-helper",
];

#[test]
fn a_package_has_every_file_where_the_others_look_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let release = dir.path().join("target/release");
    fs::create_dir_all(&release).unwrap();
    for program in PROGRAMS {
        fs::write(release.join(program), program).unwrap();
    }
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let package = dir.path().join("a package");
    let done = Command::new("bash")
        .arg(project.join("scripts/install-system.sh"))
        .arg(&package)
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .status()
        .unwrap();
    assert!(done.success());

    // Nothing outside /usr.
    let top: Vec<_> = fs::read_dir(&package).unwrap().flatten().collect();
    assert_eq!(top.len(), 1);
    let usr = package.join("usr");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    for program in &PROGRAMS[..4] {
        assert_eq!(mode(&usr.join("bin").join(program)), 0o755);
    }

    // The policy and the D-Bus service name programs that are there.
    let named = |text: &str, before: &str, after: &str| {
        let rest = text.split_once(before).unwrap().1;
        package.join(rest.split_once(after).unwrap().0.trim_start_matches('/'))
    };
    let policy = usr.join("share/polkit-1/actions/dev.xxplorer.mount-helper.policy");
    let policy = fs::read_to_string(policy).unwrap();
    let helper = named(&policy, "policykit.exec.path\">", "<");
    assert_eq!(mode(&helper), 0o755, "{}", helper.display());
    let service = usr.join("share/dbus-1/services/dev.xxplorer.Xxplorer.service");
    let service = fs::read_to_string(service).unwrap();
    assert!(named(&service, "Exec=", " ").is_file());

    // Each menu entry's icon and program. Disk Imager has no entry yet.
    let entries: Vec<_> = fs::read_dir(usr.join("share/applications"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        let text = fs::read_to_string(entry.path()).unwrap();
        let value = |key: &str| {
            let line = text.lines().find_map(|line| line.strip_prefix(key));
            line.unwrap().split(' ').next().unwrap().to_owned()
        };
        assert!(usr.join("bin").join(value("Exec=")).is_file());
        let icon = format!("share/icons/hicolor/48x48/apps/{}.png", value("Icon="));
        assert!(usr.join(icon).is_file());
    }
}
