//! Dolphin's Trash limits, followed here too (S9). They are read from `ktrashrc` each time, and
//! never written: Dolphin's settings are where they are changed. Only a limit that is written
//! there as turned on counts. Linux only.

#[cfg(any(target_os = "linux", test))]
use std::path::Path;

use gpui::{App, AppContext, Global};
use xx_desktop::kde::KdeGlobals;
use xx_ops::{TrashLimits, WhenFull};

#[derive(Default)]
struct Running {
    now: bool,
    again: bool,
}
impl Global for Running {}

fn read() -> KdeGlobals {
    let file = xx_desktop::xdg::config_home().join("ktrashrc");
    KdeGlobals::parse(&std::fs::read_to_string(file).unwrap_or_default())
}

/// The limits on the Trash folder `folder`, which is the name of its group. A value that can't
/// be read counts as no limit.
fn limits(rc: &KdeGlobals, folder: &str) -> TrashLimits {
    let on = |key| matches!(rc.get(folder, key), Some("true" | "1" | "yes" | "on"));
    let days = rc.get(folder, "Days").and_then(|days| days.parse().ok());
    let percent = (rc.get(folder, "Percent"))
        .and_then(|percent| percent.parse::<f64>().ok())
        .filter(|percent| (0.001..=100.).contains(percent));
    let when_full = match rc.get(folder, "LimitReachedAction") {
        Some("1") => WhenFull::DeleteOldest,
        Some("2") => WhenFull::DeleteLargest,
        _ => WhenFull::Warn,
    };
    TrashLimits {
        days: days.filter(|days| on("UseTimeLimit") && *days > 0),
        size: percent
            .filter(|_| on("UseSizeLimit"))
            .map(|percent| (percent, when_full)),
    }
}

fn any(rc: &KdeGlobals) -> bool {
    (rc.groups().into_iter()).any(|folder| limits(rc, folder) != TrashLimits::default())
}

/// What the settings pane says: a line for each Trash folder with limits.
#[cfg(target_os = "linux")]
pub(crate) fn lines() -> Vec<String> {
    described(&read(), &xx_desktop::xdg::data_home().join("Trash"))
}

#[cfg(any(target_os = "linux", test))]
fn described(rc: &KdeGlobals, home: &Path) -> Vec<String> {
    let mut lines: Vec<String> = (rc.groups().into_iter())
        .filter_map(|folder| {
            let limits = limits(rc, folder);
            let mut parts = Vec::new();
            if let Some(days) = limits.days {
                let days = if days == 1 {
                    "1 day".to_owned()
                } else {
                    format!("{days} days")
                };
                parts.push(format!("items are deleted after {days}"));
            }
            if let Some((percent, when)) = limits.size {
                let then = match when {
                    WhenFull::Warn => "nothing is deleted when it takes more",
                    WhenFull::DeleteOldest => "the oldest items go first",
                    WhenFull::DeleteLargest => "the largest items go first",
                };
                parts.push(format!("it may take {percent}% of the disk, and {then}"));
            }
            let name = if Path::new(folder) == home {
                "Home".to_owned()
            } else {
                folder.to_owned()
            };
            (!parts.is_empty()).then(|| format!("{name}: {}.", parts.join("; ")))
        })
        .collect();
    lines.sort();
    lines
}

/// Delete what is past the limits, in the background: at the start, and after the Trash
/// changed. Without limits the Trash isn't even listed.
pub(crate) fn apply(cx: &mut App) {
    if cfg!(any(test, not(target_os = "linux"))) {
        return;
    }
    let running = cx.default_global::<Running>();
    if running.now {
        running.again = true;
        return;
    }
    running.now = true;
    let task = cx.background_spawn(async {
        let rc = read();
        if !any(&rc) {
            return None;
        }
        Some(xx_ops::expire_trash(
            &xx_ops::Trash::system(&xx_desktop::xdg::data_home()),
            // A name that isn't UTF-8 can't be a group, so it has no limits.
            &|folder| {
                (folder.to_str()).map_or_else(TrashLimits::default, |folder| limits(&rc, folder))
            },
            jiff::Zoned::now().datetime(),
            &xx_ops::JobControl::default(),
        ))
    });
    cx.spawn(async move |cx| {
        let expired = task.await;
        cx.update(|cx| {
            if let Some(expired) = expired {
                if expired.items > 0 {
                    tracing::info!(
                        "deleted {} items past the Trash limits in ktrashrc",
                        expired.items
                    );
                    crate::shell::trash_emptied_some(cx);
                }
                if !expired.errors.is_empty() {
                    tracing::warn!(
                        "{} items past the Trash limits couldn't be deleted",
                        expired.errors.len()
                    );
                }
                if !expired.full.is_empty() {
                    tracing::warn!("a Trash is over its size limit in ktrashrc");
                }
            }
            let running = cx.default_global::<Running>();
            running.now = false;
            if std::mem::take(&mut running.again) {
                apply(cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_limits_turned_on_in_ktrashrc_count() {
        let rc = KdeGlobals::parse(
            "[/home/u/.local/share/Trash]\nDays=30\nLimitReachedAction=1\nPercent=12.5\n\
             UseSizeLimit=true\nUseTimeLimit=true\n\n\
             [/mnt/a/.Trash-1000]\nDays=7\nPercent=10\nUseSizeLimit=false\n\n\
             [/mnt/b/.Trash-1000]\nDays=0\nPercent=ten\nUseSizeLimit=true\nUseTimeLimit=true\n\n\
             [/mnt/c/.Trash-1000]\nPercent=5\nUseSizeLimit=true\n",
        );
        assert_eq!(
            limits(&rc, "/home/u/.local/share/Trash"),
            TrashLimits {
                days: Some(30),
                size: Some((12.5, WhenFull::DeleteOldest)),
            }
        );
        for none in ["/mnt/a/.Trash-1000", "/mnt/b/.Trash-1000", "/mnt/d"] {
            assert_eq!(limits(&rc, none), TrashLimits::default(), "{none}");
        }
        assert!(any(&rc) && !any(&KdeGlobals::parse("[/mnt/a]\nDays=7\n")));
        assert_eq!(
            described(&rc, Path::new("/home/u/.local/share/Trash")),
            [
                "/mnt/c/.Trash-1000: it may take 5% of the disk, and nothing is deleted when it takes more.",
                "Home: items are deleted after 30 days; it may take 12.5% of the disk, and the oldest items go first.",
            ]
        );
    }
}
