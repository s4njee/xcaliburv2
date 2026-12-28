//! A folder's own icon or colour in Properties (V8). On Linux it is kept as Dolphin keeps it;
//! on a Mac it is Finder's custom icon.

use xx_desktop::folder_look::{COLOURS, FolderLook};

use super::*;
use crate::widgets::tip;

/// What the General tab offers for a folder that can be given a look.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LookState {
    /// Finder's icon, on a Mac, says nothing of what it is.
    pub(super) look: Option<FolderLook>,
    pub(super) own: bool,
}

/// None for what isn't a plain folder, or can't be written to. Blocking.
pub(super) fn state(path: &Path, entry: &Entry) -> Option<LookState> {
    if !entry.is_dir || entry.is_symlink || crate::shell::is_package(path) {
        return None;
    }
    if !xx_desktop::folder_look::writable(path) {
        return None;
    }
    let look = xx_desktop::folder_look::read(path);
    Some(LookState {
        own: look.is_some() || xx_sys::icons::has_own(path),
        look,
    })
}

/// Give the folder `path` this look, or none. Blocking.
fn save(path: &Path, look: Option<&FolderLook>) -> std::io::Result<()> {
    if let Some(why) = xx_core::shares::why_read_only(path) {
        return Err(std::io::Error::other(why.to_string()));
    }
    #[cfg(target_os = "macos")]
    {
        let picture = match look {
            None => None,
            Some(FolderLook::Picture(file)) => {
                const MOST: u64 = 100 << 20;
                if std::fs::metadata(file)?.len() > MOST {
                    return Err(std::io::Error::other("the picture is too large"));
                }
                Some(std::fs::read(file)?)
            }
            Some(FolderLook::Colour(colour)) => Some(
                // Any folder without an icon of its own.
                xx_sys::icons::draw(Path::new("/usr"), 512)
                    .and_then(|plain| crate::folder_looks::recolour(&plain, colour.rgb))
                    .ok_or_else(|| std::io::Error::other("macOS didn't draw a folder"))?,
            ),
            Some(FolderLook::Named(_)) => return Err(std::io::ErrorKind::Unsupported.into()),
        };
        xx_sys::icons::set(path, picture.as_deref())?;
        // One given on Linux would still be drawn here.
        xx_desktop::folder_look::write(path, None)
    }
    #[cfg(not(target_os = "macos"))]
    xx_desktop::folder_look::write(path, look)
}

impl PropertiesView {
    pub(super) fn set_look(&mut self, look: Option<FolderLook>, cx: &mut Context<Self>) {
        let Some(info) = self.info.as_ref().filter(|_| !self.saving) else {
            return;
        };
        if let Some(why) = crate::volumes::read_only_reason(&self.path, cx) {
            self.notice = Some(why);
            cx.notify();
            return;
        }
        self.saving = true;
        self.notice = None;
        cx.notify();
        let (path, entry) = (self.path.clone(), info.entry.clone());
        let task = cx.background_spawn(async move {
            let result = save(&path, look.as_ref());
            (result, state(&path, &entry))
        });
        cx.spawn(async move |this, cx| {
            let (result, state) = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                if let Some(info) = this.info.as_mut() {
                    info.look = state;
                }
                if let Err(error) = result {
                    this.notice = Some(format!("Couldn't change the folder's icon · {error}"));
                }
                #[cfg(target_os = "macos")]
                crate::system_icons::changed(&this.path, cx);
                crate::folder_looks::changed(&this.path, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn choose_picture(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as Icon".into()),
        });
        let mime = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        cx.spawn(async move |this, cx| {
            let picked = pick.await;
            this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(paths))) => {
                    let Some(file) = paths.into_iter().next() else {
                        return;
                    };
                    let mut entry = Entry::new(file.clone(), false, 0, None);
                    if let Some(mime) = &mime {
                        mime.annotate(&mut entry);
                    }
                    let picture =
                        (entry.mime.as_deref()).is_some_and(|mime| mime.starts_with("image/"));
                    if picture {
                        this.set_look(Some(FolderLook::Picture(file)), cx);
                    } else {
                        this.notice = Some(format!("“{}” isn't a picture", entry.display_name));
                        cx.notify();
                    }
                }
                Ok(Err(error)) => {
                    this.notice = Some(format!("Couldn't choose a picture: {error:#}"));
                    cx.notify();
                }
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }

    /// The folder's colours, icons and Reset.
    pub(super) fn look_panel(
        &self,
        info: &Info,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        let state = info.look.as_ref()?;
        if crate::volumes::read_only_reason(&self.path, cx).is_some() {
            return None;
        }
        let choice = |id: (&'static str, usize), label: &'static str, look: FolderLook| {
            let on = state.look.as_ref() == Some(&look);
            let view = cx.weak_entity();
            div()
                .id(id)
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(on)
                .size(px(26.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(p.corner(6.))
                .border_1()
                .border_color(if on { p.text_muted } else { p.surface })
                .when(on, |d| d.bg(p.muted))
                .cursor_pointer()
                .hover(|d| d.bg(p.row_hover))
                .on_click(move |_, _, cx| {
                    let look = look.clone();
                    let _ = view.update(cx, |this, cx| this.set_look(Some(look), cx));
                })
        };
        let colours = COLOURS.iter().enumerate().map(|(i, colour)| {
            let [r, g, b] = colour.rgb.map(u32::from);
            let dot = div()
                .size(px(14.))
                .rounded_full()
                .bg(gpui::rgb(r << 16 | g << 8 | b));
            let look = FolderLook::Colour(*colour);
            tip(
                colour.label,
                choice(("folder-colour", i), colour.label, look).child(dot),
            )
        });
        let row = |children: Vec<gpui::AnyElement>| div().flex().flex_wrap().children(children);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("Icon", p))
            .child(row(colours.map(IntoElement::into_any_element).collect()));
        // Finder keeps a picture, not the name of an icon.
        if !cfg!(target_os = "macos") {
            let emblems =
                (xx_desktop::folder_look::EMBLEMS.iter().enumerate()).map(|(i, (name, label))| {
                    let look = crate::folder_looks::Look::Named((*name).into());
                    let picture = crate::folder_looks::picture(&look, 18., cx)
                        .map(|picture| gpui::img(picture).size(px(18.)));
                    let look = FolderLook::Named((*name).into());
                    tip(
                        *label,
                        choice(("folder-emblem", i), label, look).children(picture),
                    )
                    .into_any_element()
                });
            body = body.child(row(emblems.collect()));
        }
        Some(
            body.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Self::action_button(
                            60,
                            "Choose Picture…",
                            |this, cx| this.choose_picture(cx),
                            cx,
                        )
                        .variant(Variant::Outline)
                        .disabled(self.saving),
                    )
                    .child(
                        Self::action_button(61, "Reset", |this, cx| this.set_look(None, cx), cx)
                            .variant(Variant::Outline)
                            .disabled(self.saving || !state.own),
                    ),
            ),
        )
    }
}
