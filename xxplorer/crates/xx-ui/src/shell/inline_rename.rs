//! Renaming in place (polish backlog B4), as Dolphin does: F2 turns the item's name into a text
//! field with the name minus its extension selected. Enter commits, Escape cancels, Tab and
//! Shift+Tab commit and move to the next or previous item, and losing focus commits. Batch
//! renames and names that aren't plain text keep the dialog.

use std::ffi::OsString;
use std::path::PathBuf;

use gpui::{
    AnyElement, AppContext, Context, Entity, EntityId, Focusable, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, NoAction, ParentElement, ScrollStrategy, Styled, Subscription, Window,
    actions, div,
};
use mkit::text_field::TextField;

use super::Shell;
use crate::widgets::stop;

const RENAME_CONTEXT: &str = "InlineRename";

actions!(
    inline_rename,
    [ConfirmRename, CancelRename, RenameNext, RenamePrevious]
);

pub(super) struct InlineRename {
    path: PathBuf,
    field: Entity<TextField>,
    _blur: Subscription,
}

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let r = Some(RENAME_CONTEXT);
    let mut bindings = vec![
        KeyBinding::new("enter", ConfirmRename, r),
        KeyBinding::new("escape", CancelRename, r),
        KeyBinding::new("tab", RenameNext, r),
        KeyBinding::new("shift-tab", RenamePrevious, r),
    ];
    // The editor sits inside the listing, whose own bindings (Backspace = Back, arrows =
    // select, Delete = Trash, …) would otherwise run instead of editing the text.
    bindings.extend(
        [
            "backspace",
            "delete",
            "shift-delete",
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "pageup",
            "pagedown",
            "shift-up",
            "shift-down",
            "shift-left",
            "shift-right",
            "shift-home",
            "shift-end",
            "shift-pageup",
            "shift-pagedown",
            "f2",
            "ctrl-enter",
            "alt-enter",
            "shift-f10",
            "ctrl-shift-a",
            "ctrl-shift-c",
            "ctrl-shift-n",
        ]
        .into_iter()
        .map(|key| KeyBinding::new(key, NoAction, r)),
    );
    bindings
}

impl Shell {
    /// Start editing `path`'s name in the view. Returns false (the caller falls back to the
    /// dialog) when the item isn't listed or its name isn't plain text.
    pub(super) fn begin_inline_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ix) = self.listing.index_of(&path) else {
            return false;
        };
        let entry = &self.listing.entries()[ix];
        let Some(name) = xx_core::rename::editable(&entry.name).map(str::to_owned) else {
            return false;
        };
        // The name without its extension, or all of it (S21).
        let end = match crate::settings::general(cx).rename_select {
            xx_core::config::RenameSelect::Stem => {
                xx_core::rename::stem_end_utf16(&name, entry.is_dir)
            }
            xx_core::config::RenameSelect::All => name.encode_utf16().count(),
        };
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label("New name");
            field.set_value(name, cx);
            field.select_utf16(0..end);
            field
        });
        let id = field.entity_id();
        let handle = field.focus_handle(cx);
        // Clicking elsewhere commits, as in Dolphin. Tab replaces the editor before the old
        // field blurs, so only the current one counts.
        let blur = cx.on_blur(&handle, window, move |this, window, cx| {
            if this.renaming_field() == Some(id) {
                this.finish_inline_rename(0, window, cx);
            }
        });
        self.listing.select_only(ix);
        self.after_selection(Some(ix), cx);
        self.scroll
            .scroll_to_item(self.scroll_row(ix), ScrollStrategy::Nearest);
        self.renaming = Some(InlineRename {
            path,
            field,
            _blur: blur,
        });
        window.focus(&handle, cx);
        cx.notify();
        true
    }

    fn renaming_field(&self) -> Option<EntityId> {
        self.renaming.as_ref().map(|r| r.field.entity_id())
    }

    /// Commit the edit, then with `step` ±1 continue on the neighbouring item.
    fn finish_inline_rename(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.renaming.take() else {
            return;
        };
        let typed = editing.field.read(cx).text().to_owned();
        if let Some(problem) = xx_core::rename::problem(&typed) {
            // Keep editing so the name isn't lost; Escape gives up.
            self.status_notice(problem.into(), cx);
            let handle = editing.field.focus_handle(cx);
            self.renaming = Some(editing);
            window.focus(&handle, cx);
            cx.notify();
            return;
        }
        let next = (step != 0)
            .then(|| self.listing.index_of(&editing.path))
            .flatten()
            .and_then(|ix| ix.checked_add_signed(step))
            .and_then(|ix| self.listing.entries().get(ix))
            .map(|e| e.path.clone());
        let original = editing.path.file_name().map(OsString::from);
        if !typed.is_empty() && original.as_deref() != Some(typed.as_ref()) {
            let folder = self.folder_of([editing.path.as_path()]);
            let new_path = folder.join(&typed);
            self.rename_with_undo(
                folder,
                vec![(editing.path.clone(), OsString::from(&typed))],
                cx,
            );
            // Reselect the item under its new name once the watcher reports it.
            self.pending_select = vec![new_path];
        }
        if let Some(next) = next
            && self.begin_inline_rename(next, window, cx)
        {
            return;
        }
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn cancel_inline_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            window.focus(&self.list_focus, cx);
            cx.notify();
        }
    }

    pub(super) fn is_renaming(&self, path: &std::path::Path) -> bool {
        self.renaming.as_ref().is_some_and(|r| r.path == path)
    }

    /// The editor that replaces an item's name label while it is being renamed.
    pub(super) fn inline_rename_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.renaming.as_ref()?;
        Some(
            div()
                .id("inline-rename")
                .key_context(RENAME_CONTEXT)
                .on_action(cx.listener(|this, _: &ConfirmRename, window, cx| {
                    this.finish_inline_rename(0, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CancelRename, window, cx| {
                    this.cancel_inline_rename(window, cx)
                }))
                .on_action(cx.listener(|this, _: &RenameNext, window, cx| {
                    this.finish_inline_rename(1, window, cx)
                }))
                .on_action(cx.listener(|this, _: &RenamePrevious, window, cx| {
                    this.finish_inline_rename(-1, window, cx)
                }))
                // Presses inside edit the text; they must not select, open or drag the row.
                .on_mouse_down(MouseButton::Left, stop)
                .on_mouse_down(MouseButton::Right, stop)
                .on_mouse_down(MouseButton::Middle, stop)
                .flex_1()
                .min_w_0()
                .child(editing.field.clone())
                .into_any_element(),
        )
    }

    /// The listing changed under the editor: stop if its item went away.
    pub(super) fn drop_rename_if_gone(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.renaming
            && self.listing.index_of(&r.path).is_none()
        {
            self.renaming = None;
            cx.notify();
        }
    }
}
