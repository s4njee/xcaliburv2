//! The editable settings exposed by `xv config`.

use std::{
    fs::{self, OpenOptions},
    io,
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item, Table, TableLike};
use xv_ctl::shortcuts::SHORTCUTS;

use crate::{
    cli::ConfigAction,
    config::{Config, Paths, ViewerProfile, create_private_dir, write_private},
    exit::{Code, fail},
};

pub fn viewer_values(profile: &ViewerProfile) -> Result<Value> {
    let mut values = serde_json::to_value(&profile.settings)?;
    values["mode"] = profile.mode.name().into();
    for (key, fallback) in [
        ("fps", "display refresh (60 fps fallback)"),
        ("display", "server default"),
        ("audio_device", "system default"),
    ] {
        if values[key].is_null() {
            values[key] = fallback.into();
        }
    }
    Ok(values)
}

const VIEWER: &[&str] = &[
    "mode",
    "scaling",
    "codec",
    "fps",
    "audio",
    "audio_device",
    "clipboard",
    "clipboard_background",
    "instant_replay",
    "keymap",
    "gamepads",
    "menu_buttons",
    "menu_hold_ms",
    "bitrate",
    "bit_depth",
    "fullscreen",
    "view_only",
    "immediate",
    "audio_buffer_ms",
    "replay_folder",
    "display",
    "launch_app",
    "mic",
];
const SERVER: &[&str] = &[
    "port",
    "name",
    "view_only",
    "audio",
    "clipboard",
    "lock_on_leave",
    "files_folder",
];

#[derive(Serialize)]
struct Field {
    value: Value,
    source: String,
    overridden: bool,
    editable: bool,
}

pub fn run(paths: &Paths, action: &ConfigAction, host: Option<&str>) -> Result<()> {
    let path = paths.config_file();
    match action {
        ConfigAction::Path => println!("{}", json!(path)),
        ConfigAction::Show => println!("{}", show(&Config::load(&path)?, host)?),
        ConfigAction::Set { key, value } => {
            let value = value
                .parse::<toml_edit::Value>()
                .map_err(|_| fail(Code::Usage, "expected a TOML value"))?;
            edit(&path, host, key, Some(value))?;
        }
        ConfigAction::Reset { key } => edit(&path, host, key, None)?,
    }
    Ok(())
}

fn show(config: &Config, host: Option<&str>) -> Result<Value> {
    let scope = host.map_or_else(|| "[viewer]".into(), |host| format!("[hosts.{host}]"));
    let profile = match host {
        Some(host) => config.viewer_profile(host, None),
        // All machines edits the base settings. A selected machine shows the effective
        // profile, including any mode settings that take precedence over these defaults.
        None => Config {
            viewer: config.viewer.clone(),
            ..Config::default()
        }
        .viewer_profile("", None),
    };
    let values = viewer_values(&profile)?;
    let mut fields = std::collections::BTreeMap::new();
    for &key in VIEWER {
        let source = profile.sources[key].clone();
        fields.insert(
            key.to_owned(),
            Field {
                value: values[key].clone(),
                overridden: source == scope,
                editable: true,
                source,
            },
        );
    }
    let server = &config.server;
    for (&key, (value, default)) in SERVER.iter().zip([
        (json!(server.port), json!(crate::cli::CONTROL_PORT)),
        (json!(server.name), Value::Null),
        (json!(server.view_only), json!(false)),
        (json!(server.audio), json!(true)),
        (json!(server.clipboard), json!(true)),
        (json!(server.lock_on_leave), Value::Null),
        (json!(server.files_folder), Value::Null),
    ]) {
        fields.insert(
            format!("server.{key}"),
            global_field(value, default, "server", host),
        );
    }
    let shortcuts = config.session_shortcuts();
    for (action, key, _, _) in SHORTCUTS {
        fields.insert(
            format!("shortcut.{key}"),
            Field {
                value: json!(shortcuts.key(action)),
                source: if config.shortcut_overridden(key) {
                    "[shortcuts]"
                } else {
                    "built-in default"
                }
                .into(),
                overridden: config.shortcut_overridden(key),
                editable: host.is_none(),
            },
        );
    }
    Ok(json!(fields))
}

fn global_field(value: Value, default: Value, section: &str, host: Option<&str>) -> Field {
    let overridden = !value.is_null();
    Field {
        value: if overridden { value } else { default },
        source: if overridden {
            format!("[{section}]")
        } else {
            "built-in default".into()
        },
        overridden,
        editable: host.is_none(),
    }
}

fn location<'a>(host: Option<&'a str>, key: &'a str) -> Result<(Vec<&'a str>, &'a str)> {
    if VIEWER.contains(&key) {
        return Ok((
            host.map_or_else(|| vec!["viewer"], |name| vec!["hosts", name]),
            key,
        ));
    }
    match key.split_once('.') {
        Some(("server", field)) if host.is_none() && SERVER.contains(&field) => {
            Ok((vec!["server"], field))
        }
        Some(("shortcut", field))
            if host.is_none() && SHORTCUTS.iter().any(|(_, key, _, _)| *key == field) =>
        {
            Ok((vec!["shortcuts"], field))
        }
        _ => Err(fail(Code::Usage, "setting is unavailable in this scope")),
    }
}

fn edit(path: &Path, host: Option<&str>, key: &str, value: Option<toml_edit::Value>) -> Result<()> {
    let (section, field) = location(host, key)?;
    let root = path.parent().context("config has no directory")?;
    create_private_dir(root)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("config.toml.lock"))?;
    lock.lock()?;
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    // Avoid printing TOML parser excerpts that may contain unrelated private values.
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| fail(Code::Usage, "config.toml is invalid"))?;
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    let setting = value.is_some();
    for name in section {
        if setting && !table.contains_key(name) {
            table.insert(name, Item::Table(Table::new()));
        }
        let Some(item) = table.get_mut(name) else {
            return Ok(());
        };
        table = item
            .as_table_like_mut()
            .context("config section must be a table")?;
    }
    if let Some(mut value) = value {
        if let Some(previous) = table.get(field).and_then(Item::as_value) {
            *value.decor_mut() = previous.decor().clone();
        }
        table.insert(field, Item::Value(value));
    } else if let Some(key) = table.key(field).cloned() {
        let item = table.remove(field).expect("existing config key");
        // Retain comments attached to the removed assignment as standalone comments.
        let mut trailing = doc.trailing().as_str().unwrap_or("").to_owned();
        for decor in [
            key.leaf_decor().prefix(),
            item.as_value().and_then(|value| value.decor().suffix()),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(comment) = decor.as_str().filter(|raw| raw.contains('#')) {
                trailing.push('\n');
                trailing.push_str(comment.trim_end());
                trailing.push('\n');
            }
        }
        doc.set_trailing(trailing);
    } else {
        return Ok(());
    }
    let output = doc.to_string();
    let config =
        Config::parse(&output).map_err(|err| fail(Code::Usage, err.message().to_owned()))?;
    if setting {
        validate(&config, host, key)?;
    }
    if output != text {
        write_private(path, output.as_bytes())?;
    }
    Ok(())
}

fn validate(config: &Config, host: Option<&str>, key: &str) -> Result<()> {
    let values = host
        .and_then(|host| config.hosts.get(host))
        .unwrap_or(&config.viewer);
    match key {
        "codec" => {
            crate::view::parse_codec(values.codec.as_deref().unwrap_or("auto"))?;
        }
        "bitrate" => {
            crate::view::parse_bitrate(values.bitrate.as_deref().unwrap_or("20M"))?;
        }
        "menu_buttons" | "menu_hold_ms" => {
            xv_viewer::MenuShortcut::new(values.menu_buttons.as_ref(), values.menu_hold_ms)
                .map_err(|err| fail(Code::Usage, err.to_string()))?;
        }
        "keymap" => {
            if let Some(keymap) = &values.keymap {
                keymap.compile()?;
            }
        }
        "fps" if values.fps == Some(0) => bail!("frame rate must be positive"),
        "bit_depth" if !matches!(values.bit_depth, Some(8 | 10)) => {
            bail!("video bit depth must be 8 or 10")
        }
        "server.port" if matches!(config.server.port, Some(0 | u16::MAX)) => {
            bail!("port must leave room for the next media port")
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_settings_remain_editable_when_a_mode_overrides_them() {
        let config = Config::parse("[viewer]\nfps = 45\n[modes.work]\nfps = 75").unwrap();
        assert_eq!(show(&config, None).unwrap()["fps"]["value"], 45);
        let machine = show(&config, Some("tower")).unwrap();
        assert_eq!(machine["fps"]["value"], 75);
        assert_eq!(machine["fps"]["source"], "[modes.work]");
        assert_eq!(machine["fps"]["overridden"], false);
    }

    #[test]
    fn edits_keep_comments_and_reset_to_the_same_value_as_hosts_show() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            "# personal\n[viewer]\nfps = 45 # keep\n[hosts.\"lab.local\"]\nfps = 30 # override\n",
        )
        .unwrap();
        edit(&path, Some("lab.local"), "fps", Some(75.into())).unwrap();
        let config = Config::load(&path).unwrap();
        let snapshot = show(&config, Some("lab.local")).unwrap();
        assert_eq!(
            snapshot["fps"]["value"],
            viewer_values(&config.viewer_profile("lab.local", None)).unwrap()["fps"]
        );
        assert_eq!(snapshot["fps"]["overridden"], true);
        edit(&path, Some("lab.local"), "fps", None).unwrap();
        let snapshot = show(&Config::load(&path).unwrap(), Some("lab.local")).unwrap();
        assert_eq!(snapshot["fps"]["value"], 45);
        assert_eq!(snapshot["fps"]["overridden"], false);
        let text = fs::read_to_string(&path).unwrap();
        for comment in ["# personal", "# keep", "# override"] {
            assert!(text.contains(comment));
        }
        assert!(edit(&path, None, "shortcut.menu", Some("Q".into())).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}
