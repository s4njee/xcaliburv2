//! What the daemon does as a whole, and whom it tells (GUI-8).

use crate::Hidden;
use serde::{Deserialize, Serialize};

/// `daemon.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Settings {
    /// Jobs that write at the same time, in different repositories.
    pub concurrent_jobs: usize,
    pub history_days: u32,
    /// How lines on standard error look. The journal has its own way.
    pub log: LogFormat,
    /// Where Prometheus can ask, such as `127.0.0.1:9187`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<String>,
    /// Where to send traces, such as `http://127.0.0.1:4318/v1/traces`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traces: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            concurrent_jobs: 2,
            history_days: 365,
            log: LogFormat::Text,
            metrics: None,
            traces: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogFormat {
    #[default]
    Text,
    /// An object on each line.
    Json,
}

/// The answer to `Call::Settings` and `Call::PutSettings`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Service {
    pub settings: Settings,
    /// Something in them counts only after the daemon started again.
    pub restart: bool,
    /// Where the files with the settings are.
    pub folder: String,
    pub version: String,
    /// Of the format of repositories.
    pub format: u32,
}

/// When to send a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum On {
    Start,
    Success,
    /// The backup is there, and some files are not in it.
    Warning,
    Failure,
    /// The last good backup is older than the plan allows.
    Overdue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelKind {
    #[default]
    Desktop,
    Email,
    /// The event as JSON.
    Webhook,
    Slack,
    Teams,
    Discord,
    Ntfy,
    /// An address that wants to hear of each start and end, as Healthchecks.io.
    Ping,
}

/// One of `notify.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Channel {
    pub name: String,
    pub kind: ChannelKind,
    /// The names of plans. All unless given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<String>,
    #[serde(default = "usual", skip_serializing_if = "is_usual")]
    pub on: Vec<On>,
    /// A time of day: one message about the day before in the place of many.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Who knows it can often send messages too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Hidden>,
    /// A file with the address, which can be a systemd credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_file: Option<String>,
    /// For ntfy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_file: Option<String>,
    /// Only for a mail server on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unencrypted: bool,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: ChannelKind::default(),
            plans: Vec::new(),
            on: usual(),
            digest: None,
            url: None,
            url_file: None,
            token_file: None,
            from: None,
            to: Vec::new(),
            user: None,
            password_file: None,
            unencrypted: false,
        }
    }
}

fn usual() -> Vec<On> {
    vec![On::Warning, On::Failure, On::Overdue]
}

fn is_usual(on: &Vec<On>) -> bool {
    *on == usual()
}

/// `notify.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channels {
    #[serde(default, rename = "channel", skip_serializing_if = "Vec::is_empty")]
    pub all: Vec<Channel>,
}
