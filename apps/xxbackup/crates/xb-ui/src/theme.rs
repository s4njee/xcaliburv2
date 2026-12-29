// Ported from xxplorer crates/xx-ui/src/theme.rs @ 2a7f19a07d; keep in step.
//! xxplorer Dark with the near-black red tint and red accent in the reference.
//! The shared kit supplies text, status colours, font families and metrics.

pub use blackbird::theme::{Palette, palette};
use blackbird::{Accent, Scheme};
use gpui::Rgba;

/// Body size and line height in logical pixels before UI scaling.
pub const BODY_SIZE: f32 = 13.;
pub const BODY_LINE_HEIGHT: f32 = 20.;

pub fn dark() -> Palette {
    let mut p = Palette::new(Scheme::MkitDark, Accent::Amber);
    // xxplorer's tinted() specialized to BackgroundTint::Red (hue 0).
    // Retain the border brightness, and leave semantic colours alone.
    let tint = |c: &mut Rgba, depth: f32| {
        let grey = (c.r + c.g + c.b) / 3. * depth;
        let red = (0.25 * grey).min(2. / 255.);
        c.r = grey + red;
        c.g = grey - red / 2.;
        c.b = c.g;
    };
    for c in [
        &mut p.bg_canvas,
        &mut p.bg_app,
        &mut p.bg_row_alt,
        &mut p.bg_panel,
        &mut p.bg_chrome,
        &mut p.bg_elevated,
        &mut p.bg_control,
        &mut p.bg_control_active,
        &mut p.bg_track,
        &mut p.bg_track_dim,
        &mut p.bg_sidebar,
        &mut p.bg_toolbar,
    ] {
        tint(c, 0.45);
    }
    for c in [
        &mut p.border_default,
        &mut p.border_control,
        &mut p.border_subtle,
        &mut p.border_row,
        &mut p.border_row_dim,
        &mut p.border_window,
    ] {
        tint(c, 1.);
    }
    p.with_accent([0xff, 0x45, 0x4d])
}

pub fn hover() -> Rgba {
    Rgba {
        a: 0.06,
        ..gpui::rgb(0xffffff)
    }
}

pub fn selected() -> Rgba {
    Rgba {
        a: 0.10,
        ..gpui::rgb(0xffffff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blackbird::{Choice, fonts, theme::luminance};
    use gpui::WindowAppearance;
    use std::collections::BTreeMap;

    #[gpui::test]
    fn installs_xxplorer_dark_and_matching_mkit_controls(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx).unwrap();
            let p = palette(cx);
            let scheme = Choice::Dark.scheme(WindowAppearance::Light);
            assert_eq!(p.scheme, scheme);
            assert_eq!(channels(p.bg_sidebar), [5, 3, 3]);
            assert_eq!(channels(p.bg_panel), [12, 9, 9]);
            assert_eq!(channels(p.border_default), [47, 44, 44]);
            assert_eq!(
                p.status_error,
                Palette::new(scheme, Accent::Amber).status_error
            );
            assert!(p.dark && !p.dense);
            assert_eq!((p.font, p.mono), (fonts::INTER, fonts::OPEN_MONO));
            let theme = cx.global::<mkit::core::theme::Theme>();
            assert_eq!(theme.name, "mkit-dark");
            assert_eq!(theme.colors.surface, p.bg_control);
            assert_eq!(theme.colors.accent, p.accent);
            assert_eq!(theme.colors.accent_text, p.on_accent);
            assert_eq!(theme.radii.medium, p.radius_control);
            assert_eq!(theme.typography.body, BODY_SIZE);
            assert_eq!(theme.controls.medium, 28.);
        });
    }

    fn channels(c: Rgba) -> [u8; 3] {
        [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8)
    }

    #[test]
    fn text_meets_wcag_aa_including_on_tints() {
        let p = dark();
        let check = |fg: Rgba, bg: Rgba| {
            let a = luminance(channels(fg));
            let b = luminance(channels(bg));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= 4.5, "{fg:?} on {bg:?}: {ratio:.2}:1");
        };
        for bg in [
            p.bg_canvas,
            p.bg_sidebar,
            p.bg_app,
            p.bg_panel,
            p.bg_toolbar,
            p.bg_elevated,
            p.bg_control,
            p.bg_control_active,
            p.bg_panel.blend(hover()),
            p.bg_panel.blend(selected()),
        ] {
            for fg in [
                p.text_primary,
                p.text_body,
                p.text_secondary,
                p.text_muted,
                p.text_dim,
                p.accent_text,
            ] {
                check(fg, bg);
            }
        }
        check(p.rate_up, p.bg_chrome);
        check(p.on_accent, p.accent);
        check(p.status_error, p.bg_control);
        check(
            p.text_primary,
            p.progress_active.blend(p.progress_label_backdrop()),
        );
        for (text, tint) in [
            (p.accent_text, p.accent_tint),
            (p.rate_up_text, p.rate_up_tint),
            (p.status_warn, p.warn_tint),
            (p.error_text, p.error_tint),
            (p.label_apps_text, p.apps_tint),
            (
                p.progress_complete,
                Rgba {
                    a: 0.10,
                    ..p.progress_complete
                },
            ),
        ] {
            check(text, p.bg_panel.blend(tint));
        }
    }

    fn color(c: Rgba) -> String {
        let [r, g, b] = channels(c);
        if c.a == 1. {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("rgba({r},{g},{b},{:.2})", c.a)
        }
    }

    #[test]
    fn design_tokens_match_the_installed_palette() {
        let css = include_str!("../../../design/theme/xxplorer-dark.css");
        let root = css
            .split_once(":root {")
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0;
        let mut tokens = BTreeMap::new();
        for entry in root.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (key, value) = entry.strip_prefix("--").unwrap().split_once(':').unwrap();
            assert!(
                tokens.insert(key, value.trim()).is_none(),
                "duplicate --{key}"
            );
        }
        let p = dark();
        let mut check = |key: &str, expected: String| {
            assert_eq!(tokens.remove(key), Some(expected.as_str()), "--{key}");
        };
        macro_rules! fields {
            ($css:expr; $($field:ident),+ $(,)?) => {
                $(check(&stringify!($field).replace('_', "-"), ($css)(p.$field));)+
            };
        }
        fields!(color;
            bg_canvas, bg_app, bg_row_alt, bg_panel, bg_chrome, bg_elevated, bg_control,
            bg_control_active, bg_control_selected, bg_track, bg_track_dim, bg_sidebar,
            bg_toolbar, border_strong, border_default, border_control, border_subtle, border_row,
            border_row_dim, border_window, text_primary, text_body, text_secondary, text_muted,
            text_dim, text_faint, text_fainter, text_ghost, state_disabled, accent, accent_tint,
            accent_text, on_accent, rate_up, rate_up_tint, rate_up_text, progress_active,
            progress_complete, status_error, status_warn, label_apps, label_apps_text,
        );
        fields!(|n| format!("{n}px");
            space_4, space_6, space_8, space_10, space_12, space_14, space_16, space_18, space_20,
            radius_chip, radius_control, radius_card, radius_panel, radius_native,
            radius_native_window, radius_full, h_topbar, h_toolbar, h_native_toolbar, h_row,
            h_row_compact, h_header, h_control,
        );
        check("body-size", format!("{BODY_SIZE}px"));
        check("body-line-height", format!("{BODY_LINE_HEIGHT}px"));
        fields!(str::to_owned; font_sans, font_native, font_mono);
        fields!(|s: mkit::core::theme::ShadowToken| format!(
            "{} {}px {}px rgba(0,0,0,{})", s.x, s.y, s.blur, s.color.a
        ); shadow_window, shadow_modal, shadow_menu);
        for (name, value) in [
            ("hover", hover()),
            ("selected", selected()),
            ("focus-ring", p.focus),
            ("status-warn-tint", p.warn_tint),
            ("status-error-tint", p.error_tint),
            ("status-error-text", p.error_text),
            ("label-apps-tint", p.apps_tint),
            (
                "status-ok-tint",
                Rgba {
                    a: 0.10,
                    ..p.progress_complete
                },
            ),
            ("progress-label-backdrop", p.progress_label_backdrop()),
        ] {
            check(name, color(value));
        }
        check(
            "scrim",
            color(Rgba {
                a: 0.35,
                ..gpui::rgb(0)
            }),
        );
        for (name, source) in [
            ("accent-ink", "accent-text"),
            ("accent-tint-strong", "selected"),
            ("text-name", "text-dim"),
            ("text-native", "text-body"),
            ("bg-row-zebra", "bg-row-alt"),
            ("bg-control-trough", "bg-control"),
            ("bg-popover", "bg-elevated"),
            ("bg-toast", "bg-elevated"),
            ("border-check", "border-strong"),
            ("border-menu-sep", "border-subtle"),
            ("chart-grid", "bg-track"),
            ("knob", "text-primary"),
            ("status-ok", "progress-complete"),
            ("status-ok-text", "progress-complete"),
        ] {
            check(name, format!("var(--{source})"));
        }
        assert!(tokens.is_empty(), "unverified tokens: {tokens:?}");
    }
}
