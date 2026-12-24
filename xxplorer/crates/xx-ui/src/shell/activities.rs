//! Activities ▸ in the menu on Plasma (B25): the activities the selection is linked to, as
//! Dolphin's menu has them.

use std::path::PathBuf;

use gpui::{AppContext as _, Context};

use super::*;

/// Looking up more than this would keep the menu waiting. For more, no activity is ticked, and
/// a click links.
const LOOK_UP: usize = 100;

fn linked(paths: &[PathBuf]) -> Vec<String> {
    match paths.len() > LOOK_UP {
        true => Vec::new(),
        false => xx_desktop::recent::linked_activities(&xx_desktop::xdg::data_home(), paths),
    }
}

/// None with a single activity, which is what Plasma starts with.
fn menu(
    activities: Vec<xx_sys::plasma_activities::Activity>,
    linked: &[String],
) -> Option<MenuItem> {
    if activities.len() < 2 {
        return None;
    }
    let rows = activities.into_iter().map(|activity| {
        let on = linked.contains(&activity.id);
        let action = if on { "unlink" } else { "link" };
        MenuItem::new(format!("activity-{action}:{}", activity.id), activity.name).checked(on)
    });
    Some(
        MenuItem::new("activities", "Activities")
            .icon("icons/link.svg")
            .submenu(rows.collect::<Vec<_>>()),
    )
}

impl Shell {
    pub(super) fn activities_menu(&self, targets: &[PathBuf]) -> Option<MenuItem> {
        if self.is_trash() || !crate::plasma::is_session() {
            return None;
        }
        let activities = xx_sys::plasma_activities::session()?.list().ok()?;
        menu(activities, &linked(targets))
    }

    /// `item`: "link:" or "unlink:", and the activity's id.
    pub(super) fn run_activity_item(
        &mut self,
        item: &str,
        targets: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some((action, id)) = item.split_once(':') else {
            return;
        };
        let (link, id) = (action == "link", id.to_owned());
        let task = cx.background_spawn(async move {
            // Links are kept for a file, not for the ways to it.
            let paths: Vec<PathBuf> = (targets.into_iter())
                .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
                .collect();
            match xx_sys::plasma_activities::session() {
                Some(activities) => {
                    (activities.set_linked(&paths, &id, link)).map_err(|e| e.to_string())
                }
                None => Err("the activity manager isn't running".to_owned()),
            }
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    let what = if link { "link" } else { "unlink" };
                    this.status_notice(format!("Couldn't {what} everything · {error}"), cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_several_activities_make_a_menu() {
        let activity = |id: &str| xx_sys::plasma_activities::Activity {
            id: id.into(),
            name: id.to_uppercase(),
        };
        assert!(menu(vec![activity("a")], &[]).is_none());
        assert!(menu(vec![activity("a"), activity("b")], &["b".into()]).is_some());
    }
}
