//! `~/.config/xcalibur/xq.toml`: hooks for every job, notification rules, and variables kept out
//! of the ledger. The daemon reads it each time it needs it, so an edit applies to the next job
//! that ends or starts, with no restart.
//!
//! ```toml
//! [hooks]
//! on_failure = "echo \"$XQ_ID failed\" >> ~/xq-failures.log"
//!
//! [notify]
//! to = ["desktop", "ntfy:https://ntfy.sh/my-topic"]
//! when = ["failed", "longer:10m", "succeeded@encode"]
//!
//! [env]
//! exclude = ["*TOKEN*", "AWS_*"]
//! ```

use std::path::PathBuf;

use serde::Deserialize;

use crate::ledger::Hooks;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub hooks: Hooks,
    pub notify: Notify,
    pub env: EnvRules,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notify {
    /// Where notifications go: `desktop`, `ntfy:URL`, `webhook:URL`, `mail:ADDRESS`,
    /// `command:SHELL LINE`.
    pub to: Vec<String>,
    /// Which endings notify on their own (`--notify` asks for one job): `failed`, `succeeded`,
    /// `killed`, `finished`, `longer:DURATION`; each may end in `@GROUP`.
    /// xdis2 also reads `host-offline[@HOST]`, `queue-finished[@GROUP]` and `attention[@HOST]`.
    pub when: Vec<String>,
}

impl Default for Notify {
    fn default() -> Notify {
        Notify {
            to: vec!["desktop".into()],
            when: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvRules {
    /// Variables kept out of the ledger (`*` matches any text; case is ignored). A job gets them
    /// from the daemon's own environment when it starts, if the daemon has them.
    pub exclude: Vec<String>,
}

/// Names that look like secrets: `xq show --env` masks their values.
pub const SENSITIVE: &[&str] = &[
    "*TOKEN*",
    "*SECRET*",
    "*PASSWORD*",
    "*PASSWD*",
    "*_KEY",
    "*APIKEY*",
    "*API_KEY*",
    "*CREDENTIAL*",
];

pub fn path() -> Option<PathBuf> {
    if let Some(p) = x_config::var("xq", "config", &[]).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    Some(x_config::Dirs::new()?.config_file("xq"))
}

/// The settings, or the defaults when there is no file.
pub fn load() -> Result<Config, String> {
    let Some(path) = path() else {
        return Ok(Config::default());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// [`load`], with a broken file reported on the daemon's stderr and left out.
pub fn load_or_default() -> Config {
    load().unwrap_or_else(|e| {
        eprintln!("xq: {e}; using the defaults");
        Config::default()
    })
}

/// Whether `name` matches `pattern`, where `*` stands for any text; case is ignored.
pub fn glob(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.to_ascii_uppercase(), name.to_ascii_uppercase());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == n;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if n.len() < first.len() + last.len() || !n.starts_with(first) || !n.ends_with(last) {
        return false;
    }
    let mut rest = &n[first.len()..n.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

pub fn matches_any(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| glob(p, name))
}

pub fn sensitive(name: &str, config: &Config) -> bool {
    SENSITIVE.iter().any(|p| glob(p, name)) || matches_any(&config.env.exclude, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_names() {
        assert!(glob("*TOKEN*", "GITHUB_TOKEN"));
        assert!(glob("*token*", "MY_TOKEN_FILE"));
        assert!(glob("AWS_*", "AWS_SECRET_ACCESS_KEY"));
        assert!(!glob("AWS_*", "XAWS_X"));
        assert!(glob("*_KEY", "OPENAI_API_KEY"));
        assert!(!glob("*_KEY", "KEYBOARD"));
        assert!(glob("HOME", "home"));
        assert!(glob("A*B*C", "AxxBxxC"));
        assert!(!glob("A*B*C", "AxxCxxB"));
    }

    #[test]
    fn the_file_is_read_with_defaults_for_what_it_leaves_out() {
        let config: Config = toml::from_str(
            "[hooks]\non_failure = \"echo x\"\n[notify]\nwhen = [\"failed\"]\n[env]\nexclude = [\"*TOKEN*\"]\n",
        )
        .unwrap();
        assert_eq!(config.hooks.on_failure.as_deref(), Some("echo x"));
        assert_eq!(config.notify.to, ["desktop"]);
        assert_eq!(config.notify.when, ["failed"]);
        assert!(sensitive("GITHUB_TOKEN", &config) && !sensitive("PATH", &config));
        assert!(toml::from_str::<Config>("[hookz]\n").is_err());
    }
}
