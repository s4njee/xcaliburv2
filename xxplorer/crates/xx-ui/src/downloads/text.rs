//! What the panel says: the line under each download, and what was typed in the field.

use std::ffi::OsStr;

use url::Url;
use xx_core::format_size;
use xx_ops::downloads::{DownloadRow, DownloadState, StreamState, is_url, parse_url};

/// "4.4 of 6.1 GB", or "980 MB of 6.1 GB" when the units differ.
fn progress(done: u64, total: Option<u64>) -> String {
    let have = format_size(done);
    let Some(total) = total else { return have };
    let all = format_size(total);
    match (have.rsplit_once(' '), all.rsplit_once(' ')) {
        (Some((number, unit)), Some((_, other))) if unit == other => format!("{number} of {all}"),
        _ => format!("{have} of {all}"),
    }
}

/// "36 s left", "6 min left", "2 h 10 min left". `None` when it would be a wild guess.
fn left(bytes: u64, speed: u64) -> Option<String> {
    let seconds = bytes.checked_div(speed)?;
    Some(match seconds {
        0..60 => format!("{} s left", seconds.max(1)),
        60..3600 => format!("{} min left", seconds.div_ceil(60)),
        3600..86_400 => match seconds % 3600 / 60 {
            0 => format!("{} h left", seconds / 3600),
            minutes => format!("{} h {minutes} min left", seconds / 3600),
        },
        _ => return None,
    })
}

/// The one muted line under a download's name.
pub(super) fn line(row: &DownloadRow, speed: Option<u64>) -> String {
    match &row.state {
        DownloadState::Waiting => "Waiting".into(),
        DownloadState::Connecting => "Connecting…".into(),
        DownloadState::Paused if row.done == 0 => "Paused".into(),
        DownloadState::Paused => format!("Paused · {}", progress(row.done, row.total)),
        DownloadState::NoSpace { needed, free, here } => format!(
            "Waiting for space{} · needs {}, {} free",
            if *here { " on this computer" } else { "" },
            format_size(*needed),
            format_size(*free)
        ),
        DownloadState::Copying => {
            let folder = row.folder.file_name().unwrap_or(row.folder.as_os_str());
            format!(
                "{} · Copying to “{}”…",
                format_size(row.done),
                folder.to_string_lossy()
            )
        }
        DownloadState::Done => format!("{} · Done", format_size(row.done)),
        DownloadState::Failed(why) => why.clone(),
        DownloadState::Downloading => {
            let mut parts = vec![progress(row.done, row.total)];
            if let Some(speed) = speed {
                parts.push(format!("{}/s", format_size(speed)));
            }
            let retrying = row
                .streams
                .iter()
                .filter(|stream| stream.state == StreamState::Retrying)
                .count();
            match retrying {
                0 => {
                    let rest = row.total.map(|total| total.saturating_sub(row.done));
                    parts.extend(rest.zip(speed).and_then(|(rest, speed)| left(rest, speed)));
                }
                1 => parts.push("reconnecting one stream".into()),
                n => parts.push(format!("reconnecting {n} streams")),
            }
            if row.ranges == Some(false) {
                parts.push("one stream".into());
            }
            parts.join(" · ")
        }
    }
}

/// The links in what was typed or pasted, and the words that aren't any. A link copied without
/// its `https://` counts when it names a server and a file on it.
pub(super) fn links(text: &str) -> (Vec<Url>, Vec<String>) {
    let (mut links, mut others) = (Vec::new(), Vec::new());
    for word in text.split_whitespace() {
        let link = if is_url(OsStr::new(word)) {
            parse_url(word).ok()
        } else {
            bare(word)
        };
        match link {
            Some(link) if links.contains(&link) => {}
            Some(link) => links.push(link),
            None => others.push(word.to_owned()),
        }
    }
    (links, others)
}

fn bare(word: &str) -> Option<Url> {
    let (host, path) = word.split_once('/')?;
    let named = host.contains('.')
        && !host.starts_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    (named && !path.is_empty())
        .then(|| parse_url(&format!("https://{word}")).ok())
        .flatten()
}

/// What to say about words that aren't links.
pub(super) fn skipped(others: &[String]) -> Option<String> {
    let first = others.first()?;
    let mut name: String = first.chars().take(40).collect();
    if name.len() < first.len() {
        name.push('…');
    }
    // A password in a link is refused, and must not be shown again.
    if first.contains('@') {
        return Some("Links with a user name or password in them can't be used.".into());
    }
    Some(match others.len() {
        1 => format!("“{name}” is not a web link."),
        n => format!("“{name}” and {} more are not web links.", n - 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloads::tests::row;
    use xx_ops::downloads::StreamSnapshot;

    #[test]
    fn a_line_says_how_a_download_stands() {
        let mut running = row(
            1,
            DownloadState::Downloading,
            4_400_000_000,
            Some(6_100_000_000),
        );
        assert_eq!(
            line(&running, Some(48_000_000)),
            "4.4 of 6.1 GB · 48 MB/s · 35 s left".replace("48 MB", &format_size(48_000_000))
        );
        let stream = |state| StreamSnapshot {
            first: 0,
            len: Some(1),
            done: 0,
            state,
        };
        running.streams = vec![
            stream(StreamState::Retrying),
            stream(StreamState::Receiving),
        ];
        assert!(line(&running, None).ends_with("GB · reconnecting one stream"));
        running.streams.clear();
        running.ranges = Some(false);
        assert!(line(&running, None).ends_with("GB · one stream"));
        let paused = row(1, DownloadState::Paused, 0, None);
        assert_eq!(line(&paused, None), "Paused");
        let failed = row(1, DownloadState::Failed("No.".into()), 5, None);
        assert_eq!(line(&failed, None), "No.");
        let mut copying = row(1, DownloadState::Copying, 5_000_000, Some(5_000_000));
        copying.folder = "/mnt/films".into();
        assert!(line(&copying, None).ends_with(" · Copying to “films”…"));
        let state = DownloadState::NoSpace {
            needed: 2,
            free: 1,
            here: true,
        };
        let full = line(&row(1, state, 0, None), None);
        assert!(full.starts_with("Waiting for space on this computer · needs "));
    }

    #[test]
    fn the_time_left_is_rounded_to_what_matters() {
        assert_eq!(left(10, 100).unwrap(), "1 s left");
        assert_eq!(left(36, 1).unwrap(), "36 s left");
        assert_eq!(left(301, 1).unwrap(), "6 min left");
        assert_eq!(left(7_800, 1).unwrap(), "2 h 10 min left");
        assert_eq!(left(200_000, 1), None);
        assert_eq!(left(5, 0), None);
    }

    #[test]
    fn links_are_picked_out_of_what_was_pasted() {
        let (found, others) = links(
            "https://a.org/x.iso  HTTP://b.org/y\ncdn.kernel.org/pub/linux.tar.xz https://a.org/x.iso",
        );
        let found: Vec<_> = found.iter().map(Url::as_str).collect();
        assert_eq!(
            found,
            [
                "https://a.org/x.iso",
                "http://b.org/y",
                "https://cdn.kernel.org/pub/linux.tar.xz"
            ]
        );
        assert!(others.is_empty());
        let (found, others) = links("notes.txt ftp://a.org/x src/main.rs https:// example.org");
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(others.len(), 5);
        assert!(skipped(&others).unwrap().contains("“notes.txt” and 4 more"));
        let (found, others) = links("https://me:secret@a.org/x");
        assert!(found.is_empty() && !skipped(&others).unwrap().contains("secret"));
    }
}
