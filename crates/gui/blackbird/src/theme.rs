//! The suite's themes (BLACKBIRD): one token set, painted five ways.
//!
//! - **Blackbird** dark and light: dense, IBM Plex, square-ish, one accent per app
//!   ([`Accent`]: amber for xxplorer, red for xxtract, indigo for xxbackup).
//! - **mkit** dark and light: mkit's shadcn dark, and Metal Light (shadcn light with Finder's
//!   grey metal colours and a blue accent), in Geist.
//! - **High contrast**: mkit's.
//!
//! Every theme fills the same [`Palette`], so a widget written against it paints in all five.
//! [`Palette::mkit`] gives mkit's [`Theme`] for its components. The dark Blackbird values are
//! the design's (`xxtract/design/theme/blackbird-*.css`, checked by the tests); the light ones
//! were drawn for this kit (2026-12-09) and every readable pair keeps WCAG AA (4.5:1).

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, BoxShadow, Global, Rgba, WindowAppearance, point, rgb};
use mkit::core::theme::{self as mk, ShadowToken, Theme};

use crate::fonts;
use crate::scale::{self, px};

/// The five themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scheme {
    BlackbirdDark,
    BlackbirdLight,
    MkitDark,
    MkitLight,
    HighContrast,
}

impl Scheme {
    pub const ALL: [Scheme; 5] = [
        Scheme::BlackbirdDark,
        Scheme::BlackbirdLight,
        Scheme::MkitDark,
        Scheme::MkitLight,
        Scheme::HighContrast,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scheme::BlackbirdDark => "blackbird-dark",
            Scheme::BlackbirdLight => "blackbird-light",
            Scheme::MkitDark => "mkit-dark",
            Scheme::MkitLight => "mkit-light",
            Scheme::HighContrast => "high-contrast",
        }
    }

    pub fn is_blackbird(self) -> bool {
        matches!(self, Scheme::BlackbirdDark | Scheme::BlackbirdLight)
    }

    pub fn is_dark(self) -> bool {
        !matches!(self, Scheme::BlackbirdLight | Scheme::MkitLight)
    }
}

/// What the user picked: a theme, or System (mkit dark or light, following the desktop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    System,
    Blackbird,
    BlackbirdLight,
    Dark,
    Light,
    HighContrast,
}

impl Choice {
    pub const ALL: [Choice; 6] = [
        Choice::System,
        Choice::Blackbird,
        Choice::BlackbirdLight,
        Choice::Dark,
        Choice::Light,
        Choice::HighContrast,
    ];

    /// The value written in config files and read from `*_THEME` variables.
    pub fn token(self) -> &'static str {
        match self {
            Choice::System => "system",
            Choice::Blackbird => "blackbird",
            Choice::BlackbirdLight => "blackbird-light",
            Choice::Dark => "dark",
            Choice::Light => "light",
            Choice::HighContrast => "high-contrast",
        }
    }

    /// A token, or one of the names themes had before BLACKBIRD (2026-12-09), mapped to the
    /// nearest theme left: xxplorer's shadcn and plain mkit themes become mkit dark or light,
    /// and "dark with light files" becomes dark.
    pub fn from_token(token: &str) -> Option<Choice> {
        Some(match token.trim() {
            "system" => Choice::System,
            "blackbird" | "blackbird-dark" => Choice::Blackbird,
            "blackbird-light" => Choice::BlackbirdLight,
            "dark" | "mkit-dark" | "shadcn-dark" | "dark-chrome" => Choice::Dark,
            "light" | "mkit-light" | "metal-light" | "shadcn-light" => Choice::Light,
            "high-contrast" => Choice::HighContrast,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Choice::System => "System",
            Choice::Blackbird => "Blackbird",
            Choice::BlackbirdLight => "Blackbird light",
            Choice::Dark => "Dark",
            Choice::Light => "Light",
            Choice::HighContrast => "High contrast",
        }
    }

    /// The theme to paint with when the desktop is in `appearance`.
    pub fn scheme(self, appearance: WindowAppearance) -> Scheme {
        match self {
            Choice::System if is_dark(appearance) => Scheme::MkitDark,
            Choice::System => Scheme::MkitLight,
            Choice::Blackbird => Scheme::BlackbirdDark,
            Choice::BlackbirdLight => Scheme::BlackbirdLight,
            Choice::Dark => Scheme::MkitDark,
            Choice::Light => Scheme::MkitLight,
            Choice::HighContrast => Scheme::HighContrast,
        }
    }

    pub fn is_blackbird(self) -> bool {
        matches!(self, Choice::Blackbird | Choice::BlackbirdLight)
    }
}

pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Each app's Blackbird accent. The mkit themes and high contrast keep their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    /// xxplorer, xxdu.
    Amber,
    /// xxtract.
    Red,
    /// xxbackup.
    Indigo,
}

/// The accent's colours: the accent, the text of accent chips, and text on the accent.
struct AccentColours {
    accent: u32,
    text: u32,
    on: u32,
}

impl Accent {
    fn colours(self, dark: bool) -> AccentColours {
        let (accent, text, on) = match (self, dark) {
            (Accent::Amber, true) => (0xf59e0b, 0xf8c777, 0x0b0c0d),
            (Accent::Red, true) => (0xef4444, 0xf9a8a8, 0x0b0c0d),
            (Accent::Indigo, true) => (0x818cf8, 0xc7cdfd, 0x0b0c0d),
            // The light accents are darker, to keep 4.5:1 on the light surfaces.
            (Accent::Amber, false) => (0x9a4a06, 0x7c3a0a, 0xffffff),
            (Accent::Red, false) => (0xb91c1c, 0x991b1b, 0xffffff),
            (Accent::Indigo, false) => (0x4f46e5, 0x3730a3, 0xffffff),
        };
        AccentColours { accent, text, on }
    }
}

pub(crate) fn tint(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a,
    }
}

fn hex_tint(hex: u32, a: f32) -> Rgba {
    Rgba { a, ..rgb(hex) }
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

/// The palette's fields: the design's CSS tokens (the tests compare them with the design's
/// files), then the ones the design has no CSS for.
macro_rules! palette {
    (
        css { $( $kind:ty { $( $field:ident ),* $(,)? } )* }
        other { $( $(#[$meta:meta])* $ofield:ident: $okind:ty ),* $(,)? }
    ) => {
        /// Every colour and size the suite paints with, in one theme.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Palette {
            $($(pub $field: $kind,)*)*
            $( $(#[$meta])* pub $ofield: $okind, )*
        }

        impl Palette {
            #[cfg(test)]
            pub(crate) fn css_tokens(&self) -> std::collections::BTreeMap<String, String> {
                [ $($( (stringify!($field).replace('_', "-"), tests::CssValue::css(self.$field)), )*)* ]
                    .into_iter()
                    .collect()
            }
        }
    };
}

palette! {
    css {
        Rgba {
            bg_canvas, bg_app, bg_row_alt, bg_panel, bg_chrome, bg_elevated, bg_control,
            bg_control_active, bg_control_selected, bg_track, bg_track_dim, bg_sidebar,
            bg_toolbar, border_strong, border_default, border_control, border_subtle, border_row,
            border_row_dim, border_window, text_primary, text_body, text_secondary, text_muted,
            text_dim, text_faint, text_fainter, text_ghost, state_disabled, accent, accent_tint,
            accent_text, on_accent, rate_up, rate_up_tint, rate_up_text, progress_active,
            progress_complete, status_error, status_warn, label_apps, label_apps_text,
        }
        f32 {
            space_4, space_6, space_8, space_10, space_12, space_14, space_16, space_18, space_20,
            radius_chip, radius_control, radius_card, radius_panel, radius_native,
            radius_native_window, radius_full, h_topbar, h_toolbar, h_native_toolbar, h_row,
            h_row_compact, h_header, h_control,
        }
        &'static str { font_sans, font_native, font_mono }
        ShadowToken { shadow_window, shadow_modal, shadow_menu }
    }
    other {
        scheme: Scheme,
        dark: bool,
        /// Blackbird's density: shorter rows, striped lists, square tabs.
        dense: bool,
        /// The keyboard focus ring.
        focus: Rgba,
        /// The UI and monospace font families (bundled by [`crate::fonts`]).
        font: &'static str,
        mono: &'static str,
        warn_tint: Rgba,
        apps_tint: Rgba,
        error_tint: Rgba,
        error_text: Rgba,
    }
}

impl Global for Palette {}

impl Palette {
    /// `scheme`, with `accent` if it is a Blackbird theme.
    pub fn new(scheme: Scheme, accent: Accent) -> Self {
        match scheme {
            Scheme::BlackbirdDark => blackbird_dark(accent),
            Scheme::BlackbirdLight => blackbird_light(accent),
            Scheme::MkitDark => mkit_dark(),
            Scheme::MkitLight => mkit_light(),
            Scheme::HighContrast => high_contrast(),
        }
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
            Scheme::BlackbirdDark | Scheme::MkitDark => mk::SHADCN_DARK,
            Scheme::BlackbirdLight | Scheme::MkitLight => mk::SHADCN_LIGHT,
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
            theme.typography.body = 12.;
            theme.typography.caption = 11.;
            theme.typography.body_emphasis = 13.;
            theme.shadows.medium = self.shadow_menu;
            theme.shadows.large = self.shadow_modal;
        }
        theme
    }
}

/// The design's Blackbird (`blackbird-red.css` and its amber and indigo siblings).
fn blackbird_dark(accent: Accent) -> Palette {
    let a = accent.colours(true);
    Palette {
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
        accent: rgb(a.accent),
        accent_tint: hex_tint(a.accent, 0.10),
        accent_text: rgb(a.text),
        on_accent: rgb(a.on),
        rate_up: rgb(0x22d3ee),
        rate_up_tint: tint(34, 211, 238, 0.12),
        rate_up_text: rgb(0x8ae4ef),
        progress_active: rgb(0x2f9dff),
        progress_complete: rgb(0x3fb950),
        status_error: rgb(0xe0705a),
        status_warn: rgb(0xc9a86a),
        label_apps: rgb(0xa78bfa),
        label_apps_text: rgb(0xc4b5fd),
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
        font_sans: r#""IBM Plex Sans", system-ui, sans-serif"#,
        font_native: r#"-apple-system, BlinkMacSystemFont, "SF Pro Text", "IBM Plex Sans", system-ui, sans-serif"#,
        font_mono: r#""IBM Plex Mono", ui-monospace, monospace"#,
        shadow_window: shadow(0., 24., 60., 0.5),
        shadow_modal: shadow(0., 24., 60., 0.6),
        shadow_menu: shadow(0., 18., 40., 0.6),
        scheme: Scheme::BlackbirdDark,
        dark: true,
        dense: true,
        focus: rgb(a.accent),
        font: fonts::PLEX_SANS,
        mono: fonts::PLEX_MONO,
        warn_tint: tint(217, 175, 106, 0.12),
        apps_tint: tint(167, 139, 250, 0.14),
        error_tint: tint(224, 112, 90, 0.14),
        error_text: rgb(0xefa595),
    }
}

/// Blackbird light: the same steps from the canvas forward, in cool greys; text and status
/// colours darkened to keep 4.5:1.
fn blackbird_light(accent: Accent) -> Palette {
    let a = accent.colours(false);
    Palette {
        bg_canvas: rgb(0xdfe2e6),
        bg_app: rgb(0xf7f8f9),
        bg_row_alt: rgb(0xf1f3f5),
        bg_panel: rgb(0xfcfcfd),
        bg_chrome: rgb(0xeceef1),
        bg_elevated: rgb(0xffffff),
        bg_control: rgb(0xffffff),
        bg_control_active: rgb(0xe4e7eb),
        bg_control_selected: rgb(0xcfd4da),
        bg_track: rgb(0xe2e5e9),
        bg_track_dim: rgb(0xe9ecef),
        bg_sidebar: rgb(0xeef0f3),
        bg_toolbar: rgb(0xf3f4f6),
        border_strong: rgb(0xb9c0c7),
        border_default: rgb(0xd3d8dd),
        border_control: rgb(0xc5cbd2),
        border_subtle: rgb(0xe3e6ea),
        border_row: rgb(0xe9ecef),
        border_row_dim: rgb(0xeef0f2),
        border_window: rgb(0xb4bac1),
        text_primary: rgb(0x121518),
        text_body: rgb(0x22272c),
        text_secondary: rgb(0x363c42),
        text_muted: rgb(0x474e56),
        text_dim: rgb(0x545b63),
        text_faint: rgb(0x6a7179),
        text_fainter: rgb(0x858b92),
        text_ghost: rgb(0x9aa0a6),
        state_disabled: rgb(0xa9aeb4),
        accent: rgb(a.accent),
        accent_tint: hex_tint(a.accent, 0.10),
        accent_text: rgb(a.text),
        on_accent: rgb(a.on),
        rate_up: rgb(0x0a6680),
        rate_up_tint: tint(10, 102, 128, 0.10),
        rate_up_text: rgb(0x0b5568),
        progress_active: rgb(0x2563eb),
        progress_complete: rgb(0x1a7f37),
        status_error: rgb(0xb42318),
        status_warn: rgb(0x805300),
        label_apps: rgb(0x6d28d9),
        label_apps_text: rgb(0x5b21b6),
        font_sans: r#""IBM Plex Sans", system-ui, sans-serif"#,
        shadow_window: shadow(0., 18., 48., 0.22),
        shadow_modal: shadow(0., 24., 60., 0.25),
        shadow_menu: shadow(0., 12., 32., 0.18),
        scheme: Scheme::BlackbirdLight,
        dark: false,
        focus: rgb(a.accent),
        warn_tint: tint(128, 83, 0, 0.10),
        apps_tint: tint(109, 40, 217, 0.10),
        error_tint: tint(180, 35, 24, 0.10),
        error_text: rgb(0x8f1d14),
        ..blackbird_dark(accent)
    }
}

/// The mkit themes' sizes: Blackbird's, with shadcn's rounder corners, in Geist.
fn mkit_sizes(dark: Palette) -> Palette {
    Palette {
        radius_chip: 4.,
        radius_control: 6.,
        radius_card: 6.,
        radius_panel: 8.,
        font_sans: r#""Geist", system-ui, sans-serif"#,
        font_native: r#""Geist", system-ui, sans-serif"#,
        font_mono: r#""Geist Mono", ui-monospace, monospace"#,
        dense: false,
        font: fonts::SANS,
        mono: fonts::MONO,
        ..dark
    }
}

/// mkit's shadcn dark (its accent is near-white), with Blackbird's status colours where
/// shadcn has none.
fn mkit_dark() -> Palette {
    Palette {
        bg_canvas: rgb(0x000000),
        bg_app: rgb(0x0a0a0a),
        bg_row_alt: rgb(0x111111),
        bg_panel: rgb(0x0a0a0a),
        bg_chrome: rgb(0x171717),
        bg_elevated: rgb(0x262626),
        bg_control: rgb(0x171717),
        bg_control_active: rgb(0x272727),
        bg_control_selected: rgb(0x404040),
        bg_track: rgb(0x262626),
        bg_track_dim: rgb(0x1c1c1c),
        bg_sidebar: rgb(0x171717),
        bg_toolbar: rgb(0x0a0a0a),
        border_strong: rgb(0x525252),
        border_default: rgb(0x404040),
        border_control: rgb(0x2e2e2e),
        border_subtle: rgb(0x2e2e2e),
        border_row: rgb(0x1c1c1c),
        border_row_dim: rgb(0x171717),
        border_window: rgb(0x404040),
        text_primary: rgb(0xfafafa),
        text_body: rgb(0xe5e5e5),
        text_secondary: rgb(0xd4d4d4),
        text_muted: rgb(0xb5b5b5),
        text_dim: rgb(0xa3a3a3),
        text_faint: rgb(0x8a8a8a),
        text_fainter: rgb(0x737373),
        text_ghost: rgb(0x5c5c5c),
        state_disabled: rgb(0x737373),
        accent: rgb(0xfafafa),
        accent_tint: tint(250, 250, 250, 0.10),
        accent_text: rgb(0xfafafa),
        on_accent: rgb(0x171717),
        progress_complete: rgb(0x4ade80),
        status_error: rgb(0xf87171),
        status_warn: rgb(0xfacc15),
        shadow_window: shadow(0., 4., 12., 0.5),
        shadow_modal: shadow(0., 4., 12., 0.5),
        shadow_menu: shadow(0., 2., 6., 0.38),
        scheme: Scheme::MkitDark,
        focus: rgb(0xa3a3a3),
        warn_tint: tint(250, 204, 21, 0.12),
        error_tint: tint(248, 113, 113, 0.14),
        error_text: rgb(0xfca5a5),
        ..mkit_sizes(blackbird_dark(Accent::Amber))
    }
}

/// Metal Light (xxplorer, 2026-11-30): shadcn light with Finder's grey metal colours. White
/// content, a cool grey sidebar, grey hairlines and a blue accent; muted text, warnings and
/// the blue a step darker than before (2026-12-09) to keep 4.5:1 on the grey bars.
fn mkit_light() -> Palette {
    Palette {
        bg_canvas: rgb(0xd9dadf),
        bg_app: rgb(0xffffff),
        bg_row_alt: rgb(0xf5f5f7),
        bg_panel: rgb(0xffffff),
        bg_chrome: rgb(0xe7e7e9),
        bg_elevated: rgb(0xf6f6f7),
        bg_control: rgb(0xffffff),
        bg_control_active: rgb(0xd5d9e0),
        bg_control_selected: rgb(0xc6c6cb),
        bg_track: rgb(0xe3e5e9),
        bg_track_dim: rgb(0xeeeff1),
        bg_sidebar: rgb(0xe3e5e9),
        bg_toolbar: rgb(0xeeeeef),
        border_strong: rgb(0x9c9ca1),
        border_default: rgb(0xc6c6cb),
        border_control: rgb(0xbcbcc1),
        border_subtle: rgb(0xd8d8dc),
        border_row: rgb(0xececee),
        border_row_dim: rgb(0xf2f2f4),
        border_window: rgb(0x9c9ca1),
        text_primary: rgb(0x1d1d1f),
        text_body: rgb(0x2a2a2d),
        text_secondary: rgb(0x3d3d42),
        text_muted: rgb(0x505055),
        text_dim: rgb(0x5a5a5f),
        text_faint: rgb(0x6b6b70),
        text_fainter: rgb(0x8e8e93),
        text_ghost: rgb(0xaeaeb2),
        state_disabled: rgb(0xa3a3a3),
        accent: rgb(0x2563c4),
        accent_tint: tint(37, 99, 196, 0.10),
        accent_text: rgb(0x1d4f9e),
        on_accent: rgb(0xffffff),
        rate_up: rgb(0x0a6680),
        rate_up_tint: tint(10, 102, 128, 0.10),
        rate_up_text: rgb(0x0b5568),
        progress_active: rgb(0x2563c4),
        progress_complete: rgb(0x15803d),
        status_error: rgb(0xdc2626),
        status_warn: rgb(0x8a5a00),
        label_apps: rgb(0x6d28d9),
        label_apps_text: rgb(0x5b21b6),
        shadow_window: shadow(0., 4., 12., 0.14),
        shadow_modal: shadow(0., 4., 12., 0.14),
        shadow_menu: shadow(0., 2., 6., 0.10),
        scheme: Scheme::MkitLight,
        dark: false,
        focus: rgb(0x2563c4),
        warn_tint: tint(138, 90, 0, 0.10),
        apps_tint: tint(109, 40, 217, 0.10),
        error_tint: tint(220, 38, 38, 0.10),
        error_text: rgb(0x991b1b),
        ..mkit_sizes(blackbird_dark(Accent::Amber))
    }
}

/// mkit's high contrast: black, white, and pure hues.
fn high_contrast() -> Palette {
    let black = rgb(0x000000);
    let white = rgb(0xffffff);
    Palette {
        bg_canvas: black,
        bg_app: black,
        bg_row_alt: black,
        bg_panel: black,
        bg_chrome: black,
        bg_elevated: black,
        bg_control: black,
        bg_control_active: black,
        bg_control_selected: rgb(0x404040),
        bg_track: rgb(0x3a3a3a),
        bg_track_dim: rgb(0x1a1a1a),
        bg_sidebar: black,
        bg_toolbar: black,
        border_strong: white,
        border_default: white,
        border_control: white,
        border_subtle: white,
        border_row: rgb(0x808080),
        border_row_dim: rgb(0x606060),
        border_window: white,
        text_primary: white,
        text_body: white,
        text_secondary: rgb(0xf0f0f0),
        text_muted: rgb(0xf0f0f0),
        text_dim: rgb(0xf0f0f0),
        text_faint: rgb(0xc0c0c0),
        text_fainter: rgb(0xc0c0c0),
        text_ghost: rgb(0xc0c0c0),
        state_disabled: rgb(0xc0c0c0),
        accent: rgb(0xffff00),
        accent_tint: tint(255, 255, 0, 0.20),
        accent_text: rgb(0xffff00),
        on_accent: black,
        rate_up: rgb(0x00ffff),
        rate_up_tint: tint(0, 255, 255, 0.20),
        rate_up_text: rgb(0x00ffff),
        progress_active: rgb(0x00ffff),
        progress_complete: rgb(0x00ff66),
        status_error: rgb(0xff5555),
        status_warn: rgb(0xffff00),
        label_apps: rgb(0xff80ff),
        label_apps_text: rgb(0xff80ff),
        shadow_window: shadow(0., 0., 0., 0.),
        shadow_modal: shadow(0., 0., 0., 0.),
        shadow_menu: shadow(0., 0., 0., 0.),
        scheme: Scheme::HighContrast,
        focus: rgb(0x00ffff),
        warn_tint: tint(255, 255, 0, 0.20),
        apps_tint: tint(255, 128, 255, 0.20),
        error_tint: tint(255, 85, 85, 0.20),
        error_text: rgb(0xff5555),
        ..mkit_sizes(blackbird_dark(Accent::Amber))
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
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    pub(crate) trait CssValue {
        fn css(self) -> String;
    }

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

    impl CssValue for f32 {
        fn css(self) -> String {
            format!("{self}px")
        }
    }

    impl CssValue for &str {
        fn css(self) -> String {
            self.to_owned()
        }
    }

    impl CssValue for ShadowToken {
        fn css(self) -> String {
            format!(
                "{} {}px {}px rgba(0,0,0,{})",
                self.x, self.y, self.blur, self.color.a
            )
        }
    }

    fn design(source: &str) -> BTreeMap<String, String> {
        source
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
            .collect()
    }

    #[test]
    fn blackbird_dark_matches_the_design_in_every_accent() {
        let red = include_str!("../../../../xxtract/design/theme/blackbird-red.css");
        let amber = include_str!("../../../../xxtract/design/theme/blackbird-amber.css");
        assert_eq!(
            Palette::new(Scheme::BlackbirdDark, Accent::Red).css_tokens(),
            design(red)
        );
        assert_eq!(
            Palette::new(Scheme::BlackbirdDark, Accent::Amber).css_tokens(),
            design(amber)
        );
        // xxbackup's indigo file adds tokens of its own and a plain Plex font stack; every
        // token the others have, it has the same, but for the accent.
        let indigo = design(include_str!(
            "../../../../xxbackup/design/theme/blackbird-indigo.css"
        ));
        for (name, value) in Palette::new(Scheme::BlackbirdDark, Accent::Indigo).css_tokens() {
            if name != "font-native" {
                assert_eq!(indigo.get(&name), Some(&value), "--{name}");
            }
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
        for scheme in [Scheme::MkitDark, Scheme::MkitLight, Scheme::HighContrast] {
            assert_eq!(
                Palette::new(scheme, Accent::Amber),
                Palette::new(scheme, Accent::Red)
            );
        }
    }

    #[test]
    fn mkit_dark_and_high_contrast_are_mkits_own() {
        let ours = Palette::new(Scheme::MkitDark, Accent::Amber).mkit();
        assert_eq!(ours.colors, mk::SHADCN_DARK.colors);
        assert_eq!(ours.radii, mk::SHADCN_DARK.radii);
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
            ("high-contrast", Choice::HighContrast),
        ] {
            assert_eq!(Choice::from_token(token), Some(choice), "{token}");
        }
        assert_eq!(Choice::from_token("solarized"), None);
        for choice in Choice::ALL {
            assert_eq!(Choice::from_token(choice.token()), Some(choice));
        }
        assert_eq!(
            Choice::System.scheme(WindowAppearance::Dark),
            Scheme::MkitDark
        );
        assert_eq!(
            Choice::System.scheme(WindowAppearance::Light),
            Scheme::MkitLight
        );
        assert_eq!(
            Choice::Blackbird.scheme(WindowAppearance::Light),
            Scheme::BlackbirdDark
        );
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
            for accent in [Accent::Amber, Accent::Red, Accent::Indigo] {
                let p = Palette::new(scheme, accent);
                let mut pairs = vec![
                    ("accent stat", p.accent, p.bg_chrome),
                    ("accent on the window", p.accent, p.bg_app),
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
