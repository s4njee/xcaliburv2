//! Windows taskbar progress and private result routing for completion notifications.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, App, Global, SharedString, SystemNotification, SystemNotificationAction,
    Window, WindowId,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use xt_core::engine::job::Status;
use xx_winapi::{
    shell_item,
    taskbar::{self, Progress},
};

const RESULT_LIMIT: usize = 64;
const REVEAL: &str = "reveal-result";

pub(crate) enum ResultLocation {
    Folder(PathBuf),
    Item(PathBuf),
    Batch(AnyWindowHandle),
}

#[derive(Default)]
struct DesktopJobs {
    notifications: bool,
    progress: HashMap<WindowId, (Progress, Instant)>,
    results: VecDeque<(SharedString, ResultLocation)>,
    next_tag: u32,
}

impl Global for DesktopJobs {}

impl DesktopJobs {
    fn remember_result(
        &mut self,
        location: ResultLocation,
    ) -> (SharedString, Option<SharedString>) {
        self.next_tag += 1;
        let tag: SharedString = format!("{:08x}{:08x}", std::process::id(), self.next_tag).into();
        let expired = if self.results.len() == RESULT_LIMIT {
            self.results.pop_front().map(|(tag, _)| tag)
        } else {
            None
        };
        self.results.push_back((tag.clone(), location));
        (tag, expired)
    }

    fn take_result(&mut self, tag: &str) -> Option<ResultLocation> {
        let index = self
            .results
            .iter()
            .position(|(saved, _)| saved.as_ref() == tag)?;
        self.results.remove(index).map(|(_, location)| location)
    }
}

pub(crate) fn init(cx: &mut App) {
    let portable =
        std::env::current_exe().is_ok_and(|exe| exe.with_file_name("xxtract.portable").is_file());
    cx.set_global(DesktopJobs {
        notifications: !portable,
        ..DesktopJobs::default()
    });
    cx.on_window_closed(|cx, closed| {
        let jobs = cx.global_mut::<DesktopJobs>();
        jobs.progress.remove(&closed);
        let mut expired = Vec::new();
        jobs.results.retain(|(tag, result)| {
            if matches!(result, ResultLocation::Batch(window) if window.window_id() == closed) {
                expired.push(tag.clone());
                false
            } else {
                true
            }
        });
        for tag in expired {
            cx.dismiss_system_notification(&tag);
        }
    })
    .detach();
    if portable {
        return;
    }
    cx.set_app_identity(crate::APP_ID, "xxtract");
    cx.on_system_notification_response(|response, cx| {
        if response
            .action_id
            .as_ref()
            .is_some_and(|id| id.as_ref() != REVEAL)
        {
            return;
        }
        let Some(result) = cx.global_mut::<DesktopJobs>().take_result(&response.tag) else {
            return;
        };
        cx.dismiss_system_notification(&response.tag);
        let (path, is_folder) = match result {
            ResultLocation::Folder(path) => (path, true),
            ResultLocation::Item(path) => (path, false),
            ResultLocation::Batch(handle) => {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                return;
            }
        };
        cx.background_executor()
            .spawn(async move {
                let opened = std::path::absolute(path).and_then(|path| {
                    if is_folder {
                        shell_item::open(&path)
                    } else {
                        shell_item::show(&path, false)
                    }
                });
                if let Err(error) = opened {
                    tracing::debug!(%error, "could not reveal the archive job result");
                }
            })
            .detach();
    });
}

pub(crate) fn progress(window: &Window, value: Progress, cx: &mut App) {
    if cfg!(test) || !cx.has_global::<DesktopJobs>() {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let id = window.window_handle().window_id();
    let progress = &mut cx.global_mut::<DesktopJobs>().progress;
    if value == Progress::None {
        if progress.remove(&id).is_none() {
            return;
        }
    } else {
        // The Shell can create or recreate the taskbar button after a job starts.
        if progress
            .get(&id)
            .is_some_and(|(shown, sent)| *shown == value && sent.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        progress.insert(id, (value, Instant::now()));
    }
    taskbar::show_for_window(handle.hwnd.get(), value);
}

pub(crate) fn completed(operation: &str, status: Status, location: ResultLocation, cx: &mut App) {
    if !cx
        .try_global::<DesktopJobs>()
        .is_some_and(|jobs| jobs.notifications)
    {
        return;
    }
    let body = match status {
        Status::Succeeded => "Completed",
        Status::Partial if matches!(&location, ResultLocation::Batch(_)) => "Completed with issues",
        Status::Partial => "Completed with errors",
        Status::Cancelled | Status::Failed => return,
    };
    let label = match &location {
        ResultLocation::Batch(_) => "Show batch results",
        _ => "Show in Explorer",
    };
    let (tag, expired) = cx.global_mut::<DesktopJobs>().remember_result(location);
    if let Some(tag) = expired {
        cx.dismiss_system_notification(&tag);
    }
    cx.show_system_notification(SystemNotification {
        tag,
        title: operation.to_owned().into(),
        body: body.into(),
        actions: vec![SystemNotificationAction {
            id: REVEAL.into(),
            label: label.into(),
        }],
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_route_multiple_results_without_putting_paths_in_tags() {
        let mut jobs = DesktopJobs::default();
        let first = PathBuf::from("some private extracted folder");
        let second = PathBuf::from("another private archive.zip");
        let (folder, _) = jobs.remember_result(ResultLocation::Folder(first.clone()));
        let (item, _) = jobs.remember_result(ResultLocation::Item(second.clone()));
        assert_ne!(folder, item);
        assert!(
            folder
                .bytes()
                .chain(item.bytes())
                .all(|byte| byte.is_ascii_hexdigit())
        );
        assert!(
            matches!(jobs.take_result(&item), Some(ResultLocation::Item(path)) if path == second)
        );
        assert!(
            matches!(jobs.take_result(&folder), Some(ResultLocation::Folder(path)) if path == first)
        );
        assert!(jobs.take_result(&item).is_none());
    }
}
