//! What xxplorer's item in the Mac's menu bar shows (MAC-H10), off by default: the running jobs,
//! the space free on each drive and the recent folders.

use std::path::PathBuf;

use gpui::{App, AppContext, Global};
use xx_core::format_size;
use xx_sys::menu_bar_item::{self, Choice, Row};

/// Free bytes read when the menu last opened, newer than the volume list's.
#[derive(Default)]
struct Free(Vec<(PathBuf, u64)>);
impl Global for Free {}

pub(crate) fn init(cx: &mut App) {
    let Some(choices) = menu_bar_item::install() else {
        return;
    };
    cx.set_global(Free::default());
    cx.spawn(async move |cx| {
        while let Ok(choice) = choices.recv().await {
            cx.update(|cx| chosen(choice, cx));
        }
    })
    .detach();
    if let Some(operations) = crate::operations::view(cx) {
        cx.observe(&operations, |_, cx| refresh(cx)).detach();
    }
    cx.observe_global::<crate::settings::Settings>(refresh)
        .detach();
    cx.observe_global::<crate::volumes::Volumes>(refresh)
        .detach();
    cx.observe_global::<crate::visits::Visits>(refresh).detach();
    refresh(cx);
}

fn chosen(choice: Choice, cx: &mut App) {
    match choice {
        Choice::Opening => read_free(cx),
        Choice::Show if cx.windows().is_empty() => {
            crate::menubar::open(xx_desktop::xdg::home(), cx)
        }
        Choice::Show => cx.activate(true),
        Choice::NewWindow => crate::menubar::open(xx_desktop::xdg::home(), cx),
        Choice::Folder(folder) => crate::menubar::open(folder, cx),
    }
}

/// Read the free space again. The volumes with a usage are local ones, which don't hang.
fn read_free(cx: &mut App) {
    let drives: Vec<PathBuf> = drives(cx).into_iter().map(|(_, path, _)| path).collect();
    let task = cx.background_spawn(async move {
        (drives.into_iter())
            .filter_map(|path| {
                let (free, _) = xx_core::fs::free_space(&path).ok()?;
                Some((path, free))
            })
            .collect()
    });
    cx.spawn(async move |cx| {
        let free = task.await;
        cx.update(|cx| {
            cx.set_global(Free(free));
            refresh(cx);
        });
    })
    .detach();
}

fn drives(cx: &App) -> Vec<(String, PathBuf, u64)> {
    (crate::volumes::listed(cx).into_iter())
        .filter_map(|volume| Some((volume.label, volume.mount_point?, volume.usage?.0)))
        .collect()
}

/// Bring the item up to date, or take it away when it is switched off.
pub(crate) fn refresh(cx: &mut App) {
    if !crate::settings::general(cx).menu_bar_item {
        menu_bar_item::hide();
        return;
    }
    let mut drives = drives(cx);
    if let Some(Free(newer)) = cx.try_global::<Free>() {
        for (_, path, free) in &mut drives {
            if let Some((_, now)) = newer.iter().find(|(at, _)| at == path) {
                *free = *now;
            }
        }
    }
    let (jobs, fraction) = crate::operations::menu_bar_jobs(cx);
    let recent = crate::menubar::named(&crate::visits::latest(8, cx));
    menu_bar_item::set(
        &fraction.map(percent).unwrap_or_default(),
        rows(&jobs, &drives, recent),
    );
}

fn percent(fraction: f64) -> String {
    // Done is said by the job going away.
    format!("{}%", (fraction * 100.).floor().clamp(0., 99.))
}

fn rows(
    jobs: &[(String, Option<f64>)],
    drives: &[(String, PathBuf, u64)],
    recent: Vec<(String, PathBuf)>,
) -> Vec<Row> {
    let mut rows = vec![Row::Item("New Window".into(), Choice::NewWindow)];
    let mut group = |heading: &str, items: Vec<Row>| {
        if !items.is_empty() {
            rows.push(Row::Separator);
            rows.push(Row::Heading(heading.into()));
            rows.extend(items);
        }
    };
    let job = |(what, fraction): &(String, Option<f64>)| {
        let text = match fraction {
            Some(fraction) => format!("{what} — {}", percent(*fraction)),
            None => what.clone(),
        };
        Row::Item(text, Choice::Show)
    };
    group("Jobs", jobs.iter().map(job).collect());
    let drive = |(name, path, free): &(String, PathBuf, u64)| {
        Row::Item(
            format!("{name} — {} free", format_size(*free)),
            Choice::Folder(path.clone()),
        )
    };
    group("Free Space", drives.iter().map(drive).collect());
    let folder = |(name, path)| Row::Item(name, Choice::Folder(path));
    group("Recent Folders", recent.into_iter().map(folder).collect());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_has_a_group_for_what_there_is() {
        let titles = |rows: Vec<Row>| -> Vec<String> {
            (rows.into_iter())
                .map(|row| match row {
                    Row::Separator => "-".into(),
                    Row::Heading(title) => format!("# {title}"),
                    Row::Item(title, _) => title,
                })
                .collect()
        };
        assert_eq!(titles(rows(&[], &[], Vec::new())), ["New Window"]);
        let all = rows(
            &[
                ("Copying to “Music”".into(), Some(0.999)),
                ("Deleting".into(), None),
            ],
            &[("Macintosh HD".into(), "/".into(), 12_000_000_000)],
            vec![("Docs".into(), "/Users/me/Docs".into())],
        );
        assert_eq!(
            all.last(),
            Some(&Row::Item(
                "Docs".into(),
                Choice::Folder("/Users/me/Docs".into())
            ))
        );
        let free = format!("Macintosh HD — {} free", format_size(12_000_000_000));
        assert_eq!(
            titles(all),
            [
                "New Window",
                "-",
                "# Jobs",
                "Copying to “Music” — 99%",
                "Deleting",
                "-",
                "# Free Space",
                &free,
                "-",
                "# Recent Folders",
                "Docs",
            ]
        );
    }
}
