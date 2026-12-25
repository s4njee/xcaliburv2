//! Lines on standard error, which systemd puts into the journal.

use std::sync::OnceLock;

#[derive(Clone, Copy)]
pub enum Level {
    Error = 3,
    Warning = 4,
    Info = 6,
}

pub fn log(level: Level, message: impl std::fmt::Display) {
    static JOURNAL: OnceLock<bool> = OnceLock::new();
    let journal = *JOURNAL.get_or_init(|| std::env::var_os("JOURNAL_STREAM").is_some());
    let text: String = message
        .to_string()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if journal {
        eprintln!("<{}>{text}", level as u8);
    } else {
        eprintln!("{text}");
    }
}
