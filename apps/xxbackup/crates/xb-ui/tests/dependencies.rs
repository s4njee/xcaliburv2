//! Check the resolved graph, including transitive dependencies and optional features.
use std::process::Command;

fn dependencies(packages: &[&str]) -> Vec<String> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["tree", "--locked", "--all-features", "--prefix", "none"]);
    for package in packages {
        cargo.args(["-p", package]);
    }
    let output = cargo.output().expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

#[test]
fn headless_crates_do_not_pull_in_the_gui() {
    let packages = dependencies(&[
        "xb-console",
        "xb-core",
        "xb-format",
        "xb-fuse",
        "xb-proto",
        "xb-store",
        "xxbackup",
        "xxbackupd",
    ]);
    for name in packages {
        assert!(
            !name.starts_with("gpui") && !name.starts_with("mkit") && name != "xb-ui",
            "GUI dependency in a headless crate: {name}"
        );
    }
}

#[test]
fn desktop_uses_the_protocol_without_linking_the_engine() {
    let packages = dependencies(&["xxbackup-desktop"]);
    assert!(packages.iter().any(|name| name == "xb-proto"));
    for name in packages {
        assert!(
            !matches!(
                name.as_str(),
                "xb-core" | "xb-store" | "xb-format" | "xc-core" | "xs-engine" | "xs-wire"
            ),
            "engine dependency in the desktop: {name}"
        );
    }
}
