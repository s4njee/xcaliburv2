//! Handoff of confined BRW-4 copies to the desktop's default application.

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
    time::Duration,
};

use crate::{
    bb,
    browser::{Browser, NestedArchive, Tab},
    extract_view::button,
    scale::px,
    theme::Palette,
};
use gpui::{AnyElement, Context, IntoElement, Role, div, prelude::*};
use xt_core::{
    engine::{browse::EntryKind, cancel::CancelToken},
    member_run::{MemberCopy, MemberRun},
    messages::UserMessage,
};

pub(crate) struct Workspace {
    root: PathBuf,
    run: OnceLock<Result<Arc<MemberRun>, String>>,
}

static SHARED_WORKSPACE: LazyLock<Mutex<Weak<Workspace>>> =
    LazyLock::new(|| Mutex::new(Weak::new()));

impl Workspace {
    fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            run: OnceLock::new(),
        }
    }

    fn shared() -> Arc<Self> {
        let mut weak = SHARED_WORKSPACE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = weak.upgrade() {
            return existing;
        }
        let workspace = Arc::new(Self::with_root(MemberRun::default_root()));
        *weak = Arc::downgrade(&workspace);
        workspace
    }

    pub(crate) fn run(&self) -> Result<Arc<MemberRun>, String> {
        self.run
            .get_or_init(|| {
                MemberRun::start(&self.root).map_err(|error| {
                    format!("Could not prepare a private temporary folder. {error}")
                })
            })
            .clone()
    }
}

struct Opening {
    token: CancelToken,
    id: u64,
    label: String,
    visible: bool,
}

pub(crate) struct Members {
    workspace: Option<Arc<Workspace>>,
    next: u64,
    opening: Option<Opening>,
    copies: Vec<MemberCopy>,
    nested_bytes: u64,
    close_after: bool,
}

impl Members {
    pub(crate) fn drag_workspace(&mut self) -> Option<Arc<Workspace>> {
        (!self.close_after).then(|| self.workspace.get_or_insert_with(Workspace::shared).clone())
    }

    pub(crate) fn new(cx: &mut Context<Browser>) -> Self {
        let workspace = Workspace::shared();
        if !cfg!(test) {
            let bootstrap = workspace.clone();
            cx.background_spawn(async move {
                if let Err(error) = bootstrap.run() {
                    tracing::warn!(%error, "could not prepare the archive member workspace");
                }
            })
            .detach();
        }
        Self {
            workspace: Some(workspace),
            next: 0,
            opening: None,
            copies: Vec::new(),
            nested_bytes: 0,
            close_after: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_root(&mut self, root: PathBuf) {
        self.workspace = Some(Arc::new(Workspace::with_root(root)));
    }
}

impl Drop for Members {
    fn drop(&mut self) {
        if let Some(opening) = &self.opening {
            opening.token.cancel();
        }
    }
}

impl Browser {
    pub(crate) fn member_unavailable(&self, allow_folder: bool) -> Option<&'static str> {
        if self.members.close_after {
            return Some("xxtract is closing.");
        }
        let Some(row) = self.tab().and_then(Tab::current) else {
            return Some("Select an archive entry first.");
        };
        if allow_folder && row.folder {
            return None;
        }
        if self.members.opening.is_some() {
            return Some("Another archive member is being prepared.");
        }
        if row.folder {
            return Some("View opens files. Press Enter to browse folders.");
        }
        if row.encrypted == Some(true) {
            return Some("Opening encrypted members needs xc support (ENC-1).");
        }
        if row.entry.is_none() || !matches!(row.kind, EntryKind::File | EntryKind::Hardlink) {
            return Some("This entry has no file contents to open.");
        }
        if row.size > u64::from(self.temp_limits.open_mib) << 20 {
            return Some("This member exceeds the temporary copy limit. Use Extract to…");
        }
        None
    }

    pub(crate) fn open_current_member(&mut self, cx: &mut Context<Self>) {
        self.prepare_member(false, cx);
    }

    pub(crate) fn open_member_or_nested_archive(&mut self, cx: &mut Context<Self>) {
        self.prepare_member(true, cx);
    }

    fn prepare_member(&mut self, browse_archive: bool, cx: &mut Context<Self>) {
        if let Some(reason) = self.member_unavailable(false) {
            self.notice = Some(reason.into());
            cx.notify();
            return;
        }
        let Some(tab) = self.tab() else {
            return;
        };
        let Some(row) = tab.current() else {
            return;
        };
        let Some(session) = tab.session().cloned() else {
            return;
        };
        let entry = row.entry.expect("validated archive entry");
        let name = row.name.clone();
        let archive = session.info.path.clone();
        let nested = (browse_archive
            && xt_core::engine::archive::Format::from_path(std::path::Path::new(&row.name))
                .is_some())
        .then(|| {
            let (depth, destination) = tab.nested.as_ref().map_or_else(
                || (1, crate::extract_ui::archive_parent(&archive).to_owned()),
                |parent| (parent.depth + 1, parent.destination.clone()),
            );
            NestedArchive { depth, destination }
        });
        if nested.as_ref().is_some_and(|nested| {
            nested.depth > xt_core::engine::browse::OpenOptions::DEFAULT_MAX_DEPTH
        }) {
            self.notice =
                Some("This archive is nested too deeply. Extract it to open it separately.".into());
            cx.notify();
            return;
        }
        let mut byte_limit = u64::from(self.temp_limits.open_mib) << 20;
        if nested.is_some() {
            byte_limit = byte_limit.saturating_sub(self.members.nested_bytes);
            if row.size > byte_limit || byte_limit == 0 {
                self.notice = Some("The nested archive exceeds the remaining temporary space limit. Use Extract to…".into());
                cx.notify();
                return;
            }
        }
        let opening_archive = nested.is_some();

        self.members.next += 1;
        let id = self.members.next;
        let token = CancelToken::new();
        self.members.opening = Some(Opening {
            token: token.clone(),
            id,
            label: name,
            visible: false,
        });
        self.notice = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(opening) = &mut this.members.opening
                    && opening.id == id
                {
                    opening.visible = true;
                    cx.notify();
                }
            });
        })
        .detach();

        let workspace = self
            .members
            .workspace
            .get_or_insert_with(Workspace::shared)
            .clone();
        cx.spawn(async move |this, cx| {
            let cancel = token.clone();
            let copied = cx
                .background_spawn(async move {
                    let run = workspace.run()?;
                    let copy = run
                        .copy(&session, entry, byte_limit, &cancel)
                        .map_err(|error| {
                            let message = UserMessage::for_error(&archive, &error);
                            format!("{} {}", message.body, message.action)
                        })?;
                    #[cfg(windows)]
                    if !opening_archive && may_run_code(copy.path()) {
                        return Err("This file type can run code. Use Extract to…".into());
                    }
                    let bytes = if opening_archive {
                        std::fs::metadata(copy.path())
                            .map_err(|error| error.to_string())?
                            .len()
                    } else {
                        0
                    };
                    Ok((copy, bytes))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.members.opening.as_ref().map(|opening| opening.id) != Some(id) {
                    return;
                }
                let opening = this.members.opening.take().expect("matched the opening");
                if !token.is_cancelled() {
                    match copied {
                        Ok((copy, bytes)) if let Some(nested) = nested => {
                            let path = copy.path().to_owned();
                            this.members.nested_bytes += bytes;
                            // Keep the on-disk source available for jobs even if its tab closes.
                            this.members.copies.push(copy);
                            this.add_archive_tab(path, Some(nested), cx);
                        }
                        Ok((copy, _)) if crate::job_ui::open_path(copy.path(), cx) => {
                            this.members.copies.push(copy);
                            this.notice =
                                Some(format!("Opened a temporary copy of {}", opening.label));
                        }
                        Ok(_) => {
                            this.notice =
                                Some("Could not hand the copied file to the desktop.".into());
                        }
                        Err(error) => this.notice = Some(error),
                    }
                } else {
                    this.notice = Some("Opening was cancelled.".into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn defer_close_for_member(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.members.close_after {
            return true;
        }
        if let Some(opening) = &mut self.members.opening {
            opening.token.cancel();
            opening.visible = true;
        } else if self.members.copies.is_empty()
            && !self.member_drag.has_resources()
            && !self
                .members
                .workspace
                .as_deref()
                .and_then(|workspace| workspace.run.get())
                .is_some_and(Result::is_ok)
        {
            return false;
        }
        self.members.close_after = true;
        self.member_drag.cancel();
        // Keep the event loop alive until any cancelled copy finishes and
        // all handed-off files have been removed on the worker.
        cx.spawn_in(window, async move |this, cx| {
            let cleanup = loop {
                let Ok(ready) = this.update_in(cx, |this, _, _| {
                    (this.members.opening.is_none() && this.member_drag.pending == 0).then(|| {
                        (
                            std::mem::take(&mut this.members.copies),
                            this.members.workspace.take(),
                            std::mem::take(&mut this.member_drag),
                        )
                    })
                }) else {
                    return;
                };
                if let Some(cleanup) = ready {
                    break cleanup;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
            };
            cx.background_spawn(async move { drop(cleanup) }).await;
            let _ = this.update_in(cx, |this, window, _| {
                this.desktop_flow = None;
                window.remove_window();
            });
        })
        .detach();
        cx.notify();
        true
    }

    pub(crate) fn member_status(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let opening = self
            .members
            .opening
            .as_ref()
            .filter(|opening| opening.visible)?;
        let cancelling = opening.token.is_cancelled();
        let message = if cancelling {
            format!("Cancelling opening {}", opening.label)
        } else {
            format!("Preparing a temporary copy of {}", opening.label)
        };
        Some(
            div()
                .id("member-opening")
                .debug_selector(|| "member-opening".into())
                .role(Role::Status)
                .flex()
                .items_center()
                .gap(px(8.))
                .max_w(px(440.))
                .child(bb::status_dot(
                    "member-progress",
                    "Opening",
                    bb::Dot::Downloading,
                    p,
                ))
                .child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(message),
                )
                .when(!cancelling, |d| {
                    d.child(button(
                        "cancel-member-opening",
                        "Cancel",
                        bb::Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(opening) = &this.members.opening {
                                opening.token.cancel();
                            }
                            cx.notify();
                        },
                    ))
                })
                .into_any_element(),
        )
    }
}

#[cfg(windows)]
fn may_run_code(path: &std::path::Path) -> bool {
    use std::{
        ffi::{OsStr, OsString},
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows::{Win32::UI::Shell::AssocIsDangerous, core::PCWSTR};

    let Some(name) = path.file_name() else {
        return false;
    };
    let mut wide: Vec<u16> = name.encode_wide().collect();
    let Some(dot) = wide.iter().rposition(|&unit| unit == u16::from(b'.')) else {
        return false;
    };
    let extension = OsString::from_wide(&wide[dot..]);
    // App Installer and ClickOnce packages may run code even on systems whose Shell
    // does not classify their associations as unsafe.
    if [
        ".appinstaller",
        ".appx",
        ".appxbundle",
        ".msix",
        ".msixbundle",
        ".application",
    ]
    .iter()
    .any(|suffix| extension.eq_ignore_ascii_case(OsStr::new(suffix)))
    {
        return true;
    }
    wide.push(0);
    // SAFETY: the temporary extension is NUL-terminated and lives through the read-only query.
    unsafe { AssocIsDangerous(PCWSTR(wide[dot..].as_ptr())).as_bool() }
}
