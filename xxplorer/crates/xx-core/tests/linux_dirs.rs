//! WIN-C02 regression guard for the pre-port Linux storage layout.
#![cfg(target_os = "linux")]

use std::{env, io, path::PathBuf, process::Command};
use xx_core::paths;

const CASE: &str = "XX_C02_LINUX_XDG_CASE";
const XDG: [&str; 4] = [
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];
const COMPONENTS: [&str; 4] = ["config", "data", "state", "cache"];

#[test]
fn linux_layout_in_child() {
    let Ok(case) = env::var(CASE) else {
        return;
    };
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let [config, data, state, cache] = match case.as_str() {
        "override" => COMPONENTS.map(|name| home.join("explicit").join(name)),
        "unset" | "empty" => {
            [".config", ".local/share", ".local/state", ".cache"].map(|name| home.join(name))
        }
        _ => panic!("unexpected XDG test case"),
    };
    assert_eq!(paths::home(), home);
    assert_eq!(paths::config_home(), config);
    assert_eq!(paths::data_home(), data);
    assert_eq!(paths::state_home(), state);
    assert_eq!(paths::cache_home(), cache);
    assert_eq!(
        xx_core::keymap::default_file(),
        config.join("xxplorer/keymap.toml")
    );
    assert_eq!(xx_core::logs::folder(), state.join("xxplorer/logs"));
    assert!(
        !home.exists(),
        "resolving paths must not create directories"
    );
}

#[test]
fn linux_layout_preserves_xdg_overrides_and_home_defaults() -> io::Result<()> {
    let sandbox = tempfile::tempdir()?;
    let home = sandbox.path().join("home");
    let exe = env::current_exe()?;
    for case in ["unset", "empty", "override"] {
        let mut child = Command::new(&exe);
        child
            .args(["--exact", "linux_layout_in_child"])
            .env(CASE, case)
            .env("HOME", &home)
            .env("APPDATA", sandbox.path().join("roaming"))
            .env("LOCALAPPDATA", sandbox.path().join("local"));
        for (key, name) in XDG.into_iter().zip(COMPONENTS) {
            match case {
                "override" => child.env(key, home.join("explicit").join(name)),
                "empty" => child.env(key, ""),
                _ => child.env_remove(key),
            };
        }
        let result = child.output()?;
        assert!(
            result.status.success(),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert!(!home.exists());
    Ok(())
}
