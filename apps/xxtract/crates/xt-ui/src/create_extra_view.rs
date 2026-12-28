//! Add's Advanced, Encryption, Comment and profile-name surfaces.

use gpui::{AnyElement, Context, Div, IntoElement, Role, div, prelude::*};
use xt_core::engine::questions::Secret;

use crate::{
    bb::{self, Button, Progress, ProgressStyle},
    browser::Browser,
    chrome,
    create_ui::{AddPage, ProfileName},
    create_view::{disabled_button, disabled_value, section},
    extract_view::{button, caption, checkbox, footer, modal_frame, title_bar},
    scale::px,
    theme::Palette,
    widgets,
};

impl Browser {
    pub(crate) fn create_extra_page(
        &self,
        page: AddPage,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        match page {
            AddPage::General => gpui::Empty.into_any_element(),
            AddPage::Advanced => advanced(p, cx),
            AddPage::Encryption => encryption(p, cx),
            AddPage::Comment => comment(p),
        }
    }

    pub(crate) fn render_profile_name(
        &self,
        d: &ProfileName,
        p: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = "Save compression profile";
        let close = button(
            "profile-close",
            "×",
            Button::Ghost,
            false,
            p,
            cx,
            |this, w, cx| this.dismiss_modal(w, cx),
        );
        let content = div().size_full().flex().flex_col()
            .child(title_bar(title.into(), "", close, p))
            .child(div().flex_1().p(px(18.)).flex().flex_col().gap(px(8.))
                .child("Save the format, compression level, and verification choices. Paths are not saved.")
                .child(section("Profile name", p).child(div().id("create-profile-name")
                    .debug_selector(|| "create-profile-name".into()).child(d.field.clone())))
                .when_some(d.error.as_deref(), |view, error| view.child(div().id("profile-save-error")
                    .debug_selector(|| "profile-save-error".into()).role(Role::Alert).text_color(p.error_text).child(error.to_owned()))))
            .child(footer(p).child(div().flex_1()).child(button("profile-cancel", "Cancel", Button::Default, true, p, cx,
                |this, w, cx| this.dismiss_modal(w, cx)))
                .child(if d.saving {
                    disabled_button("profile-save", "Saving…", "The profile is being written.", p)
                } else {
                    button("profile-save", "Save profile", Button::Primary, true, p, cx,
                        |this, w, cx| this.save_create_profile(w, cx)).into_any_element()
                }));
        modal_frame(
            self,
            "create-profile-dialog",
            title,
            (520., 250.),
            content,
            p,
            cx,
        )
        .into_any_element()
    }
}

fn column() -> Div {
    div().flex_1().min_w_0().flex().flex_col().gap(px(16.))
}

fn card(label: &'static str, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .map(|d| {
            if chrome::panels(p) {
                d.bg(p.bg_control)
            } else {
                d.bg(p.bg_chrome).border_1().border_color(p.border_default)
            }
        })
        .rounded(px(p.radius_card))
        .child(caption(label, p))
}

fn unavailable_check(
    id: &'static str,
    title: &'static str,
    reason: &'static str,
    p: Palette,
    cx: &Context<Browser>,
) -> AnyElement {
    checkbox(id, title, false, Some(reason), p, cx, |_, _, _| {})
}

fn field(label: &'static str, id: &'static str, reason: &'static str, p: Palette) -> Div {
    section(label, p).child(blocked_text(
        id,
        label,
        gpui::Role::TextInput,
        reason,
        28.,
        p,
    ))
}

fn inline_value(label: &'static str, value: &str, reason: &'static str, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(div().text_color(p.text_secondary).child(label))
        .child(
            div()
                .w(px(124.))
                .flex_none()
                .child(disabled_value(label, value, reason, p)),
        )
}

fn blocked_text(
    id: &'static str,
    label: &'static str,
    role: Role,
    reason: &'static str,
    height: f32,
    p: Palette,
) -> AnyElement {
    widgets::tip(
        reason,
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(role)
            .aria_label(label)
            .aria_description(reason)
            .a11y_synthetic_children(|a| a.parent_node().set_disabled())
            .h(px(height))
            .flex_none()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(p.radius_control))
            .border_1()
            .border_color(p.border_default)
            .bg(p.bg_panel)
            .text_color(p.text_dim)
            .font_family(p.mono)
            .child("—"),
    )
    .into_any_element()
}

fn advanced(p: Palette, cx: &Context<Browser>) -> AnyElement {
    let note = |message: &'static str| {
        div()
            .text_size(px(11.))
            .text_color(p.text_dim)
            .child(message)
    };
    div()
        .id("create-advanced")
        .debug_selector(|| "create-advanced".into())
        .flex()
        .gap(px(24.))
        .child(
            column()
                .child(
                    card("Recovery", p)
                        .child(unavailable_check(
                            "create-par2",
                            "Add recovery data (PAR2)",
                            "xc does not create PAR2 recovery data.",
                            p,
                            cx,
                        ))
                        .child(inline_value(
                            "Redundancy",
                            "—",
                            "No recovery data can be written.",
                            p,
                        ))
                        .child(note("Recovery records cannot be created by xc.")),
                )
                .child(
                    card("Filters", p)
                        .child(field(
                            "Exclude",
                            "create-exclude",
                            "Excluding files here requires xc CRT-1.",
                            p,
                        ))
                        .child(field(
                            "Store without compressing",
                            "create-store-pattern",
                            "Per-file compression rules require xc CRT-1.",
                            p,
                        )),
                ),
        )
        .child(
            column()
                .child(
                    card("Archive", p)
                        .child(unavailable_check(
                            "create-newest",
                            "Set archive time to newest file",
                            "xc does not expose an archive timestamp option.",
                            p,
                            cx,
                        ))
                        .child(unavailable_check(
                            "create-lock",
                            "Lock archive against changes",
                            "xc does not lock archives.",
                            p,
                            cx,
                        ))
                        .child(unavailable_check(
                            "create-volume-names",
                            "Name volumes .7z.001, .7z.002…",
                            "Writing multi-volume archives requires xc FMT-1.",
                            p,
                            cx,
                        )),
                )
                .child(
                    card("Running", p)
                        .child(inline_value(
                            "Priority",
                            "Normal",
                            "xc does not support changing job priority.",
                            p,
                        ))
                        .child(inline_value(
                            "When done",
                            "Show result",
                            "Custom completion actions are not available for Add.",
                            p,
                        )),
                ),
        )
        .into_any_element()
}

fn encryption(p: Palette, cx: &Context<Browser>) -> AnyElement {
    const REASON: &str = "Writing encrypted archives requires xc ENC-2.";
    let secret_field = |label, id| {
        section(label, p).child(blocked_text(id, label, Role::PasswordInput, REASON, 28., p))
    };
    div().id("create-encryption").debug_selector(|| "create-encryption".into()).flex().gap(px(24.))
        .child(column()
            .child(secret_field("Password", "create-password"))
            .child(secret_field("Confirm password", "create-confirm-password"))
            .child(strength_meter(None, p))
            .child(unavailable_check("create-reveal-password", "Show password", REASON, p, cx)))
        .child(column()
            .child(section("Method", p).child(disabled_value("Encryption method", "—", REASON, p)))
            .child(unavailable_check("create-encrypt-names", "Encrypt file names", REASON, p, cx))
            .child(unavailable_check("create-save-password", "Save password to keyring", REASON, p, cx))
            .child(div().p(px(12.)).bg(p.bg_chrome).border_1().border_color(p.border_default)
                .rounded(px(p.radius_card)).text_color(p.text_secondary)
                .child("This engine cannot write encrypted archives. The password fields are inactive.")))
        .into_any_element()
}

fn comment(p: Palette) -> AnyElement {
    const REASON: &str = "xc can read an archive comment but cannot write one.";
    div()
        .id("create-comment")
        .debug_selector(|| "create-comment".into())
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(caption("Archive comment", p))
        .child(blocked_text(
            "create-comment-text",
            "Archive comment",
            Role::TextInput,
            REASON,
            360.,
            p,
        ))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(disabled_button(
                    "create-comment-load",
                    "Load from file…",
                    REASON,
                    p,
                ))
                .child(disabled_button("create-comment-clear", "Clear", REASON, p)),
        )
        .child(div().text_color(p.text_dim).child(REASON))
        .into_any_element()
}

/// Coarse password feedback for ENC-2. Operates on a borrowed secret,
/// returns only a score, and never copies credentials into strings or state.
fn strength(secret: &Secret) -> u8 {
    let bytes = secret.expose();
    let common = [
        "password", "letmein", "qwerty", "admin", "123456", "changeme",
    ];
    let repeated = (1..=8.min(bytes.len() / 2)).any(|stride| {
        bytes.len().is_multiple_of(stride)
            && bytes
                .iter()
                .enumerate()
                .all(|(i, b)| *b == bytes[i % stride])
    });
    let sequential = bytes.windows(2).all(|p| p[1].abs_diff(p[0]) == 1);
    let obvious = common.into_iter().any(|word| {
        bytes
            .get(..word.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(word.as_bytes()))
    });
    let length = std::str::from_utf8(bytes).map_or(0, |s| s.chars().take(32).count());
    match length {
        0 => 0,
        1..=7 => 1,
        _ if repeated || sequential || obvious => 1,
        8..=11 => 2,
        12..=15 => 3,
        _ => 4,
    }
}

fn strength_meter(secret: Option<&Secret>, p: Palette) -> Div {
    let score = secret.map(strength);
    let label = match score {
        Some(4) => "Strong estimate",
        Some(3) => "Good estimate",
        Some(2) => "Fair estimate",
        Some(1) => "Weak estimate",
        Some(_) => "Enter a password",
        None => "Unavailable",
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .justify_between()
                .text_color(p.text_dim)
                .child("Strength")
                .child(label),
        )
        .child(if let Some(score) = score {
            let tone = if score == 4 {
                Progress::Complete
            } else {
                Progress::Stopped
            };
            bb::progress(
                "create-strength",
                label,
                f32::from(score) / 4.,
                tone,
                ProgressStyle {
                    thin: true,
                    show_text: false,
                },
                p,
            )
            .into_any_element()
        } else {
            div()
                .id("create-strength")
                .debug_selector(|| "create-strength".into())
                .h(px(4.))
                .rounded(px(p.radius_full))
                .bg(p.bg_panel)
                .into_any_element()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_and_repeated_passwords_are_not_rated_strong() {
        assert_eq!(strength(&Secret::new(Vec::new())), 0);
        for obvious in [
            b"password02536362881".as_slice(),
            b"ab12ab12ab12ab12",
            b"9876543210",
        ] {
            assert_eq!(strength(&Secret::new(obvious.to_vec())), 1);
        }
        assert_eq!(
            strength(&Secret::new(b"several fresh long words".to_vec())),
            4
        );
    }
}
