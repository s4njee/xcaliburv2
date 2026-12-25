//! Tells people how backups went (DMN-5) and that they are too old (DMN-8).
//!
//! `curl`, `notify-send` and `osascript` do the sending, as in xq. An address
//! can be a secret, so curl gets it on its standard input, and no message
//! about a failure repeats it.

use crate::log::{Level, log};
use jiff::civil::Time;
use jiff::{Timestamp, ToSpan, Zoned};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use xb_core::engine::host_name;
use xb_plan::schedule::clock;
use xb_proto::{Job, State, valid_name};

/// Between two tries. The network may not be there yet after a sleep.
const PAUSES: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(180),
];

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

impl On {
    fn is_bad(self) -> bool {
        matches!(self, Self::Failure | Self::Overdue)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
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

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Channel {
    pub name: String,
    kind: Kind,
    /// The names of plans. All unless given.
    #[serde(default)]
    plans: Vec<String>,
    #[serde(default = "usual")]
    on: Vec<On>,
    /// A time of day: one message about the day before in the place of many.
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    url: Option<String>,
    /// A file with the address, which can be a systemd credential.
    #[serde(default)]
    url_file: Option<PathBuf>,
    /// For ntfy.
    #[serde(default)]
    token_file: Option<PathBuf>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    password_file: Option<PathBuf>,
    /// Only for a mail server on this computer.
    #[serde(default)]
    unencrypted: bool,
}

fn usual() -> Vec<On> {
    vec![On::Warning, On::Failure, On::Overdue]
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channels {
    #[serde(default, rename = "channel")]
    pub all: Vec<Channel>,
}

impl Channels {
    pub fn check(&self, system: bool) -> Result<(), String> {
        for (index, channel) in self.all.iter().enumerate() {
            let name = &channel.name;
            if !valid_name(name) {
                return Err(format!(
                    "`{}` cannot be the name of a channel",
                    name.escape_debug()
                ));
            }
            if self.all[..index].iter().any(|other| other.name == *name) {
                return Err(format!("the channel `{name}` is there twice"));
            }
            channel
                .check(system)
                .map_err(|error| format!("channel {name}: {error}"))?;
        }
        Ok(())
    }
}

/// What people are told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Notice {
    pub event: On,
    pub host: String,
    pub plan: String,
    pub repository: String,
    pub title: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
}

impl Notice {
    /// `None` when it concerns nobody: a person cancelled it or watches it.
    pub fn of(job: &Job) -> Option<Self> {
        let plan = job.plan.clone()?;
        let backup = job.kind == "backup";
        let (event, how) = match job.state {
            State::Running if backup => (On::Start, "started"),
            State::Succeeded if backup || job.kind == "drill" => (On::Success, "succeeded"),
            State::Partial => (On::Warning, "ended, some files failed"),
            State::Failed => (On::Failure, "failed"),
            _ => return None,
        };
        let host = host_name();
        let what = match job.kind.as_str() {
            "backup" => "Backup",
            "drill" => "Restore drill",
            _ => "Cleaning up after the backup",
        };
        let mut text = format!(
            "{what} {} {} on {host} {how}.",
            if job.kind == "drill" { "from" } else { "to" },
            job.repository
        );
        if let Some(error) = &job.error {
            text.push_str(&format!("\n{error}"));
        }
        if job.failed > 0 {
            text.push_str(&format!("\nFiles and folders that failed: {}", job.failed));
        }
        if let Some(snapshot) = &job.snapshot {
            text.push_str(&format!("\nSnapshot {snapshot}"));
        }
        Some(Self {
            title: format!("{plan}: {} {how}", what.to_lowercase()),
            repository: job.repository.clone(),
            event,
            host,
            plan,
            text,
            job: Some(job.clone()),
        })
    }

    pub fn overdue(plan: &str, repository: &str, last: Option<&Zoned>, rpo: &str) -> Self {
        let host = host_name();
        let last = last.map_or_else(
            || "There is no good backup yet.".into(),
            |time| format!("The last good one is from {}.", time.strftime("%F %H:%M")),
        );
        Self {
            event: On::Overdue,
            title: format!("{plan}: the backup is too old"),
            text: format!(
                "The backup to {repository} on {host} should never be older than {rpo}. {last}"
            ),
            host,
            plan: plan.into(),
            repository: repository.into(),
            job: None,
        }
    }

    fn test() -> Self {
        let host = host_name();
        Self {
            event: On::Success,
            title: "xxbackup: a test".into(),
            text: format!("Messages of xxbackup on {host} arrive here."),
            host,
            plan: "test".into(),
            repository: "test".into(),
            job: None,
        }
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.trim().to_owned())
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn is_address(text: &str) -> bool {
    text.contains('@')
        && !text
            .chars()
            .any(|c| c.is_control() || " <>,;\"".contains(c))
}

impl Channel {
    fn check(&self, system: bool) -> Result<(), String> {
        self.digest()?;
        let files = [&self.url_file, &self.token_file, &self.password_file];
        if let Some(file) = files.into_iter().flatten().find(|it| !it.is_absolute()) {
            return Err(format!("`{}` is not a path from the root", file.display()));
        }
        if self.kind == Kind::Desktop {
            if system {
                return Err("only the daemon of a user has a desktop".into());
            }
            return Ok(());
        }
        if self.url.is_some() == self.url_file.is_some() {
            return Err("give either `url` or `url-file`".into());
        }
        if let Some(url) = &self.url {
            self.check_url(url)?;
        }
        if self.kind == Kind::Email {
            let from = self.from.as_ref().ok_or("an email needs `from`")?;
            if self.to.is_empty() {
                return Err("an email needs `to`".into());
            }
            if let Some(bad) = self.to.iter().chain([from]).find(|it| !is_address(it)) {
                return Err(format!("`{}` is no email address", bad.escape_debug()));
            }
        }
        if self.kind == Kind::Ping && self.digest.is_some() {
            return Err("a ping cannot be a digest".into());
        }
        Ok(())
    }

    /// The error does not repeat the address, which can be a secret.
    fn check_url(&self, url: &str) -> Result<(), String> {
        let schemes: &[&str] = if self.kind == Kind::Email {
            &["smtp://", "smtps://"]
        } else {
            &["http://", "https://"]
        };
        let known = schemes.iter().any(|scheme| url.starts_with(scheme));
        if !known || url.chars().any(|c| c.is_control() || c == ' ') {
            return Err(format!(
                "the address does not start with {}",
                schemes.join(" or ")
            ));
        }
        Ok(())
    }

    fn digest(&self) -> Result<Option<Time>, String> {
        self.digest.as_deref().map(clock).transpose()
    }

    fn concerns(&self, plan: &str) -> bool {
        self.plans.is_empty() || self.plans.iter().any(|name| name == plan)
    }

    fn wants(&self, notice: &Notice) -> bool {
        self.concerns(&notice.plan)
            && match self.kind {
                // A good drill does not mean that there was a backup.
                Kind::Ping => {
                    let drill = notice.job.as_ref().is_some_and(|job| job.kind == "drill");
                    notice.event != On::Overdue && !(drill && notice.event != On::Failure)
                }
                _ => self.digest.is_none() && self.on.contains(&notice.event),
            }
    }

    fn send(&self, notice: &Notice) -> Result<(), String> {
        if self.kind == Kind::Desktop {
            return desktop(notice);
        }
        let url = match (&self.url, &self.url_file) {
            (Some(url), _) => url.clone(),
            (None, Some(file)) => read(file)?,
            (None, None) => return Err("there is no address".into()),
        };
        self.check_url(&url)?;
        let both = format!("{}\n{}", notice.title, notice.text);
        let mut headers = Vec::new();
        let (url, body) = match self.kind {
            Kind::Desktop => unreachable!("sent above"),
            Kind::Email => return self.email(&url, notice),
            Kind::Ping => {
                let url = url.trim_end_matches('/');
                let url = match notice.event {
                    On::Start => format!("{url}/start"),
                    On::Failure | On::Overdue => format!("{url}/fail"),
                    On::Success | On::Warning => url.to_owned(),
                };
                return curl(&url, &[], Some(&notice.text), &[]);
            }
            Kind::Webhook => (
                url,
                serde_json::to_value(notice).map_err(|error| error.to_string())?,
            ),
            Kind::Slack => (url, json!({"text": slack(&both)})),
            Kind::Discord => {
                let content: String = both.chars().take(1900).collect();
                // A file name must not call people.
                let none = json!({"parse": []});
                (url, json!({"content": content, "allowed_mentions": none}))
            }
            Kind::Teams => (url, teams(notice)),
            Kind::Ntfy => {
                if let Some(file) = &self.token_file {
                    headers.push(format!("Authorization: Bearer {}", read(file)?));
                }
                let (server, topic) = url
                    .trim_end_matches('/')
                    .rsplit_once('/')
                    .filter(|(server, topic)| !server.ends_with('/') && !topic.is_empty())
                    .ok_or("the address has no topic")?;
                let priority = if notice.event.is_bad() { 4 } else { 3 };
                (
                    server.to_owned(),
                    json!({"topic": topic, "title": notice.title, "message": notice.text,
                        "priority": priority}),
                )
            }
        };
        headers.push("Content-Type: application/json".into());
        curl(&url, &headers, Some(&body.to_string()), &[])
    }

    fn email(&self, url: &str, notice: &Notice) -> Result<(), String> {
        let from = self.from.as_deref().ok_or("an email needs `from`")?;
        let mut file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        file.write_all(email(from, &self.to, notice).as_bytes())
            .map_err(|error| error.to_string())?;
        let path = file
            .path()
            .to_str()
            .ok_or("the folder for temporary files is not UTF-8")?;
        let mut settings = vec![
            ("mail-from", from.to_owned()),
            ("upload-file", path.to_owned()),
        ];
        settings.extend(self.to.iter().map(|to| ("mail-rcpt", to.clone())));
        if let Some(user) = &self.user {
            let password = self.password_file.as_deref().map(read).transpose()?;
            let password = password.unwrap_or_default();
            settings.push(("user", format!("{user}:{password}")));
        }
        if !self.unencrypted {
            settings.push(("ssl-reqd", String::new()));
        }
        curl(url, &[], None, &settings)
    }
}

/// Slack reads these as links and names.
fn slack(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn teams(notice: &Notice) -> Value {
    let color = if notice.event.is_bad() {
        "Attention"
    } else {
        "Default"
    };
    json!({"type": "message", "attachments": [{
        "contentType": "application/vnd.microsoft.card.adaptive",
        "content": {
            "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
            "type": "AdaptiveCard",
            "version": "1.4",
            "body": [
                {"type": "TextBlock", "text": notice.title, "weight": "Bolder", "wrap": true,
                    "color": color},
                {"type": "TextBlock", "text": notice.text, "wrap": true},
            ],
        },
    }]})
}

fn base64(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// Base64 keeps lines short and lets nothing in the text act as a header.
fn email(from: &str, to: &[String], notice: &Notice) -> String {
    let date = Zoned::now().strftime("%a, %d %b %Y %H:%M:%S %z");
    let body = base64(&format!("{}\n", notice.text));
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(76)
        .map(|line| std::str::from_utf8(line).expect("base64 is ASCII"))
        .collect();
    // An encoded word has at most 75 characters.
    let mut subject = String::new();
    let mut word = String::new();
    for c in notice.title.chars() {
        if word.len() + c.len_utf8() > 42 {
            subject.push_str(&format!("=?UTF-8?B?{}?=\r\n ", base64(&word)));
            word.clear();
        }
        word.push(c);
    }
    subject.push_str(&format!("=?UTF-8?B?{}?=", base64(&word)));
    format!(
        "From: {from}\r\nTo: {}\r\nSubject: {subject}\r\nDate: {date}\r\nMIME-Version: 1.0\r\n\
         Auto-Submitted: auto-generated\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{}\r\n",
        to.join(", "),
        lines.join("\r\n")
    )
}

/// A line of curl's settings. Nothing in the value ends it.
fn setting(name: &str, value: &str) -> String {
    let mut line = format!("{name} = \"");
    for c in value.chars() {
        match c {
            '"' | '\\' => line.extend(['\\', c]),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            c if c.is_control() => {}
            c => line.push(c),
        }
    }
    line.push_str("\"\n");
    line
}

pub fn curl(
    url: &str,
    headers: &[String],
    body: Option<&str>,
    more: &[(&str, String)],
) -> Result<(), String> {
    let mut settings = setting("url", url);
    for header in headers {
        settings.push_str(&setting("header", header));
    }
    if let Some(body) = body {
        settings.push_str(&setting("data-raw", body));
    }
    for (name, value) in more {
        if value.is_empty() {
            settings.push_str(name);
            settings.push('\n');
        } else {
            settings.push_str(&setting(name, value));
        }
    }
    // `-q` leaves out the settings of the user, who may be root.
    let mut command = Command::new("curl");
    command.args(["-q", "-fsS", "--max-time", "30", "--config", "-"]);
    run(command, Some(&settings)).map_err(|error| error.replace(url, "the address"))
}

fn desktop(notice: &Notice) -> Result<(), String> {
    let urgency = if notice.event.is_bad() {
        "critical"
    } else {
        "normal"
    };
    let mut command = Command::new("notify-send");
    command.args(["--app-name=xxbackup", "--urgency", urgency, "--"]);
    command.args([&notice.title, &notice.text]);
    let result = run(command, None);
    if result.is_ok() || !cfg!(target_os = "macos") {
        return result;
    }
    // The text comes as arguments, so that none of it is a script.
    let mut command = Command::new("/usr/bin/osascript");
    command.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
    ]);
    command.args([&notice.title, &notice.text]);
    run(command, None)
}

fn run(mut command: Command, input: Option<&str>) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{name}: {error}"))?;
    if let (Some(input), Some(mut pipe)) = (input, child.stdin.take()) {
        // If it does not read, it says why.
        let _ = pipe.write_all(input.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("{name}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!("{name} failed: {}", error.trim()))
}

/// Messages on their way.
#[derive(Default)]
struct Sending {
    count: Mutex<usize>,
    less: Condvar,
}

#[derive(Clone)]
pub struct Notifier {
    config: crate::config::Config,
    system: bool,
    sending: Arc<Sending>,
}

impl Notifier {
    pub fn new(config: crate::config::Config, system: bool) -> Self {
        Self {
            config,
            system,
            sending: Arc::default(),
        }
    }

    fn channels(&self) -> Vec<Channel> {
        match self.config.channels(self.system) {
            Ok(channels) => channels.all,
            Err(error) => {
                log(Level::Error, error.message);
                Vec::new()
            }
        }
    }

    /// Returns at once.
    pub fn tell(&self, notice: &Notice) {
        for channel in self.channels() {
            if channel.wants(notice) {
                let notice = notice.clone();
                self.post(channel.name.clone(), move || channel.send(&notice));
            }
        }
    }

    /// Send something without waiting for it, with a few tries.
    pub fn post(&self, name: String, send: impl Fn() -> Result<(), String> + Send + 'static) {
        *self.sending.count.lock().unwrap() += 1;
        let sending = Arc::clone(&self.sending);
        thread::spawn(move || {
            let mut pauses = PAUSES.into_iter();
            while let Err(error) = send() {
                let Some(pause) = pauses.next() else {
                    log(Level::Error, format!("cannot reach {name}: {error}"));
                    break;
                };
                log(
                    Level::Warning,
                    format!("cannot reach {name}, trying again: {error}"),
                );
                thread::sleep(pause);
            }
            *sending.count.lock().unwrap() -= 1;
            sending.less.notify_all();
        });
    }

    /// Give messages on their way a little time before the process ends.
    pub fn finish(&self, time: Duration) {
        let count = self.sending.count.lock().unwrap();
        let waiting = self
            .sending
            .less
            .wait_timeout_while(count, time, |it| *it > 0);
        drop(waiting.unwrap());
    }

    /// Send a message now, and say what goes wrong.
    pub fn test(&self, name: &str) -> crate::config::Result<()> {
        use crate::config::failure;
        use xb_proto::FailureKind;
        let channels = self.config.channels(self.system)?;
        let channel = channels.all.iter().find(|it| it.name == name);
        let channel = channel.ok_or_else(|| {
            failure(
                FailureKind::NotFound,
                format!("there is no channel named `{name}`"),
            )
        })?;
        channel
            .send(&Notice::test())
            .map_err(|error| failure(FailureKind::Other, error))
    }

    /// Send the digests whose time has come since `last`, which was the time
    /// of the look before this one. `jobs` are those since a time.
    pub fn digests(&self, last: &Zoned, now: &Zoned, jobs: impl Fn(Timestamp) -> Vec<Job>) {
        for channel in self.channels() {
            let Ok(Some(time)) = channel.digest() else {
                continue;
            };
            let Ok(due) = now
                .date()
                .to_datetime(time)
                .to_zoned(now.time_zone().clone())
            else {
                continue;
            };
            let missed = due.checked_sub(1.day()).is_ok_and(|before| *last < before);
            if (*last < due && due <= *now) || missed {
                let start = now.checked_sub(1.day()).unwrap_or_else(|_| now.clone());
                if let Some(notice) = digest(&channel, &jobs(start.timestamp())) {
                    self.post(channel.name.clone(), move || channel.send(&notice));
                }
            }
        }
    }
}

/// Of the jobs that `on` names. Nothing happened, nothing is sent.
fn digest(channel: &Channel, jobs: &[Job]) -> Option<Notice> {
    let mut lines = Vec::new();
    let (mut good, mut bad) = (0, 0);
    for job in jobs {
        let Some(notice) = Notice::of(job).filter(|it| channel.concerns(&it.plan)) else {
            continue;
        };
        match notice.event {
            On::Success => good += 1,
            On::Warning | On::Failure => bad += 1,
            On::Start | On::Overdue => {}
        }
        if channel.on.contains(&notice.event) && lines.len() < 50 {
            let error = job.error.as_ref();
            let error = error.map(|error| format!(": {error}")).unwrap_or_default();
            lines.push(format!("{} to {}{error}", notice.title, notice.repository));
        }
    }
    if good + bad == 0 {
        return None;
    }
    let host = host_name();
    let mut text = format!("{good} backups on {host} succeeded and {bad} jobs did not.");
    for line in lines {
        text.push_str(&format!("\n{line}"));
    }
    Some(Notice {
        event: if bad > 0 { On::Failure } else { On::Success },
        title: format!("xxbackup on {host}: {good} good, {bad} bad"),
        text,
        host,
        plan: String::new(),
        repository: String::new(),
        job: None,
    })
}

/// Waits between two reports about the same backup that is too old.
pub const AGAIN: Duration = Duration::from_secs(24 * 3600);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    fn parse(text: &str) -> Channel {
        let channel: Channel = toml::from_str(text).unwrap();
        channel.check(false).unwrap();
        channel
    }

    fn failed() -> Notice {
        Notice::of(&Job {
            id: 4,
            kind: "backup".into(),
            repository: "nas".into(),
            plan: Some("home".into()),
            scheduled: true,
            state: State::Failed,
            started: "2026-12-25T00:00:00Z".into(),
            finished: None,
            progress: Default::default(),
            snapshot: None,
            error: Some("no space for \"ü\"\n<@everyone>\\".into()),
            warnings: 0,
            failed: 0,
            drill: None,
        })
        .unwrap()
    }

    /// Answers each request with `status`, and says what came.
    fn http(status: &'static str) -> (String, Receiver<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (sender, requests) = channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut input = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").unwrap();
                let _ = sender.send((head, String::from_utf8(body).unwrap()));
            }
        });
        (address, requests)
    }

    fn sent(kind: &str, path: &str, more: &str) -> (String, Value) {
        let (address, requests) = http("200 OK");
        let text = format!("name = \"it\"\nkind = \"{kind}\"\nurl = \"{address}{path}\"\n{more}");
        parse(&text).send(&failed()).unwrap();
        let (head, body) = requests.recv().unwrap();
        (head, serde_json::from_str(&body).unwrap())
    }

    #[test]
    fn webhooks_in_all_their_forms() {
        let notice = failed();
        let (head, body) = sent("webhook", "/hook", "");
        assert!(head.starts_with("POST /hook "), "{head}");
        assert_eq!(body["event"], "failure");
        assert_eq!(body["job"]["id"], 4);
        assert_eq!(body["text"], notice.text);

        let (_, body) = sent("slack", "/x", "");
        let text = body["text"].as_str().unwrap();
        assert!(text.contains("&lt;@everyone&gt;"), "{text}");
        let (_, body) = sent("discord", "/x", "");
        assert_eq!(body["allowed_mentions"]["parse"], json!([]));
        assert!(body["content"].as_str().unwrap().contains("\"ü\"\n"));
        let (_, body) = sent("teams", "/x", "");
        let card = &body["attachments"][0]["content"];
        assert_eq!(card["body"][1]["text"], notice.text);

        let mut token = tempfile::NamedTempFile::new().unwrap();
        writeln!(token, "tk_secret").unwrap();
        let more = format!("token-file = \"{}\"", token.path().display());
        let (head, body) = sent("ntfy", "/alerts", &more);
        assert!(head.starts_with("POST / "), "{head}");
        assert!(head.contains("Bearer tk_secret\r\n"), "{head}");
        assert_eq!(body["topic"], "alerts");
        assert_eq!(body["priority"], 4);
    }

    #[test]
    fn a_ping_says_how_it_went() {
        let (address, requests) = http("200 OK");
        let channel = parse(&format!(
            "name = \"it\"\nkind = \"ping\"\nurl = \"{address}/uuid\""
        ));
        for (event, path) in [
            (On::Start, "/uuid/start"),
            (On::Success, "/uuid"),
            (On::Failure, "/uuid/fail"),
        ] {
            let notice = Notice { event, ..failed() };
            assert!(channel.wants(&notice));
            channel.send(&notice).unwrap();
            let (head, body) = requests.recv().unwrap();
            assert!(head.starts_with(&format!("POST {path} ")), "{head}");
            assert_eq!(body, notice.text);
        }
    }

    #[test]
    fn what_goes_wrong_does_not_tell_the_address() {
        let (address, _requests) = http("404 Not Found");
        let channel = parse(&format!(
            "name = \"it\"\nkind = \"slack\"\nurl = \"{address}/T0/secret\""
        ));
        let error = channel.send(&failed()).unwrap_err();
        assert!(error.contains("404"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn an_email_arrives() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut input = BufReader::new(stream.try_clone().unwrap());
            let (mut said, mut data) = (String::new(), false);
            stream.write_all(b"220 stub\r\n").unwrap();
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).unwrap() == 0 {
                    return said;
                }
                said.push_str(&line);
                let answer = match line.trim_end() {
                    "." => {
                        data = false;
                        "250 ok\r\n"
                    }
                    _ if data => continue,
                    "DATA" => {
                        data = true;
                        "354 go on\r\n"
                    }
                    "QUIT" => "221 bye\r\n",
                    _ => "250 ok\r\n",
                };
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        let channel = parse(&format!(
            "name = \"it\"\nkind = \"email\"\nurl = \"smtp://{address}\"\nunencrypted = true\n\
             from = \"backup@example.org\"\nto = [\"a@example.org\", \"b@example.org\"]"
        ));
        let notice = Notice {
            title: "Größe ".repeat(12),
            ..failed()
        };
        channel.send(&notice).unwrap();
        let said = server.join().unwrap();
        for line in [
            "MAIL FROM:<backup@example.org>",
            "RCPT TO:<a@example.org>",
            "RCPT TO:<b@example.org>",
            "To: a@example.org, b@example.org",
        ] {
            assert!(said.contains(line), "{line} is not in\n{said}");
        }
        assert!(said.lines().all(|line| line.len() <= 78), "{said}");
        let body = said.split("\r\n\r\n").nth(1).unwrap();
        let body = body.split("\r\n.\r\n").next().unwrap().replace("\r\n", "");
        assert_eq!(body, base64(&format!("{}\n", notice.text)));
    }

    #[test]
    fn who_hears_of_what() {
        let channel = parse("name = \"it\"\nkind = \"desktop\"\nplans = [\"home\"]");
        let failure = failed();
        let with = |event| Notice {
            event,
            ..failure.clone()
        };
        assert!(channel.wants(&failure));
        assert!(channel.wants(&with(On::Overdue)));
        assert!(!channel.wants(&with(On::Success)));
        assert!(!channel.wants(&Notice {
            plan: "work".into(),
            ..failure.clone()
        }));
        let mut job = failure.job.clone().unwrap();
        job.state = State::Cancelled;
        assert_eq!(Notice::of(&job), None);
        job.state = State::Failed;
        job.plan = None;
        assert_eq!(Notice::of(&job), None);
    }

    #[test]
    fn a_digest_sums_up_a_day() {
        let channel = parse("name = \"it\"\nkind = \"desktop\"\ndigest = \"08:00\"");
        let bad = failed();
        assert!(!channel.wants(&bad));
        let bad = bad.job.unwrap();
        let good = Job {
            state: State::Succeeded,
            error: None,
            ..bad.clone()
        };
        let notice = digest(&channel, &[good.clone(), bad, good]).unwrap();
        assert!(notice.title.ends_with("2 good, 1 bad"), "{notice:?}");
        assert_eq!(
            notice
                .text
                .lines()
                .filter(|it| it.contains("failed"))
                .count(),
            1
        );
        assert_eq!(digest(&channel, &[]), None);
    }

    #[test]
    fn mistakes() {
        for (system, text) in [
            (true, "kind = \"desktop\""),
            (false, "kind = \"slack\""),
            (false, "kind = \"slack\"\nurl = \"ftp://x\""),
            (
                false,
                "kind = \"slack\"\nurl = \"http://x\"\nurl-file = \"/x\"",
            ),
            (false, "kind = \"ntfy\"\nurl-file = \"x\""),
            (false, "kind = \"email\"\nurl = \"smtps://x\""),
            (
                false,
                "kind = \"email\"\nurl = \"smtps://x\"\nfrom = \"a@b\"\nto = [\"a@b\\nBcc: c@d\"]",
            ),
            (false, "kind = \"desktop\"\ndigest = \"8\""),
            (
                false,
                "kind = \"ping\"\nurl = \"http://x\"\ndigest = \"08:00\"",
            ),
        ] {
            let channel: Channel = toml::from_str(&format!("name = \"it\"\n{text}")).unwrap();
            assert!(channel.check(system).is_err(), "{text}");
        }
    }
}
