// Ported from xxplorer crates/xx-ui/src/theme.rs @ c53afb29f2a7d11389812b5275e2858875dc9576; keep in step.

use gpui::{App, BoxShadow, Global, Rgba, point, rgb};
use mkit::core::theme::{self as mk, ShadowToken, Theme};

use crate::scale::{self, px};

fn tint(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a,
    }
}

fn shadow(x: f32, y: f32, blur: f32, a: f32) -> ShadowToken {
    ShadowToken {
        x,
        y,
        blur,
        spread: 0.,
        color: tint(0, 0, 0, a),
    }
}

pub fn box_shadow(token: ShadowToken) -> BoxShadow {
    BoxShadow {
        color: token.color.into(),
        offset: point(px(token.x), px(token.y)),
        blur_radius: px(token.blur),
        spread_radius: px(token.spread),
        inset: false,
    }
}

macro_rules! blackbird_tokens {
    ($( $kind:ty { $( $field:ident: $value:expr, )* } )*) => {
        #[derive(Clone, Copy)]
        pub struct Palette {
            $($(pub $field: $kind,)*)*
        }

        impl Palette {
            pub fn blackbird_red() -> Self {
                Self { $($($field: $value,)*)* }
            }

            #[cfg(test)]
            fn css_tokens(self) -> std::collections::BTreeMap<String, String> {
                [ $($( (stringify!($field).replace('_', "-"), CssValue::css(self.$field)), )*)* ]
                    .into_iter().collect()
            }
        }
    }
}

blackbird_tokens! {
    Rgba {
        bg_canvas: rgb(0x0b0c0d),
        bg_app: rgb(0x101214),
        bg_row_alt: rgb(0x121417),
        bg_panel: rgb(0x0e1012),
        bg_chrome: rgb(0x15181b),
        bg_elevated: rgb(0x1a1e22),
        bg_control: rgb(0x1b1f23),
        bg_control_active: rgb(0x1f2429),
        bg_control_selected: rgb(0x3a3f45),
        bg_track: rgb(0x1e2226),
        bg_track_dim: rgb(0x191c20),
        bg_sidebar: rgb(0x16191c),
        bg_toolbar: rgb(0x131619),
        border_strong: rgb(0x33383e),
        border_default: rgb(0x26292e),
        border_control: rgb(0x2c3035),
        border_subtle: rgb(0x1c1f23),
        border_row: rgb(0x191c20),
        border_row_dim: rgb(0x17191c),
        border_window: rgb(0x2e3237),
        text_primary: rgb(0xe8eaed),
        text_body: rgb(0xd6d9dd),
        text_secondary: rgb(0xb6bbc1),
        text_muted: rgb(0x9aa0a7),
        text_dim: rgb(0x8b9199),
        text_faint: rgb(0x7c828a),
        text_fainter: rgb(0x6b7178),
        text_ghost: rgb(0x5d6369),
        state_disabled: rgb(0x4b5158),
        accent: rgb(0xef4444),
        accent_tint: tint(239, 68, 68, 0.10),
        accent_text: rgb(0xf9a8a8),
        on_accent: rgb(0x0b0c0d),
        rate_up: rgb(0x22d3ee),
        rate_up_tint: tint(34, 211, 238, 0.12),
        rate_up_text: rgb(0x8ae4ef),
        progress_active: rgb(0x2f9dff),
        progress_complete: rgb(0x3fb950),
        status_error: rgb(0xe0705a),
        status_warn: rgb(0xc9a86a),
        label_apps: rgb(0xa78bfa),
        label_apps_text: rgb(0xc4b5fd),
    }
    f32 {
        space_4: 4.,
        space_6: 6.,
        space_8: 8.,
        space_10: 10.,
        space_12: 12.,
        space_14: 14.,
        space_16: 16.,
        space_18: 18.,
        space_20: 20.,
        radius_chip: 2.,
        radius_control: 3.,
        radius_card: 4.,
        radius_panel: 6.,
        radius_native: 7.,
        radius_native_window: 11.,
        radius_full: 9999.,
        h_topbar: 44.,
        h_toolbar: 36.,
        h_native_toolbar: 52.,
        h_row: 30.,
        h_row_compact: 26.,
        h_header: 28.,
        h_control: 24.,
    }
    &'static str {
        font_sans: r#""IBM Plex Sans", system-ui, sans-serif"#,
        font_native: r#"-apple-system, BlinkMacSystemFont, "SF Pro Text", "IBM Plex Sans", system-ui, sans-serif"#,
        font_mono: r#""IBM Plex Mono", ui-monospace, monospace"#,
    }
    ShadowToken {
        shadow_window: shadow(0., 24., 60., 0.5),
        shadow_modal: shadow(0., 24., 60., 0.6),
        shadow_menu: shadow(0., 18., 40., 0.6),
    }
}

impl Global for Palette {}

impl Palette {
    pub fn warn_tint(self) -> Rgba {
        tint(217, 175, 106, 0.12)
    }
    pub fn apps_tint(self) -> Rgba {
        tint(167, 139, 250, 0.14)
    }
    pub fn error_tint(self) -> Rgba {
        tint(224, 112, 90, 0.14)
    }
    pub fn error_text(self) -> Rgba {
        rgb(0xefa595)
    }
    pub fn progress_label_backdrop(self) -> Rgba {
        Rgba {
            a: 0.85,
            ..self.bg_canvas
        }
    }
}

pub fn blackbird_red() -> Theme {
    let p = Palette::blackbird_red();
    let mut theme = mk::SHADCN_DARK;
    theme.name = "blackbird-red";
    let c = &mut theme.colors;
    c.background = p.bg_app;
    c.surface = p.bg_sidebar;
    c.elevated_surface = p.bg_elevated;
    c.text = p.text_primary;
    c.text_muted = p.text_dim;
    c.border = p.border_default;
    c.accent = p.accent;
    c.accent_text = p.on_accent;
    c.focus = p.accent;
    c.success = p.progress_complete;
    c.warning = p.status_warn;
    c.danger = p.status_error;
    c.disabled = p.state_disabled;
    theme.radii.small = p.radius_chip;
    theme.radii.medium = p.radius_control;
    theme.radii.large = p.radius_panel;
    theme.radii.pill = p.radius_full;
    theme.controls.small = p.h_control;
    theme.controls.medium = p.h_header;
    theme.typography.body = 12.;
    theme.typography.caption = 11.;
    theme.typography.body_emphasis = 13.;
    theme.shadows.medium = p.shadow_menu;
    theme.shadows.large = p.shadow_modal;
    theme
}

fn scaled(mut theme: Theme, s: f32) -> Theme {
    let t = &mut theme.typography;
    for v in [
        &mut t.caption,
        &mut t.body,
        &mut t.body_emphasis,
        &mut t.heading_small,
        &mut t.heading,
        &mut t.heading_large,
    ] {
        *v *= s;
    }
    let sp = &mut theme.spacing;
    for v in [
        &mut sp.xsmall,
        &mut sp.small,
        &mut sp.medium,
        &mut sp.large,
        &mut sp.xlarge,
        &mut sp.xxlarge,
    ] {
        *v *= s;
    }
    let c = &mut theme.controls;
    for v in [&mut c.xsmall, &mut c.small, &mut c.medium, &mut c.large] {
        *v *= s;
    }
    theme
}

pub fn apply(cx: &mut App) {
    cx.set_global(Palette::blackbird_red());
    mk::set_theme(cx, scaled(blackbird_red(), scale::get()));
}

#[cfg(test)]
trait CssValue {
    fn css(self) -> String;
}

#[cfg(test)]
impl CssValue for Rgba {
    fn css(self) -> String {
        let [r, g, b] = [self.r, self.g, self.b].map(|v| (v * 255.).round() as u8);
        if self.a == 1. {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("rgba({r},{g},{b},{:.2})", self.a)
        }
    }
}

#[cfg(test)]
impl CssValue for f32 {
    fn css(self) -> String {
        format!("{self}px")
    }
}

#[cfg(test)]
impl CssValue for &str {
    fn css(self) -> String {
        self.to_owned()
    }
}

#[cfg(test)]
impl CssValue for ShadowToken {
    fn css(self) -> String {
        format!(
            "{} {}px {}px rgba(0,0,0,{})",
            self.x, self.y, self.blur, self.color.a
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn every_design_token_matches() {
        let source = include_str!("../../../design/theme/blackbird-red.css");
        let css: BTreeMap<_, _> = source
            .split_once(":root {")
            .unwrap()
            .1
            .split_once('}')
            .unwrap()
            .0
            .split(';')
            .filter_map(|part| part.trim().strip_prefix("--"))
            .map(|part| {
                let (name, value) = part.split_once(':').unwrap();
                (name.to_owned(), value.trim().to_owned())
            })
            .collect();
        assert_eq!(Palette::blackbird_red().css_tokens(), css);
    }

    fn blend(fg: Rgba, bg: Rgba) -> Rgba {
        // CSS tints are composed in sRGB before WCAG luminance is evaluated.
        let mix = |front: f32, back: f32| front * fg.a + back * (1. - fg.a);
        Rgba {
            r: mix(fg.r, bg.r),
            g: mix(fg.g, bg.g),
            b: mix(fg.b, bg.b),
            a: 1.,
        }
    }

    fn luminance(rgb: Rgba) -> f32 {
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
    }

    #[test]
    fn readable_text_meets_wcag_aa_on_its_surfaces() {
        let p = Palette::blackbird_red();
        let mut pairs = vec![
            ("accent stat", p.accent, p.bg_chrome),
            ("cyan stat", p.rate_up, p.bg_chrome),
            ("empty status", p.text_dim, p.bg_toolbar),
            (
                "progress label over fill",
                p.text_primary,
                blend(p.progress_label_backdrop(), p.progress_active),
            ),
            ("on accent", p.on_accent, p.accent),
            ("danger button", p.status_error, p.bg_control),
            (
                "accent chip",
                p.accent_text,
                blend(p.accent_tint, p.bg_panel),
            ),
            (
                "cyan chip",
                p.rate_up_text,
                blend(p.rate_up_tint, p.bg_panel),
            ),
            ("warn chip", p.status_warn, blend(p.warn_tint(), p.bg_panel)),
            (
                "apps chip",
                p.label_apps_text,
                blend(p.apps_tint(), p.bg_panel),
            ),
            (
                "error chip",
                p.error_text(),
                blend(p.error_tint(), p.bg_panel),
            ),
            ("skip chip", p.text_muted, p.bg_track_dim),
        ];
        for bg in [
            p.bg_app,
            p.bg_panel,
            p.bg_toolbar,
            p.bg_sidebar,
            p.bg_elevated,
            p.bg_chrome,
            p.bg_control,
            p.bg_control_active,
        ] {
            for fg in [
                p.text_primary,
                p.text_body,
                p.text_secondary,
                p.text_muted,
                p.text_dim,
            ] {
                pairs.push(("base text", fg, bg));
            }
        }
        for (name, fg, bg) in pairs {
            let (fg, bg) = (luminance(fg), luminance(bg));
            let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
            assert!(ratio >= 4.5, "{name}: {ratio:.2}:1");
        }
    }
}
