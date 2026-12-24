//! Resolve Windows desktop preferences into the existing xxplorer and mkit design tokens.

use blackbird::theme::{Accent, Palette, Scheme};
use gpui::{
    App, IntoElement, RenderOnce, Rgba, Window, WindowAppearance, div, prelude::*, px, rgb,
};
use mkit::core::theme::{HIGH_CONTRAST, Theme, set_theme};
use xx_winapi::ui_preferences::{Appearance, ContrastColors, UiPreferences};

pub(super) fn install(cx: &mut App) {
    // GPUI's Windows platform initializes OLE on this thread before running the app.
    let (changes, pending) = async_channel::bounded(1);
    // Coalesce bursts and re-read the latest OS value on the GPUI foreground thread.
    let settings = UiPreferences::watch(move || {
        let _ = changes.try_send(());
    });
    let mut theme = with_appearance(settings.appearance(), cx.window_appearance());
    set_theme(cx, theme);
    cx.spawn(async move |cx| {
        while pending.recv().await.is_ok() {
            let appearance = settings.appearance();
            cx.update(|cx| {
                let next = with_appearance(appearance, cx.window_appearance());
                if next != theme {
                    set_theme(cx, next);
                    theme = next;
                }
            });
        }
    })
    .detach();
}

fn color([r, g, b]: [u8; 3]) -> Rgba {
    rgb(u32::from_be_bytes([0, r, g, b]))
}

fn palette(appearance: WindowAppearance) -> Palette {
    let scheme = if blackbird::theme::is_dark(appearance) {
        Scheme::BlackbirdDark
    } else {
        Scheme::BlackbirdLight
    };
    Palette::new(scheme, Accent::Amber)
}

fn with_appearance(settings: Appearance, fallback: WindowAppearance) -> Theme {
    let base = if let Some(contrast) = settings.contrast {
        with_contrast(contrast)
    } else {
        let appearance = match settings.dark {
            Some(true) => WindowAppearance::Dark,
            Some(false) => WindowAppearance::Light,
            None => fallback,
        };
        let mut palette = palette(appearance);
        if let Some(accent) = settings.accent {
            palette = palette.with_accent(accent);
        }
        palette.mkit()
    };
    with_factor(base, settings.text_scale)
}

fn with_contrast(settings: ContrastColors) -> Theme {
    let mut theme = HIGH_CONTRAST;
    let c = &mut theme.colors;
    c.background = color(settings.window);
    c.surface = c.background;
    c.elevated_surface = c.background;
    c.text = color(settings.text);
    c.text_muted = c.text;
    c.border = c.text;
    c.accent = color(settings.highlight);
    c.accent_text = color(settings.highlight_text);
    c.focus = color(settings.link);
    // mkit destructive buttons pair this fill with accent_text in high contrast.
    // Status and error labels keep WindowText against Window instead.
    c.danger = c.accent;
    c.warning = c.text;
    c.success = c.text;
    c.disabled = color(settings.disabled);
    theme
}

pub(super) fn is_contrast(theme: &Theme) -> bool {
    theme.name == HIGH_CONTRAST.name
}

/// Dialog content is built by a context-free closure. Resolve these tokens at
/// render time so a dialog that's already open follows the desktop too.
#[derive(IntoElement)]
pub(super) struct Hint(pub String, pub bool);

impl RenderOnce for Hint {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        div()
            .text_color(theme.colors.text_muted)
            .when(self.1, |hint| hint.text_size(px(theme.typography.caption)))
            .child(self.0)
    }
}

/// Match the Linux selection marker in normal themes. In contrast mode use
/// the paired Windows Highlight/HighlightText colors for the entire selection.
pub(super) struct RowColors {
    pub surface: Rgba,
    pub hover: Rgba,
    pub marker: Rgba,
    pub hover_marker: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
}

impl RowColors {
    pub fn new(theme: &Theme, selected: bool) -> Self {
        let c = theme.colors;
        let contrast = is_contrast(theme);
        let surface = match (selected, contrast) {
            (true, true) => c.accent,
            (true, false) => c.elevated_surface,
            (false, _) => c.background.opacity(0.),
        };
        let marker = if selected {
            c.accent
        } else {
            c.background.opacity(0.)
        };
        let highlighted = selected && contrast;
        Self {
            surface,
            hover: if contrast {
                surface
            } else {
                c.elevated_surface
            },
            marker,
            hover_marker: if contrast { c.accent } else { marker },
            text: if highlighted { c.accent_text } else { c.text },
            muted: if highlighted {
                c.accent_text
            } else {
                c.text_muted
            },
        }
    }
}

fn with_factor(mut theme: Theme, factor: f64) -> Theme {
    let factor = if factor.is_finite() {
        factor.clamp(1., 2.25) as f32
    } else {
        1.
    };
    // Keep the original control padding and make room for the larger line box.
    // This is not page zoom: gaps, borders, icons and window dimensions do not grow.
    let extra_line_height = (theme.typography.body * (factor - 1.) * 1.5).ceil();
    let typography = &mut theme.typography;
    typography.caption *= factor;
    typography.body *= factor;
    typography.body_emphasis *= factor;
    typography.heading_small *= factor;
    typography.heading *= factor;
    typography.heading_large *= factor;
    theme.controls.xsmall += extra_line_height;
    theme.controls.small += extra_line_height;
    theme.controls.medium += extra_line_height;
    theme.controls.large += extra_line_height;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_scale_is_independent_of_display_geometry() {
        let base = mkit::core::theme::SHADCN_DARK;
        assert_eq!(with_factor(base, 1.), base);
        assert_eq!(with_factor(base, f64::NAN), base);
        let bigger = with_factor(base, 2.25);
        assert_eq!(with_factor(base, 3.), bigger);
        assert_eq!(bigger.typography.body, 31.5);
        assert_eq!(bigger.typography.caption, 27.);
        assert_eq!(bigger.controls.small, 59.);
        assert_eq!(bigger.spacing, base.spacing);
        assert_eq!(bigger.borders, base.borders);
        assert_eq!(bigger.radii, base.radii);
    }

    #[test]
    fn normal_mode_uses_design_palette_with_accessible_accent_text() {
        let mut settings = Appearance {
            dark: Some(false),
            accent: Some([232, 230, 228]),
            contrast: None,
            text_scale: 1.5,
        };
        let light = with_appearance(settings, WindowAppearance::Dark);
        assert_eq!(
            light.colors.background,
            palette(WindowAppearance::Light).mkit().colors.background
        );
        assert_eq!(light.colors.accent, color([232, 230, 228]));
        assert_eq!(light.colors.accent_text, color([0; 3]));
        settings.dark = Some(true);
        settings.accent = Some([40, 12, 48]);
        let dark = with_appearance(settings, WindowAppearance::Light);
        assert_eq!(
            dark.colors.background,
            palette(WindowAppearance::Dark).mkit().colors.background
        );
        assert_eq!(dark.colors.accent_text, color([255; 3]));
        assert_eq!(dark.typography.body, light.typography.body);
    }

    #[test]
    fn contrast_ignores_the_personalization_accent_and_keeps_os_color_pairs() {
        let contrast = ContrastColors {
            window: [236, 236, 255],
            text: [9, 9, 20],
            highlight: [75, 41, 2],
            highlight_text: [255, 247, 225],
            link: [25, 40, 88],
            disabled: [60, 65, 83],
        };
        let theme = with_appearance(
            Appearance {
                dark: Some(true),
                accent: Some([0, 0, 255]),
                contrast: Some(contrast),
                text_scale: 1.,
            },
            WindowAppearance::Dark,
        );
        assert!(is_contrast(&theme));
        assert_eq!(theme.colors.background, color(contrast.window));
        assert_eq!(theme.colors.focus, color(contrast.link));
        let row = RowColors::new(&theme, true);
        assert_eq!(row.surface, color(contrast.highlight));
        assert_eq!(row.hover, row.surface);
        assert_eq!(row.text, color(contrast.highlight_text));
        assert_eq!(row.muted, row.text);
    }
}
