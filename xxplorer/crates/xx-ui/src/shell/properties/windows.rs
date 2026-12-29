//! What General shows on Windows (WIN-V05): Read-only and Hidden, and the way to Windows' own
//! Properties, which has the rest, such as who may use an item.

use xx_ops::AttributeChange;

use super::*;

const READ_ONLY: u32 = 0x1;
const HIDDEN: u32 = 0x2;
/// An online-only file, or a link: the engine changes neither.
const OPAQUE: u32 = 0x400 | 0x4_0000 | 0x40_0000;

pub(super) struct Flags {
    read_only: Entity<Checkbox>,
    hidden: Entity<Checkbox>,
    _subs: [Subscription; 2],
}

impl PropertiesView {
    /// The item's switches as they are now.
    pub(super) fn load_flags(&mut self, attributes: EntryAttributes, cx: &mut Context<Self>) {
        let folder = attributes.attributes & 0x10 != 0;
        let has = |bit| attributes.attributes & bit != 0;
        let fixed = has(OPAQUE);
        // A folder can't be read-only itself. Its files may differ, so it starts as neither.
        let read_only = cx.new(|_| {
            if folder {
                Checkbox::new("Read-only (files inside)", false).indeterminate(true)
            } else {
                Checkbox::new("Read-only", has(READ_ONLY))
            }
            .disabled(fixed)
        });
        let hidden = cx.new(|_| Checkbox::new("Hidden", has(HIDDEN)).disabled(fixed));
        let _subs = [&read_only, &hidden].map(|flag| cx.observe(flag, |_, _, cx| cx.notify()));
        self.flags = Some(Flags {
            read_only,
            hidden,
            _subs,
        });
    }

    /// The attributes that were switched, and how they should be.
    fn new_flags(&self, cx: &App) -> Option<(u32, u32)> {
        let (info, flags) = (self.info.as_ref()?, self.flags.as_ref()?);
        let (mut mask, mut desired) = (0, 0);
        for (field, bit) in [(&flags.read_only, READ_ONLY), (&flags.hidden, HIDDEN)] {
            let field = field.read(cx);
            let was = info.attributes.attributes & bit != 0;
            let of_files = bit == READ_ONLY && info.entry.is_dir;
            if !field.is_indeterminate() && (of_files || field.is_checked() != was) {
                mask |= bit;
                desired |= if field.is_checked() { bit } else { 0 };
            }
        }
        (mask != 0).then_some((mask, desired))
    }

    fn apply_flags(&mut self, cx: &mut Context<Self>) {
        let Some((mask, desired)) = self.new_flags(cx).filter(|_| !self.saving) else {
            return;
        };
        let Some(info) = &self.info else {
            return;
        };
        let attributes = info.attributes;
        // Read-only is about the files inside, so it always goes there.
        let inside =
            info.entry.is_dir && (mask & READ_ONLY != 0 || self.recursive.read(cx).is_checked());
        if inside {
            let edit = AttributeChange::Windows { mask, desired };
            self.queue_recursive(attributes, edit, cx);
            return;
        }
        self.saving = true;
        self.notice = None;
        cx.notify();
        let path = self.path.clone();
        let task = cx.background_spawn(async move { attributes.set(&path, mask, desired) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(now) => {
                        if let Some(info) = &mut this.info {
                            info.attributes = now;
                        }
                        this.load_flags(now, cx);
                        this.notice = Some("Attributes changed".into());
                    }
                    Err(error) => {
                        this.notice = Some(format!("Couldn't change the attributes · {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_windows_properties(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let task =
            cx.background_spawn(async move { xx_sys::dbus::file_manager_show(&paths[..1], true) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(format!("Couldn't open Windows' Properties · {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Check and Optimize (WIN-H07).
    fn open_drive_tools(&mut self, cx: &mut Context<Self>) {
        let drive = self.path.clone();
        let task = cx.background_spawn(async move { xx_sys::drives::tools_dialog(&drive) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(format!("Couldn't open Windows' drive tools · {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn get_info_panel(
        &self,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let notes = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            // Not for a whole drive.
            .when(self.path.parent().is_some(), |d| {
                d.child(self.notes.clone())
            });
        let (Some(info), Some(flags)) = (&self.info, &self.flags) else {
            return Some(notes.into_any_element());
        };
        let of_folder = info.entry.is_dir && !info.entry.is_symlink;
        let more =
            Self::action_button(21, "Windows Properties…", Self::open_windows_properties, cx)
                .variant(Variant::Outline);
        let body = notes
            // A drive has none of its own.
            .when(self.path.parent().is_some(), |d| {
                d.child(section("Attributes", p))
                    .child(
                        div()
                            .flex()
                            .gap(px(16.))
                            .child(flags.read_only.clone())
                            .child(flags.hidden.clone()),
                    )
                    .when(of_folder, |d| d.child(self.recursive.clone()))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(more)
                    .when(self.new_flags(cx).is_some(), |d| {
                        d.child(
                            Self::action_button(22, "Apply attributes", Self::apply_flags, cx)
                                .disabled(self.saving),
                        )
                    })
                    // A share has no tools.
                    .when(xx_sys::drives::has_tools(&self.path), |d| {
                        d.child(
                            Self::action_button(
                                23,
                                "Check or Optimize…",
                                Self::open_drive_tools,
                                cx,
                            )
                            .variant(Variant::Outline),
                        )
                    }),
            );
        Some(body.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::properties::tests::{open, view_of};
    use std::os::windows::fs::MetadataExt;

    #[gpui::test]
    fn hidden_and_read_only_are_changed(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let (shell, visual) = open(cx, dir.path());
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.show_properties(file.clone(), window, cx))
        });
        visual.run_until_parked();
        let view = view_of(&shell, visual);
        view.update(visual, |view, _| {
            let info = view.info.as_ref().unwrap();
            assert!(!info.owner.is_empty());
            let rights = info.rights.as_deref();
            assert_eq!(rights, Some("You can read, change and delete it"));
        });
        let bits = || std::fs::metadata(&file).unwrap().file_attributes() & 3;
        for (read_only, hidden) in [(true, false), (true, true), (false, false)] {
            view.update(visual, |view, cx| {
                let flags = view.flags.as_ref().expect("loaded");
                let (first, second) = (flags.read_only.clone(), flags.hidden.clone());
                first.update(cx, |field, cx| field.set_checked(read_only, cx));
                second.update(cx, |field, cx| field.set_checked(hidden, cx));
                assert!(view.new_flags(cx).is_some());
                view.apply_flags(cx);
            });
            visual.run_until_parked();
            assert_eq!(bits(), u32::from(read_only) | u32::from(hidden) << 1);
            view.update(visual, |view, cx| {
                assert_eq!(view.notice.as_deref(), Some("Attributes changed"));
                assert_eq!(view.new_flags(cx), None);
            });
        }
        // It changed behind the dialog's back, so nothing is written over that.
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();
        view.update(visual, |view, cx| {
            let hidden = view.flags.as_ref().unwrap().hidden.clone();
            hidden.update(cx, |field, cx| field.set_checked(true, cx));
            view.apply_flags(cx);
        });
        visual.run_until_parked();
        assert_eq!(bits(), 1);
        view.update(visual, |view, _| {
            assert!(view.notice.as_ref().unwrap().starts_with("Couldn't"));
        });
    }
}
