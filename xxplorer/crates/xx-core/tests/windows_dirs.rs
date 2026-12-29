//! WIN-C02. Query the real layout, and poison old environment overrides in an isolated process.
#![cfg(windows)]

use std::{env, io, path::PathBuf, process::Command};
use xx_core::dirs::windows::{
    cache_dir, config_file, jobs_dir, local_app_dir, logs_dir, profile, roaming_app_dir,
};
use xx_core::paths;
use xx_winapi::known_folders::KnownFolder;

#[test]
fn windows_layout_uses_the_known_folders() -> io::Result<()> {
    let roaming = KnownFolder::RoamingAppData.path()?.join("xxplorer");
    let local = KnownFolder::LocalAppData.path()?.join("xxplorer");
    assert_eq!(profile()?, KnownFolder::Profile.path()?);
    assert_eq!(roaming_app_dir()?, roaming);
    assert_eq!(config_file()?, roaming.join("config.toml"));
    assert_eq!(local_app_dir()?, local);
    assert_eq!(jobs_dir()?, local.join("jobs"));
    assert_eq!(cache_dir()?, local.join("cache"));
    assert_eq!(logs_dir()?, local.join("logs"));
    assert_eq!(paths::home(), profile()?);
    assert_eq!(paths::config_home().join("xxplorer"), roaming);
    assert_eq!(paths::data_home().join("xxplorer"), roaming);
    assert_eq!(paths::state_home().join("xxplorer"), local);
    assert_eq!(paths::cache_home(), cache_dir()?);
    assert_eq!(xx_core::keymap::default_file(), roaming.join("keymap.toml"));
    assert_eq!(xx_core::logs::folder(), logs_dir()?);
    if let Some(expected) = env::var_os("XX_C02_EXPECT_ROAMING") {
        assert_eq!(roaming, PathBuf::from(expected));
        assert_eq!(
            local,
            PathBuf::from(env::var_os("XX_C02_EXPECT_LOCAL").unwrap())
        );
    }
    Ok(())
}

#[test]
fn raw_appdata_and_xdg_variables_do_not_redirect_the_windows_layout() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let fake = temp.path().join("must-not-be-created");
    let mut child = Command::new(env::current_exe()?);
    child
        .args(["--exact", "windows_layout_uses_the_known_folders"])
        .env("XX_C02_EXPECT_ROAMING", roaming_app_dir()?)
        .env("XX_C02_EXPECT_LOCAL", local_app_dir()?);
    for key in [
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        child.env(key, &fake);
    }
    let output = child.output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fake.exists());
    Ok(())
}
