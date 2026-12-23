//! Settings ▸ Downloads ▸ Sign-in headers (DL-02.7): the headers saved for sites, and the fields
//! that add one. A value goes from its field to the keyring and is never shown again.

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Task, Window,
    div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::text_field::TextField;
use xx_ops::downloads::{SignIn, is_private, site, site_header};
use xx_sys::site_headers::{KEYRING, Keyring, SiteHeader, SiteHeaders};

use crate::scale::px;
use crate::theme::palette;

fn saved() -> SiteHeaders {
    SiteHeaders::in_folder(&xx_desktop::xdg::config_home().join("xxplorer"))
}

/// What the queue asks when a download starts.
pub(super) fn sign_in() -> SignIn {
    let saved = saved();
    SignIn(std::sync::Arc::new(move |site| {
        saved.values(&Keyring::default(), site)
    }))
}

/// The site that `text` names: a host, with a port if it has one, or a link to anything on it.
fn read_site(text: &str) -> Result<String, String> {
    let text = text.trim();
    let link = if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let url = xx_ops::downloads::parse_url(&link)
        .map_err(|_| "Type a site such as example.com, without a name or password.")?;
    if !is_private(&url) {
        return Err("Headers are sent over HTTPS only, and this link is HTTP.".into());
    }
    Ok(site(&url).to_owned())
}

pub(crate) struct HeaderList {
    saved: SiteHeaders,
    keyring: Keyring,
    list: Vec<SiteHeader>,
    site: Entity<TextField>,
    name: Entity<TextField>,
    value: Entity<TextField>,
    problem: Option<String>,
    working: Option<Task<()>>,
}

impl HeaderList {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self::with(saved(), Keyring::default(), cx)
    }

    fn with(saved: SiteHeaders, keyring: Keyring, cx: &mut Context<Self>) -> Self {
        Self {
            list: saved.list(),
            saved,
            keyring,
            site: cx.new(|cx| {
                TextField::new(cx)
                    .with_label("Site")
                    .with_placeholder("example.com")
            }),
            name: cx.new(|cx| {
                let mut field = TextField::new(cx).with_label("Header");
                field.set_value("Authorization", cx);
                field
            }),
            value: cx.new(|cx| {
                TextField::new(cx)
                    .with_label("Value")
                    .with_placeholder("Bearer …")
                    .secure(true)
            }),
            problem: None,
            working: None,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        let value = self.value.read(cx).text().to_owned();
        let read = read_site(self.site.read(cx).text()).and_then(|site| {
            let (name, _) = site_header(self.name.read(cx).text(), &value)?;
            // As people write it: names are compared without case, and kept in one spelling.
            Ok(SiteHeader {
                site,
                name: spelled(name.as_str()),
            })
        });
        let header = match read {
            Ok(header) => header,
            Err(problem) => {
                self.problem = Some(problem);
                cx.notify();
                return;
            }
        };
        self.change(cx, "saved", move |saved, keyring| {
            saved.save(keyring, &header, value.trim())
        });
    }

    fn remove(&mut self, header: SiteHeader, cx: &mut Context<Self>) {
        self.change(cx, "removed", move |saved, keyring| {
            saved.remove(keyring, &header)
        });
    }

    /// Off the UI thread: the keyring may ask the user something first.
    fn change(
        &mut self,
        cx: &mut Context<Self>,
        done: &'static str,
        change: impl FnOnce(&SiteHeaders, &Keyring) -> Result<(), String> + Send + 'static,
    ) {
        if self.working.is_some() {
            return;
        }
        self.problem = None;
        let (saved, keyring) = (self.saved.clone(), self.keyring.clone());
        self.working = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { change(&saved, &keyring) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.working = None;
                this.list = this.saved.list();
                match result {
                    Ok(()) if done == "saved" => {
                        this.site.update(cx, |field, cx| field.set_value("", cx));
                        this.value.update(cx, |field, cx| field.set_value("", cx));
                    }
                    Ok(()) => {}
                    Err(why) => this.problem = Some(format!("The header wasn’t {done}: {why}.")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

/// `authorization` as `Authorization`, `x-api-key` as `X-Api-Key`.
fn spelled(name: &str) -> String {
    let word = |word: &str| {
        let mut letters = word.chars();
        let first = letters.next().map(|c| c.to_ascii_uppercase());
        first.into_iter().chain(letters).collect::<String>()
    };
    name.split('-').map(word).collect::<Vec<_>>().join("-")
}

/// The row's description in Settings.
pub(crate) fn description(_: &App) -> String {
    format!(
        "For sites that need a token. Each is sent to its own site only, over HTTPS. \
         The value is kept in {KEYRING}."
    )
}

impl Render for HeaderList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let busy = self.working.is_some();
        let rows = self.list.iter().enumerate().map(|(ix, header)| {
            let removed = header.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(p.text)
                        .child(header.site.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(p.text_muted)
                        .child(header.name.clone()),
                )
                .child(
                    Button::new("Remove")
                        .id(100 + ix)
                        .size(Size::Small)
                        .variant(Variant::Ghost)
                        .disabled(busy)
                        .aria_label(format!("Remove {} for {}", header.name, header.site))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.remove(removed.clone(), cx)),
                        ),
                )
        });
        div()
            .debug_selector(|| "settings-dl-headers".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .child(self.site.clone())
            .child(self.name.clone())
            .child(self.value.clone())
            .children(
                (self.problem.clone()).map(|problem| div().text_color(p.danger).child(problem)),
            )
            .child(
                div().flex().child(
                    Button::new(if busy { "Saving…" } else { "Save Header" })
                        .id(48)
                        .size(Size::Small)
                        .variant(Variant::Outline)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_read_from_a_name_or_a_link() {
        for (typed, site) in [
            (" Example.com ", "example.com"),
            ("example.com:8443", "example.com:8443"),
            ("https://example.com:443/a/b?c", "example.com"),
            ("http://127.0.0.1:8080/x", "127.0.0.1:8080"),
        ] {
            assert_eq!(read_site(typed).as_deref(), Ok(site), "{typed}");
        }
        for typed in [
            "",
            "a b",
            "http://example.com",
            "https://me:hunter2@example.com",
        ] {
            let problem = read_site(typed).unwrap_err();
            assert!(!problem.contains("hunter2"), "{problem}");
        }
        assert_eq!(spelled("x-api-key"), "X-Api-Key");
    }

    /// Saved in a keychain file of its own; the fields are cleared, and the value isn't kept here.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_header_is_saved_and_removed(cx: &mut gpui::TestAppContext) {
        use security_framework::os::macos::keychain::CreateOptions;
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let file = CreateOptions::new()
            .password("test")
            .create(folder.path().join("test.keychain"))
            .unwrap();
        let (saved, keyring) = (SiteHeaders::in_folder(folder.path()), Keyring::file(file));
        let view = cx.new(|cx| HeaderList::with(saved.clone(), keyring.clone(), cx));
        view.update(cx, |view, cx| {
            view.save(cx);
            assert!(view.problem.is_some());
            view.site.update(cx, |field, cx| {
                field.set_value("https://Example.com/file", cx)
            });
            view.name
                .update(cx, |field, cx| field.set_value("x-token", cx));
            view.value
                .update(cx, |field, cx| field.set_value("hunter2", cx));
            view.save(cx);
        });
        cx.run_until_parked();
        let header = SiteHeader {
            site: "example.com".into(),
            name: "X-Token".into(),
        };
        view.update(cx, |view, cx| {
            assert_eq!(view.problem, None);
            assert_eq!(view.list, std::slice::from_ref(&header));
            assert_eq!(view.value.read(cx).text(), "");
            assert_eq!(
                saved.values(&keyring, "example.com").unwrap(),
                [("X-Token".to_owned(), "hunter2".to_owned())]
            );
            view.remove(header, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.list.is_empty()));
    }
}
