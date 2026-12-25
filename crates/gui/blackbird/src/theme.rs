//! The suite's themes (BLACKBIRD): one token set, painted seven ways.
//!
//! - **Blackbird** dark and light: dense, IBM Plex, square-ish, one accent per app
//!   ([`Accent`]: amber for xxplorer, red for xxtract, indigo for xxbackup, teal for xxv).
//! - **Dark**: OpenCode's desktop app (2026-12-14): near-black window, rounded grey panels,
//!   neutral selections and a blue accent, in Inter and OpenMono.
//! - **Light**: Metal Light, mkit's shadcn light with Finder's grey metal colours and a blue
//!   accent, in Geist.
//! - **macOS** dark and light: Finder on Tahoe (2026-12-16, the canvas's "Browse · macOS
//!   native" boards): a floating sidebar card, capsule toolbar groups, striped rows and
//!   selections filled with the system's selection blue, in the system font on a Mac.
//! - **High contrast**: mkit's.
//!
//! Every theme fills the same [`Palette`], so a widget written against it paints in all seven.
//! [`Palette::mkit`] gives mkit's [`Theme`] for its components. The dark Blackbird values are
//! the design's (`xxtract/design/theme/blackbird-*.css`, checked by the tests); the light ones
//! were drawn for this kit (2026-12-09) and every readable pair keeps WCAG AA (4.5:1).

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, BoxShadow, Global, Rgba, WindowAppearance, point, rgb};
use mkit::core::theme::{self as mk, ShadowToken, Theme};

use crate::scale::{self, px};

pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

pub(crate) fn tint(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a,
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

pub use blackbird_tokens::{Accent, BackgroundTint, Choice, Scheme};

/// Every shared token converted to the types GPUI and mkit paint with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette(blackbird_tokens::Palette<Rgba, ShadowToken>);

impl Global for Palette {}

impl std::ops::Deref for Palette {
    type Target = blackbird_tokens::Palette<Rgba, ShadowToken>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Palette {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<blackbird_tokens::Palette> for Palette {
    fn from(tokens: blackbird_tokens::Palette) -> Self {
        fn colour(blackbird_tokens::Rgba { r, g, b, a }: blackbird_tokens::Rgba) -> Rgba {
            Rgba { r, g, b, a }
        }
        Self(tokens.map(colour, |token| ShadowToken {
            x: token.x,
            y: token.y,
            blur: token.blur,
            spread: token.spread,
            color: colour(token.color),
        }))
    }
}

impl Palette {
    pub fn new(scheme: Scheme, accent: Accent) -> Self {
        blackbird_tokens::Palette::new(scheme, accent).into()
    }

    pub fn new_tinted(scheme: Scheme, accent: Accent, tint: BackgroundTint) -> Self {
        blackbird_tokens::Palette::new(scheme, accent)
            .with_background_tint(tint)
            .into()
    }

    /// With the desktop's or the user's accent colour instead of the theme's. High contrast
    /// keeps its own.
    pub fn with_accent(mut self, [r, g, b]: [u8; 3]) -> Self {
        if self.scheme == Scheme::HighContrast {
            return self;
        }
        let colour = tint(r, g, b, 1.);
        self.accent = colour;
        self.accent_text = colour;
        self.accent_tint = tint(r, g, b, 0.10);
        self.on_accent = text_on([r, g, b]);
        self.focus = colour;
        self
    }

    pub fn progress_label_backdrop(self) -> Rgba {
        Rgba {
            a: 0.85,
            ..self.bg_canvas
        }
    }

    /// mkit's theme for its components, in this palette's colours (and in Blackbird, its
    /// radii, control heights and type sizes).
    pub fn mkit(&self) -> Theme {
        let mut theme = match self.scheme {
            Scheme::BlackbirdDark | Scheme::MkitDark | Scheme::MacDark => mk::SHADCN_DARK,
            Scheme::BlackbirdLight | Scheme::MkitLight | Scheme::MacLight => mk::SHADCN_LIGHT,
            Scheme::HighContrast => mk::HIGH_CONTRAST,
        };
        theme.name = self.scheme.name();
        let c = &mut theme.colors;
        c.background = self.bg_app;
        c.surface = self.bg_sidebar;
        c.elevated_surface = self.bg_elevated;
        c.text = self.text_primary;
        c.text_muted = self.text_dim;
        c.border = self.border_default;
        c.accent = self.accent;
        c.accent_text = self.on_accent;
        c.focus = self.focus;
        c.success = self.progress_complete;
        c.warning = self.status_warn;
        c.danger = self.status_error;
        c.disabled = self.state_disabled;
        if self.dense {
            theme.radii.small = self.radius_chip;
            theme.radii.medium = self.radius_control;
            theme.radii.large = self.radius_panel;
            theme.radii.pill = self.radius_full;
            theme.controls.small = self.h_control;
            theme.controls.medium = self.h_header;
            theme.typography.body = self.body_size();
            theme.typography.caption = 11.;
            theme.typography.body_emphasis = 13.;
            theme.shadows.medium = self.shadow_menu;
            theme.shadows.large = self.shadow_modal;
        }
        if self.scheme == Scheme::MkitDark {
            // Cards and tracks are raised from the panel, not cut down to the window.
            theme.colors.surface = self.bg_control;
            // OpenCode's: 13 px text, 28 px controls and menu rows, 2 px round them in a menu
            // or a segmented control, 4/6/10 px corners.
            theme.radii.small = self.radius_chip;
            theme.radii.medium = self.radius_control;
            theme.radii.large = self.radius_panel;
            theme.radii.pill = self.radius_full;
            theme.controls.small = self.h_header;
            theme.controls.medium = self.h_header;
            theme.controls.large = 32.;
            theme.spacing.xsmall = 2.;
            theme.typography.body = self.body_size();
            theme.typography.caption = 12.;
            theme.typography.body_emphasis = 13.;
            theme.shadows.medium = self.shadow_menu;
            theme.shadows.large = self.shadow_modal;
        }
        if self.scheme.is_mac() {
            // AppKit's: 13 px text, 11 px captions, 6/8/10 px corners, 24 px controls.
            theme.radii.small = self.radius_chip;
            theme.radii.medium = self.radius_control;
            theme.radii.large = self.radius_panel;
            theme.radii.pill = self.radius_full;
            theme.controls.small = self.h_control;
            theme.controls.medium = self.h_header;
            theme.typography.body = self.body_size();
            theme.typography.caption = 11.;
            theme.typography.body_emphasis = 13.;
            theme.shadows.medium = self.shadow_menu;
            theme.shadows.large = self.shadow_modal;
        }
        theme
    }
}

/// mkit's sizes at the UI scale: text, spacing and control heights, so its components grow
/// with the app's own layout. Radii, borders and shadows stay as designed.
pub fn scaled(mut theme: Theme, s: f32) -> Theme {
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
        &mut sp.none,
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

static DENSE: AtomicBool = AtomicBool::new(false);

/// Whether the palette in effect is dense (Blackbird), for layout code with no context at
/// hand.
pub fn dense() -> bool {
    DENSE.load(Ordering::Relaxed)
}

/// Install `palette` as the [`Palette`] global and its mkit theme, at the UI scale, as mkit's.
/// Callers repaint their windows.
pub fn apply(palette: Palette, cx: &mut App) {
    DENSE.store(palette.dense, Ordering::Relaxed);
    cx.set_global(palette);
    mk::set_theme(cx, scaled(palette.mkit(), scale::get()));
}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(rgb: [u8; 3]) -> f32 {
    let channel = |c: u8| {
        let c = f32::from(c) / 255.;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

/// Black or white, whichever reads better on `background` (by WCAG contrast).
pub fn text_on(background: [u8; 3]) -> Rgba {
    let l = luminance(background);
    let on_white = 1.05 / (l + 0.05);
    let on_black = (l + 0.05) / 0.05;
    if on_black >= on_white {
        rgb(0x000000)
    } else {
        rgb(0xffffff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts;

    #[test]
    fn xxv_and_the_viewer_use_the_same_theme_tokens() {
        for scheme in Scheme::ALL {
            let raw = blackbird_tokens::Palette::new(scheme, Accent::Teal)
                .with_background_tint(BackgroundTint::Red);
            let kit = Palette::new_tinted(scheme, Accent::Teal, BackgroundTint::Red);
            let colour = |value: blackbird_tokens::Rgba| Rgba {
                r: value.r,
                g: value.g,
                b: value.b,
                a: value.a,
            };
            assert_eq!(kit.bg_elevated, colour(raw.bg_elevated));
            assert_eq!(kit.accent, colour(raw.accent));
            assert_eq!(kit.on_accent, colour(raw.on_accent));
            assert_eq!(kit.text_body, colour(raw.text_body));
            assert_eq!(kit.h_topbar, raw.h_topbar);
            assert_eq!(kit.h_row, raw.h_row);
            assert_eq!(kit.space_12, raw.space_12);
            assert_eq!(kit.font, raw.font);
            assert!(fonts::BUNDLED.contains(&raw.regular_font()));
        }
    }

    #[test]
    fn the_accent_is_per_app_and_only_in_blackbird() {
        let amber = rgb(0xf59e0b);
        assert_eq!(
            Palette::new(Scheme::BlackbirdDark, Accent::Amber).accent,
            amber
        );
        assert_eq!(
            Palette::new(Scheme::BlackbirdDark, Accent::Indigo).accent,
            rgb(0x818cf8)
        );
        assert_eq!(
            Palette::new(Scheme::BlackbirdLight, Accent::Red).accent,
            rgb(0xb91c1c)
        );
        for scheme in [
            Scheme::MkitDark,
            Scheme::MkitLight,
            Scheme::MacDark,
            Scheme::MacLight,
            Scheme::HighContrast,
        ] {
            assert_eq!(
                Palette::new(scheme, Accent::Amber),
                Palette::new(scheme, Accent::Red)
            );
        }
    }

    #[test]
    fn dark_gives_mkit_opencodes_sizes() {
        let t = Palette::new(Scheme::MkitDark, Accent::Amber).mkit();
        assert_eq!((t.typography.body, t.typography.caption), (13., 12.));
        assert_eq!(
            (t.radii.small, t.radii.medium, t.radii.large),
            (4., 6., 10.)
        );
        assert_eq!((t.controls.small, t.controls.medium), (28., 28.));
        assert_eq!(t.colors.background, rgb(0x161616));
        assert_eq!(t.colors.accent, rgb(0x3b5cf6));
    }

    #[test]
    fn macos_is_the_boards_finder_in_both_appearances() {
        for (scheme, window, sidebar, dark) in [
            (Scheme::MacDark, 0x1e1e20, 0x2a2a2d, true),
            (Scheme::MacLight, 0xffffff, 0xf0f0f3, false),
        ] {
            let p = Palette::new(scheme, Accent::Amber);
            assert_eq!(
                (p.bg_app, p.bg_sidebar, p.dark),
                (rgb(window), rgb(sidebar), dark)
            );
            assert!(scheme.is_mac() && scheme.is_dark() == dark);
            let t = p.mkit();
            assert_eq!((t.typography.body, t.typography.caption), (13., 11.));
            assert_eq!(
                (t.radii.small, t.radii.medium, t.radii.large),
                (4., 6., 10.)
            );
        }
        assert_eq!(Choice::MacLight.scheme(true), Scheme::MacLight);
    }

    #[test]
    fn high_contrast_is_mkits_own() {
        let ours = Palette::new(Scheme::HighContrast, Accent::Amber).mkit();
        assert_eq!(
            Theme {
                name: mk::HIGH_CONTRAST.name,
                ..ours
            },
            mk::HIGH_CONTRAST
        );
    }

    #[test]
    fn saved_choices_map_to_the_nearest_theme_left() {
        for (token, choice) in [
            ("system", Choice::System),
            ("blackbird", Choice::Blackbird),
            ("blackbird-light", Choice::BlackbirdLight),
            ("dark", Choice::Dark),
            ("shadcn-dark", Choice::Dark),
            ("dark-chrome", Choice::Dark),
            ("light", Choice::Light),
            ("metal-light", Choice::Light),
            ("shadcn-light", Choice::Light),
            ("macos-dark", Choice::MacDark),
            ("macos-light", Choice::MacLight),
            ("high-contrast", Choice::HighContrast),
        ] {
            assert_eq!(Choice::from_token(token), Some(choice), "{token}");
        }
        assert_eq!(Choice::from_token("solarized"), None);
        for choice in Choice::ALL {
            assert_eq!(Choice::from_token(choice.token()), Some(choice));
        }
        assert_eq!(Choice::System.scheme(true), Scheme::MkitDark);
        assert_eq!(Choice::System.scheme(false), Scheme::MkitLight);
        assert_eq!(Choice::Blackbird.scheme(false), Scheme::BlackbirdDark);
    }

    #[test]
    fn a_desktop_accent_replaces_the_themes_but_not_high_contrasts() {
        let p = Palette::new(Scheme::MkitDark, Accent::Amber).with_accent([200, 40, 40]);
        let red = rgb(0xc82828);
        assert_eq!((p.accent, p.focus, p.on_accent), (red, red, rgb(0xffffff)));
        assert_eq!(p.mkit().colors.accent, red);
        let hc = Palette::new(Scheme::HighContrast, Accent::Amber);
        assert_eq!(hc.with_accent([200, 40, 40]), hc);
    }

    #[test]
    fn text_on_an_accent_is_the_more_readable_of_black_and_white() {
        assert_eq!(text_on([61, 174, 233]), rgb(0x000000));
        assert_eq!(text_on([30, 60, 160]), rgb(0xffffff));
        assert_eq!(text_on([255, 255, 255]), rgb(0x000000));
        assert_eq!(text_on([0, 0, 0]), rgb(0xffffff));
    }

    #[test]
    fn mkit_sizes_follow_the_ui_scale_but_radii_do_not() {
        let base = mk::SHADCN_DARK;
        let big = scaled(base, 1.5);
        assert_eq!(big.typography.body, base.typography.body * 1.5);
        assert_eq!(big.spacing.large, base.spacing.large * 1.5);
        assert_eq!(big.controls.medium, base.controls.medium * 1.5);
        assert_eq!(big.radii, base.radii);
        assert_eq!(big.borders, base.borders);
        assert_eq!(scaled(base, 1.).typography, base.typography);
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

    fn contrast(fg: Rgba, bg: Rgba) -> f32 {
        let l = |c: Rgba| luminance([c.r, c.g, c.b].map(|v| (v * 255.).round() as u8));
        let (fg, bg) = (l(fg), l(bg));
        (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
    }

    #[test]
    fn readable_text_meets_wcag_aa_in_every_theme_and_accent() {
        for scheme in Scheme::ALL {
            for accent in [Accent::Amber, Accent::Red, Accent::Indigo, Accent::Teal] {
                let p = Palette::new(scheme, accent);
                // Dark's accent fills; its text on a surface is the lighter `accent_text`, as
                // in OpenCode.
                let accent_ink = match scheme {
                    Scheme::MkitDark | Scheme::MacDark | Scheme::MacLight => p.accent_text,
                    _ => p.accent,
                };
                let mut pairs = vec![
                    ("accent stat", accent_ink, p.bg_chrome),
                    ("accent on the window", accent_ink, p.bg_app),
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
                    ("warn chip", p.status_warn, blend(p.warn_tint, p.bg_panel)),
                    (
                        "apps chip",
                        p.label_apps_text,
                        blend(p.apps_tint, p.bg_panel),
                    ),
                    ("error chip", p.error_text, blend(p.error_tint, p.bg_panel)),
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
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{} {accent:?} {name}: {ratio:.2}:1",
                        scheme.name()
                    );
                }
            }
        }
    }
}
