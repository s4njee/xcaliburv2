//! Stage archive selections off-thread, then offer their temporary files to
//! the native file manager. No archive data is modified by the drag.

use std::{
    collections::HashSet,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{
    Context, ExternalDragPayload, FileDragPaths, IntoElement, Render, Stateful, Window, div,
    prelude::*,
};
use xt_core::{
    browse::ArchiveSession,
    engine::{browse::NodeId, cancel::CancelToken},
    fmt,
    member_run::{DRAG_ENTRIES, DRAG_LIMIT, DragCopy},
};

use crate::{browser::Browser, scale::px, theme::Palette};

#[derive(Default)]
pub(crate) struct MemberDrag {
    staged: Option<Staged>,
    handed_off: Vec<Arc<DragCopy>>,
    pub(crate) pending: usize,
    #[cfg(windows)]
    copying: Option<CancelToken>,
}

struct Staged {
    archive: Arc<ArchiveSession>,
    nodes: HashSet<NodeId>,
    byte_limit: u64,
    token: CancelToken,
    state: Arc<Stage>,
}

#[derive(Default)]
struct Stage {
    result: OnceLock<Result<Arc<DragCopy>, String>>,
    requested_early: AtomicBool,
    handed_off: AtomicBool,
}

impl MemberDrag {
    pub(crate) fn cancel(&self) {
        if let Some(staged) = &self.staged {
            staged.token.cancel();
        }
        #[cfg(windows)]
        self.cancel_copy();
    }

    #[cfg(windows)]
    pub(crate) fn cancel_copy(&self) -> bool {
        if let Some(token) = &self.copying {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub(crate) fn has_resources(&self) -> bool {
        self.pending != 0 || self.staged.is_some() || !self.handed_off.is_empty()
    }

    /// Release the index retained for a repeat drag when its archive is about to be edited.
    pub(crate) fn release_index(&mut self, archive: &Arc<ArchiveSession>, cx: &Context<Browser>) {
        if self
            .staged
            .as_ref()
            .is_some_and(|stage| Arc::ptr_eq(&stage.archive, archive))
            && let Some(staged) = self.staged.take()
        {
            staged.token.cancel();
            // The staged files can take time to remove. Release the archive handle first.
            drop(staged.archive);
            cx.background_spawn(async move { drop(staged.state) })
                .detach();
        }
    }
}

impl Drop for MemberDrag {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Default)]
pub(crate) struct DragGesture(OnceLock<Arc<Stage>>);

struct Preview(Option<Arc<Stage>>);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        div().when_some(self.0.as_ref(), |d, state| {
            let label = match state.result.get() {
                None => "Preparing archive items…".into(),
                Some(Err(_)) => "Cannot drag these items".into(),
                Some(Ok(copy)) => {
                    fmt::count(copy.paths.len() as u64)
                        + if copy.paths.len() == 1 {
                            " item"
                        } else {
                            " items"
                        }
                }
            };
            d.bg(p.bg_elevated)
                .text_color(p.text_body)
                .px(px(10.))
                .py(px(4.))
                .child(label)
        })
    }
}

impl Browser {
    #[cfg(windows)]
    pub(crate) fn copy_archive_members(&mut self, _window: &Window, cx: &mut Context<Self>) {
        if self.member_drag.copying.is_some() {
            return;
        }
        let Some(tab) = self.tab() else { return };
        let Some(archive) = tab.session().cloned() else {
            return;
        };
        let Some(id) = tab.current().map(|row| row.id) else {
            return;
        };
        if tab.selection.contains(id) && tab.selection.count > DRAG_ENTRIES as usize {
            self.notice = Some(DRAG_LIMIT.into());
            cx.notify();
            return;
        }
        let nodes = tab.selection.drag_ids(&tab.view, id);
        let byte_limit = u64::from(self.temp_limits.drag_mib) << 20;
        let Some(workspace) = self.members.drag_workspace() else {
            return;
        };
        #[cfg(not(test))]
        let publish = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use xx_winapi::clipboard;
            let Some(RawWindowHandle::Win32(handle)) = HasWindowHandle::window_handle(_window)
                .ok()
                .map(|handle| handle.as_raw())
            else {
                self.notice = Some("Could not find the window for clipboard copy.".into());
                cx.notify();
                return;
            };
            let owner = handle.hwnd.get();
            let sequence = clipboard::sequence();
            move |copy: &DragCopy| {
                let paths: Vec<_> = copy.paths.iter().map(|(path, _)| path.clone()).collect();
                clipboard::put_file_copies_if_current(&paths, owner, sequence)
                    .map_err(|error| format!("Could not copy the archive items. {error}"))
            }
        };
        #[cfg(test)]
        let publish = |_: &DragCopy| Ok::<_, String>(true);

        let token = CancelToken::new();
        self.member_drag.copying = Some(token.clone());
        self.member_drag.pending += 1;
        self.notice = Some("Preparing archive items to copy… Press Escape to cancel.".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move {
                let run = workspace.run()?;
                let copy = run.drag_copy(&archive, &nodes, byte_limit, &token)
                    .map_err(|error| {
                        if error.is_cancelled() { "Copy cancelled.".into() }
                        else { format!("Could not copy the archive items. {error}") }
                    })?;
                if token.is_cancelled() {
                    return Err("Copy cancelled.".into());
                }
                if publish(&copy)? {
                    Ok(Arc::new(copy))
                } else {
                    Err("The clipboard changed while the files were being prepared. Copy them again to paste.".into())
                }
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.member_drag.copying = None;
                this.member_drag.pending -= 1;
                this.notice = Some(match result {
                    Ok(copy) => {
                        let count = copy.paths.len();
                        this.member_drag.handed_off.push(copy);
                        format!("Copied {}. Paste in Explorer while xxtract is open.",
                            if count == 1 { "one item".into() } else { format!("{count} items") })
                    }
                    Err(error) => error,
                });
                cx.notify();
            });
        }).detach();
    }

    pub(crate) fn hook_member_drag(
        &self,
        row: Stateful<gpui::Div>,
        id: NodeId,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let browser = cx.weak_entity();
        let for_payload = browser.clone();
        row.on_drag(DragGesture::default(), move |drag, _, _, cx| {
            let stage = browser
                .update(cx, |this, cx| this.begin_member_drag(id, cx))
                .ok()
                .flatten();
            if let Some(stage) = &stage {
                let _ = drag.0.set(stage.clone());
            }
            cx.new(|_| Preview(stage))
        })
        .external_drag_payload(move |drag: &DragGesture, _, cx| {
            let stage = drag.0.get()?;
            let copy = match stage.result.get() {
                Some(Ok(copy)) => copy,
                Some(Err(_)) => return None,
                None => {
                    // GPUI 0.3.5 asks only once, when leaving the viewport.
                    // A retry of the same selection can use the staged copies.
                    stage.requested_early.store(true, Ordering::Relaxed);
                    return None;
                }
            };
            stage.handed_off.store(true, Ordering::Relaxed);
            let _ = for_payload.update(cx, |this, cx| {
                this.member_drag.handed_off.push(copy.clone());
                this.notice = None;
                cx.notify();
            });
            Some(ExternalDragPayload::Files(FileDragPaths::new(
                copy.paths.iter().cloned(),
            )))
        })
    }

    /// Ported from xxplorer crates/xx-ui/src/shell/file_ops.rs @ 2ae31631973c2be959dbe39ae14083a18bfcbb46.
    /// Promote to a native drag when the pointer leaves the GPUI viewport.
    #[cfg(all(windows, not(test)))]
    pub(crate) fn promote_member_drag(
        &mut self,
        event: &gpui::DragMoveEvent<DragGesture>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = gpui::Bounds::new(gpui::Point::default(), window.viewport_size());
        if viewport.contains(&event.event.position) {
            return;
        }
        let Some(stage) = event.drag(cx).0.get() else {
            return;
        };
        let copy = match stage.result.get() {
            Some(Ok(copy)) => copy.clone(),
            Some(Err(_)) => return,
            None => {
                stage.requested_early.store(true, Ordering::Relaxed);
                return;
            }
        };
        stage.handed_off.store(true, Ordering::Relaxed);
        let stage = stage.clone();
        self.member_drag.pending += 1;
        self.notice = None;
        cx.notify();
        cx.stop_active_drag(window);
        // The OLE drag pumps messages and must run outside this window update.
        cx.spawn(async move |this, cx| {
            use xx_winapi::drag_out::End;
            let paths: Vec<_> = copy.paths.iter().map(|(path, _)| path).collect();
            let result = match xx_winapi::drag_out::drag_copies(&paths) {
                Ok(End::Taken(_)) => Ok(true),
                Ok(End::Nowhere) => Ok(false),
                Ok(End::MoreRights(program)) => Err(format!(
                    "Windows cannot drop these files on elevated {program}."
                )),
                Err(error) => Err(format!(
                    "Could not drag the archive items out of the window. {error}"
                )),
            };
            let _ = this.update(cx, |this, cx| {
                this.finish_native_member_drag(stage, copy, result, cx);
            });
        })
        .detach();
    }

    #[cfg(windows)]
    fn finish_native_member_drag(
        &mut self,
        stage: Arc<Stage>,
        copy: Arc<DragCopy>,
        result: Result<bool, String>,
        cx: &mut Context<Self>,
    ) {
        if result == Ok(true) {
            // Explorer can copy asynchronously after accepting the drop.
            self.member_drag.handed_off.push(copy);
            self.member_drag.pending -= 1;
            return;
        }
        let staged = self
            .member_drag
            .staged
            .take_if(|current| Arc::ptr_eq(&current.state, &stage));
        if staged.is_some() {
            self.notice = result.err();
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async move { drop((staged, stage, copy)) })
                .await;
            let _ = this.update(cx, |this, _| this.member_drag.pending -= 1);
        })
        .detach();
    }

    fn begin_member_drag(&mut self, id: NodeId, cx: &mut Context<Self>) -> Option<Arc<Stage>> {
        let tab = self.tab()?;
        let archive = tab.session()?.clone();
        if tab.selection.contains(id) && tab.selection.count > DRAG_ENTRIES as usize {
            self.notice = Some(DRAG_LIMIT.into());
            cx.notify();
            return None;
        }
        let nodes = tab.selection.drag_ids(&tab.view, id);
        let byte_limit = u64::from(self.temp_limits.drag_mib) << 20;
        if let Some(previous) = &self.member_drag.staged
            && Arc::ptr_eq(&previous.archive, &archive)
            && previous.nodes == nodes
            && previous.byte_limit == byte_limit
            && !previous.state.handed_off.load(Ordering::Relaxed)
            && !previous.state.result.get().is_some_and(Result::is_err)
        {
            return Some(previous.state.clone());
        }
        let workspace = self.members.drag_workspace()?;
        if let Some(old) = self.member_drag.staged.take() {
            old.token.cancel();
            cx.background_spawn(async move { drop(old) }).detach();
        }
        let state = Arc::new(Stage::default());
        let token = CancelToken::new();
        self.member_drag.staged = Some(Staged {
            archive: archive.clone(),
            nodes: nodes.clone(),
            byte_limit,
            token: token.clone(),
            state: state.clone(),
        });
        self.member_drag.pending += 1;
        self.notice =
            Some("Preparing archive items. Keep the pointer inside the window until ready.".into());
        cx.notify();
        let ui = state.clone();
        cx.spawn(async move |this, cx| {
            let worker = ui.clone();
            cx.background_spawn(async move {
                let result = workspace.run().and_then(|run| {
                    run.drag_copy(&archive, &nodes, byte_limit, &token)
                        .map(Arc::new)
                        .map_err(|error| fmt::label(&error.to_string()))
                });
                let _ = worker.result.set(result);
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.member_drag.pending -= 1;
                if this
                    .member_drag
                    .staged
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(&s.state, &ui))
                {
                    this.notice = match ui.result.get() {
                        Some(Ok(_)) if ui.requested_early.load(Ordering::Relaxed) => Some(
                            "Archive items are ready. Drag the selection again to drop them."
                                .into(),
                        ),
                        Some(Ok(_)) if !ui.handed_off.load(Ordering::Relaxed) => {
                            Some("Archive items are ready to drop.".into())
                        }
                        Some(Err(error)) => Some(error.clone()),
                        _ => None,
                    };
                }
                cx.notify();
            });
        })
        .detach();
        Some(state)
    }

    #[cfg(test)]
    pub(crate) fn staged_drag(&self) -> Option<&Result<Arc<DragCopy>, String>> {
        self.member_drag.staged.as_ref()?.state.result.get()
    }

    #[cfg(test)]
    pub(crate) fn handed_off_drag(&self) -> Option<&DragCopy> {
        self.member_drag.handed_off.last().map(Arc::as_ref)
    }

    #[cfg(all(test, windows, debug_assertions))]
    pub(crate) fn simulate_native_drop_result(&mut self, taken: bool, cx: &mut Context<Self>) {
        let stage = self.member_drag.staged.as_ref().unwrap().state.clone();
        let copy = stage.result.get().unwrap().as_ref().unwrap().clone();
        stage.handed_off.store(true, Ordering::Relaxed);
        self.member_drag.pending += 1;
        self.finish_native_member_drag(stage, copy, Ok(taken), cx);
    }
}
