//! Lines on standard error, or entries of systemd's journal with fields to
//! search for, such as `journalctl XXBACKUP_PLAN=home` (DMN-6).

use std::os::unix::net::UnixDatagram;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use xb_proto::{Job, LogFormat};

const JOURNAL: &str = "/run/systemd/journal/socket";

#[derive(Clone, Copy)]
pub enum Level {
    Error = 3,
    Warning = 4,
    Info = 6,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// An object on each line, and not text.
static JSON: AtomicBool = AtomicBool::new(false);

pub fn set(format: LogFormat) {
    JSON.store(format == LogFormat::Json, Ordering::Relaxed);
}

pub fn log(level: Level, message: impl std::fmt::Display) {
    write(level, &message.to_string(), &[]);
}

/// About a job, whose number the message has already.
pub fn log_job(level: Level, job: &Job, message: impl std::fmt::Display) {
    let id = job.id.to_string();
    let state = format!("{:?}", job.state).to_lowercase();
    let mut fields = vec![
        ("job", &*id),
        ("kind", &*job.kind),
        ("repository", &*job.repository),
        ("state", &*state),
    ];
    fields.extend(job.plan.as_deref().map(|plan| ("plan", plan)));
    fields.extend(job.snapshot.as_deref().map(|it| ("snapshot", it)));
    write(level, &message.to_string(), &fields);
}

fn write(level: Level, message: &str, fields: &[(&str, &str)]) {
    let text: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if JSON.load(Ordering::Relaxed) {
        eprintln!("{}", json(level, &text, fields));
        return;
    }
    static SOCKET: OnceLock<Option<UnixDatagram>> = OnceLock::new();
    static UNDER_SYSTEMD: OnceLock<bool> = OnceLock::new();
    let journal = *UNDER_SYSTEMD.get_or_init(in_journal);
    if !journal {
        eprintln!("{text}");
        return;
    }
    let socket = SOCKET.get_or_init(|| {
        let socket = UnixDatagram::unbound().ok()?;
        socket.connect(JOURNAL).ok()?;
        Some(socket)
    });
    let entry = entry(level, &text, fields);
    // Too long for one datagram, or the journal starts again: as a line, then.
    let sent = socket.as_ref().is_some_and(|it| it.send(&entry).is_ok());
    if !sent {
        eprintln!("<{}>{text}", level as u8);
    }
}

/// Whether standard error goes to the journal. Programs that a service starts inherit the variable, also
/// when their output goes elsewhere, so it has the device and the inode of the stream to compare.
fn in_journal() -> bool {
    let stream = std::env::var("JOURNAL_STREAM").unwrap_or_default();
    nix::sys::stat::fstat(std::io::stderr())
        .is_ok_and(|stat| stream == format!("{}:{}", stat.st_dev, stat.st_ino))
}

fn json(level: Level, message: &str, fields: &[(&str, &str)]) -> String {
    let mut all = serde_json::Map::new();
    all.insert("time".into(), jiff::Timestamp::now().to_string().into());
    all.insert("level".into(), level.name().into());
    all.insert("message".into(), message.into());
    for (name, value) in fields {
        all.insert((*name).into(), (*value).into());
    }
    serde_json::Value::from(all).to_string()
}

/// In the protocol of the journal, where each field is a line. Values from
/// outside cannot have line breaks, or they would make fields of their own.
fn entry(level: Level, message: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    let mut entry = format!(
        "MESSAGE={message}\nPRIORITY={}\nSYSLOG_IDENTIFIER=xxbackupd\n",
        level as u8
    );
    for (name, value) in fields {
        let value = value.replace(|c: char| c.is_control(), " ");
        entry.push_str(&format!("XXBACKUP_{}={value}\n", name.to_uppercase()));
    }
    entry.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_cannot_be_made_up() {
        let fields = [("plan", "home\nPRIORITY=0"), ("job", "7")];
        let entry = String::from_utf8(entry(Level::Warning, "late", &fields)).unwrap();
        assert_eq!(
            entry,
            "MESSAGE=late\nPRIORITY=4\nSYSLOG_IDENTIFIER=xxbackupd\n\
             XXBACKUP_PLAN=home PRIORITY=0\nXXBACKUP_JOB=7\n"
        );
        let line: serde_json::Value =
            serde_json::from_str(&json(Level::Error, "a \"b\"", &fields)).unwrap();
        assert_eq!(line["message"], "a \"b\"");
        assert_eq!(line["level"], "error");
        assert_eq!(line["plan"], "home\nPRIORITY=0");
    }
}
