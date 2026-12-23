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
    }

    pub(crate) fn has_resources(&self) -> bool {
        self.pending != 0 || self.staged.is_some() || !self.handed_off.is_empty()
    }
}

impl Drop for MemberDrag {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Default)]
struct DragGesture(OnceLock<Arc<Stage>>);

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
}
