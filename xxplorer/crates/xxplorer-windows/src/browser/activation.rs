//! WIN-S01 hooks for the provisional browser. The full tab model is a shell story.

use super::{Browser, Listing, Location};
use gpui::{
    App, AppContext, Bounds, ScrollStrategy, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions, px, size,
};
use std::{ffi::OsString, io, path::PathBuf};
use xx_sys::windows_cli;
use xx_sys::windows_instance::{Location as ReportedPane, Locations, OpenRequest, OpenTarget};

pub(super) fn arguments() -> io::Result<Option<OpenRequest>> {
    match windows_cli::parse(std::env::args_os().skip(1))? {
        windows_cli::Command::Open(request) => Ok(Some(request)),
        windows_cli::Command::Locations => Ok(None),
    }
}

#[derive(Clone)]
pub(super) struct Destination {
    pub folder: PathBuf,
    pub select: Vec<OsString>,
}

fn destinations(request: &OpenRequest) -> Vec<Destination> {
    let mut result: Vec<Destination> = Vec::new();
    for path in &request.paths {
        let (folder, selection) = if request.select {
            let Some((parent, name)) = path.parent().zip(path.file_name()) else {
                continue;
            };
            (parent, Some(name.to_owned()))
        } else {
            (path.as_path(), None)
        };
        if let Some(dest) = result.iter_mut().find(|dest| dest.folder == folder) {
            dest.select.extend(selection);
        } else {
            result.push(Destination {
                folder: folder.to_path_buf(),
                select: selection.into_iter().collect(),
            });
        }
    }
    result
}

pub(super) fn open(request: OpenRequest, report: &Locations, cx: &mut App) {
    let current = if request.target == OpenTarget::Current {
        cx.active_window()
            .and_then(|handle| handle.downcast::<Browser>())
            .or_else(|| {
                cx.windows()
                    .into_iter()
                    .find_map(|handle| handle.downcast::<Browser>())
            })
    } else {
        None
    };
    let mut current = current;
    for destination in destinations(&request) {
        if let Some(window) = current.take() {
            // This runs on the foreground GPUI task, after the second process has given
            // Windows the opportunity to permit a foreground change.
            let selection = destination.clone();
            if window
                .update(cx, move |browser, window, cx| {
                    window.activate_window();
                    browser.focus.focus(window, cx);
                    browser.bin_visible = false;
                    browser.navigate(Location::Folder(selection.folder), cx);
                    browser.pending_activation = selection.select;
                })
                .is_ok()
            {
                continue;
            }
        }
        if let Err(error) = open_window(destination, report.clone(), cx) {
            eprintln!("xxplorer: could not open a preview window: {error}");
        }
    }
}

fn open_window(
    destination: Destination,
    report: Locations,
    cx: &mut App,
) -> gpui::Result<WindowHandle<Browser>> {
    let integrated =
        std::env::var_os("XXPLORER_PREVIEW_INTEGRATED_CHROME").is_some_and(|value| value == "1");
    let preferred = size(px(1040.), px(680.));
    let initial = cx.primary_display().map_or(preferred, |display| {
        let available = display.bounds().size;
        size(
            preferred.width.min(available.width * 0.9),
            preferred.height.min(available.height * 0.85),
        )
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, initial, cx))),
        window_min_size: Some(size(px(400.), px(250.))),
        titlebar: Some(TitlebarOptions {
            title: Some("xxplorer · Windows preview".into()),
            appears_transparent: integrated,
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        if integrated && let Err(error) = crate::shell_chrome::enable_snap_hover(window) {
            eprintln!("xxplorer: could not attach native Snap hover: {error}");
        }
        cx.new(|cx| Browser::new(destination, report, integrated, window, cx))
    })
}

pub(super) struct WindowReport {
    id: u64,
    locations: Locations,
}

impl WindowReport {
    pub fn new(window: &Window, locations: Locations) -> Self {
        Self {
            id: window.window_handle().window_id().as_u64(),
            locations,
        }
    }
}

impl Drop for WindowReport {
    fn drop(&mut self) {
        self.locations.remove(self.id);
    }
}

impl Browser {
    pub(super) fn open_duplicate_window(&self, cx: &mut App) {
        if self.editing_name() || self.new_menu.is_some() {
            return;
        }
        let Some(folder) = self.location.path() else {
            return;
        };
        let report = self.location_report.locations.clone();
        let request = OpenRequest {
            target: OpenTarget::Window,
            paths: vec![folder.to_path_buf()],
            select: false,
            disk_usage: None,
        };
        // The shortcut is dispatched while this window is updating.
        cx.defer(move |cx| open(request, &report, cx));
    }

    pub(super) fn apply_activation_selection(&mut self) {
        let wanted = std::mem::take(&mut self.pending_activation);
        if wanted.is_empty() {
            return;
        }
        self.selection = self
            .rows()
            .iter()
            .enumerate()
            .filter_map(|(id, row)| wanted.contains(&row.name).then_some(id))
            .collect();
        self.selected = self.selection.first().copied();
        if let Some(id) = self.selected {
            self.scroll.scroll_to_item(id, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn publish_activation_location(&self) {
        let report = &self.location_report;
        let Some(folder) = self.location.path().filter(|_| !self.bin_visible) else {
            report.locations.remove(report.id);
            return;
        };
        let selected = self
            .selection
            .iter()
            .take(xx_sys::windows_instance::MAX_REPORTED_SELECTION)
            .filter_map(|id| self.rows().get(*id).map(|row| row.path.clone()))
            .collect();
        report.locations.publish(
            report.id,
            vec![ReportedPane {
                window: report.id,
                pane: 0,
                folder: folder.to_path_buf(),
                items: self.rows().len(),
                loading: matches!(self.listing, Listing::Loading),
                selected,
                disk_usage: None,
            }],
        );
    }
}
