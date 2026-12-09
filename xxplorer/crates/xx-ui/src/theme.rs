//! xxplorer's colours: the Blackbird kit's palette (BLACKBIRD), seen the way xxplorer's views
//! paint — mkit's semantic names plus the few the design adds (`muted`, `input_border`,
//! `subtle_border`, the folder blues, the metal bars). The values live in the kit; this module
//! picks among them per theme.

use blackbird::theme::{self as kit, Accent, Scheme};
use gpui::{App, Global, Hsla, WindowAppearance, rgb};

/// The theme setting: System (mkit dark or Metal Light, following the desktop), Blackbird
/// dark or light, mkit dark (Dark), Metal Light (Light), or high contrast.
pub use blackbird::Choice as ThemeChoice;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub background: Hsla,
    pub surface: Hsla,
    pub elevated_surface: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub focus: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub disabled: Hsla,
    /// Hover and active-row fill (shadcn "accent").
    pub muted: Hsla,
    pub input_border: Hsla,
    pub subtle_border: Hsla,
    /// Folder glyph stroke / list icon.
    pub folder: Hsla,
    /// Folder glyph fill in the icon view.
    pub folder_fill: Hsla,
    /// The bar beside a selected or active row: the text colour, or the desktop's accent (B13).
    pub selection: Hsla,
    /// A selected or active row's fill: `muted` in most themes, an accent tint in Blackbird.
    pub selected: Hsla,
    /// The outline of a selected icon tile: the border colour, or the desktop's accent.
    pub selection_ring: Hsla,
    /// The header bar, top to bottom: the window's background in most themes, a grey metal
    /// gradient in metal light.
    pub toolbar: (Hsla, Hsla),
    /// The tab strip and the active pane's status bar, top to bottom: the surface colour in
    /// most themes, a gradient in metal light.
    pub chrome: (Hsla, Hsla),
    /// The hairline under the header bar.
    pub chrome_edge: Hsla,
    /// The sidebar's top bar joins the header bar, so the toolbar runs the window's width
    /// (metal light, as Finder's does).
    pub unified_toolbar: bool,
    pub dark: bool,
    /// The UI font: Geist, or IBM Plex Sans in Blackbird.
    pub font: &'static str,
    /// Blackbird's density: shorter rows, uppercase column headers, striped rows, square tabs.
    pub dense: bool,
    /// The fill of every other row in list views when `dense`.
    pub row_alt: Hsla,
    /// The Extract dialog's console (plan-extract §4.2; `console-*` in
    /// `design/mkit-tokens.json`): near-black in every theme.
    pub console: ConsoleColors,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConsoleColors {
    pub background: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub error: Hsla,
}

impl ConsoleColors {
    fn new(high_contrast: bool) -> Self {
        let c =
            |normal: u32, hc: u32| -> Hsla { rgb(if high_contrast { hc } else { normal }).into() };
        Self {
            background: c(0x0b0b0c, 0x000000),
            text: c(0xe4e4e7, 0xffffff),
            muted: c(0x8b8b93, 0xd4d4d4),
            ok: c(0x4ade80, 0x5cff8a),
            warn: c(0xfacc15, 0xffe14d),
            error: c(0xf87171, 0xff7070),
        }
    }
}

impl Global for Palette {}

impl Palette {
    /// The kit's `tokens` as xxplorer paints them. `desktop_accent`: the accent is the
    /// desktop's or the user's, so it marks selections in every theme.
    pub fn from_tokens(t: &kit::Palette, desktop_accent: bool) -> Self {
        let h = |c: gpui::Rgba| Hsla::from(c);
        let (folder, folder_fill) = if t.dark {
            (rgb(0x60a5fa), rgb(0x3b82f6))
        } else {
            (rgb(0x2563eb), rgb(0x3b82f6))
        };
        let mut palette = Self {
            background: h(t.bg_app),
            surface: h(t.bg_sidebar),
            elevated_surface: h(t.bg_elevated),
            text: h(t.text_primary),
            text_muted: h(t.text_dim),
            border: h(t.border_default),
            accent: h(t.accent),
            accent_text: h(t.on_accent),
            focus: h(t.focus),
            danger: h(t.status_error),
            warning: h(t.status_warn),
            disabled: h(t.state_disabled),
            muted: h(t.bg_control_active),
            input_border: h(t.border_control),
            subtle_border: h(t.border_subtle),
            folder: folder.into(),
            folder_fill: folder_fill.into(),
            selection: h(t.text_primary),
            selected: h(t.bg_control_active),
            selection_ring: h(t.border_default),
            toolbar: (h(t.bg_app), h(t.bg_app)),
            chrome: (h(t.bg_sidebar), h(t.bg_sidebar)),
            chrome_edge: h(t.border_default),
            unified_toolbar: false,
            dark: t.dark,
            font: t.font,
            dense: t.dense,
            row_alt: h(t.bg_app),
            console: ConsoleColors::new(t.scheme == Scheme::HighContrast),
        };
        if t.dense {
            // Blackbird: the toolbar's surface, then the sidebar's for the tab strip and
            // status bars; the accent marks selections, its tint fills them (from
            // accent-tint's 10 % up to TorrentRow's 13 %, so it reads on bg-app).
            palette.toolbar = (h(t.bg_toolbar), h(t.bg_toolbar));
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
            palette.selected = palette.accent.opacity(0.13);
            palette.folder = h(t.text_muted);
            palette.folder_fill = h(t.border_control);
            palette.row_alt = h(t.bg_row_alt);
        }
        if t.scheme == Scheme::MkitLight {
            // Finder's metal: brushed grey bars, and selections in the accent colour.
            palette.toolbar = (rgb(0xeeeeef).into(), rgb(0xcdcdd1).into());
            palette.chrome = (rgb(0xe7e7e9).into(), rgb(0xcfcfd3).into());
            palette.chrome_edge = rgb(0x9c9ca1).into();
            palette.unified_toolbar = true;
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
        }
        if desktop_accent {
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
        }
        palette
    }

    /// The header bar's fill.
    pub fn toolbar_fill(&self) -> gpui::Background {
        gradient(self.toolbar)
    }

    /// The tab strip's and active status bar's fill.
    pub fn chrome_fill(&self) -> gpui::Background {
        gradient(self.chrome)
    }
}

fn gradient((top, bottom): (Hsla, Hsla)) -> gpui::Background {
    if top == bottom {
        return top.into();
    }
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(top, 0.),
        gpui::linear_color_stop(bottom, 1.),
    )
}

/// The kit's palette for `choice` with xxplorer's amber, or the desktop's accent (B13) if
/// given; high contrast keeps its own colours.
fn tokens(
    choice: ThemeChoice,
    appearance: WindowAppearance,
    accent: Option<[u8; 3]>,
) -> (kit::Palette, bool) {
    let scheme = choice.scheme(appearance);
    let tokens = kit::Palette::new(scheme, Accent::Amber);
    match accent.filter(|_| scheme != Scheme::HighContrast) {
        Some(rgb) => (tokens.with_accent(rgb), true),
        None => (tokens, false),
    }
}

/// The palette `choice` paints with, with the theme's own accent.
pub fn palette_for(choice: ThemeChoice, appearance: WindowAppearance) -> Palette {
    let (t, desktop) = tokens(choice, appearance, None);
    Palette::from_tokens(&t, desktop)
}

/// The system's light or dark setting, as the windows last reported it.
struct SystemAppearance(WindowAppearance);
impl Global for SystemAppearance {}

/// Install the kit's palette and mkit's `Theme` (components read them) and our `Palette`.
pub fn apply(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    apply_with_accent(choice, appearance, None, cx);
}

/// As [`apply`], with the desktop's accent colour (B13) on the theme's accent and focus and
/// the selection marks. High contrast keeps its own colours.
pub fn apply_with_accent(
    choice: ThemeChoice,
    appearance: WindowAppearance,
    accent: Option<[u8; 3]>,
    cx: &mut App,
) {
    let (t, desktop) = tokens(choice, appearance, accent);
    kit::apply(t, cx);
    cx.set_global(Palette::from_tokens(&t, desktop));
}

/// Whether the theme in effect is dense (Blackbird): for layout code that has no context at
/// hand, like the row height.
pub fn dense() -> bool {
    kit::dense()
}

/// The window edge xxplorer draws round its windows: a hairline in `border`, 10 px corners and
/// a soft shadow.
pub fn frame(border: Hsla) -> blackbird::csd::Frame {
    blackbird::csd::Frame {
        border,
        radius: gpui::px(10.),
        shadow: gpui::BoxShadow {
            color: Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: 0.4,
            },
            offset: gpui::point(gpui::px(0.), gpui::px(0.)),
            blur_radius: blackbird::csd::SHADOW / 2.,
            spread_radius: gpui::px(0.),
            inset: false,
        },
    }
}

/// Re-resolve the theme from the current setting (B27) and the system appearance, and
/// repaint every window.
pub fn refresh(cx: &mut App) {
    let appearance = cx
        .try_global::<SystemAppearance>()
        .map_or(WindowAppearance::Dark, |a| a.0);
    crate::scale::set(crate::settings::scale(cx));
    let accent = crate::settings::accent(cx);
    apply_with_accent(crate::settings::theme_choice(cx), appearance, accent, cx);
    cx.refresh_windows();
}

/// A window learned (or saw a change in) the system appearance.
pub fn system_appearance(appearance: WindowAppearance, cx: &mut App) {
    cx.set_global(SystemAppearance(appearance));
    refresh(cx);
}

/// The setting as the kit's choice.
pub fn choice_of(theme: xx_core::config::Theme) -> ThemeChoice {
    use xx_core::config::Theme;
    match theme {
        Theme::System => ThemeChoice::System,
        Theme::Blackbird => ThemeChoice::Blackbird,
        Theme::BlackbirdLight => ThemeChoice::BlackbirdLight,
        Theme::Dark => ThemeChoice::Dark,
        Theme::Light => ThemeChoice::Light,
        Theme::HighContrast => ThemeChoice::HighContrast,
    }
}

/// `XXPLORER_THEME` (a theme setting's value, or one of the names before BLACKBIRD such as
/// `shadcn-dark` or `metal-light`) overrides the setting.
pub fn choice_from_env() -> Option<ThemeChoice> {
    ThemeChoice::from_token(&std::env::var("XXPLORER_THEME").ok()?)
}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn blackbird_is_dense_amber_and_plex(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for (choice, dark) in [
                (ThemeChoice::Blackbird, true),
                (ThemeChoice::BlackbirdLight, false),
            ] {
                apply_with_accent(choice, WindowAppearance::Light, None, cx);
                let p = palette(cx);
                let t = *cx.global::<kit::Palette>();
                assert!(p.dense && p.dark == dark, "{choice:?}");
                assert_eq!(p.font, crate::assets::PLEX_SANS);
                assert_eq!(p.accent, Hsla::from(t.accent));
                assert_eq!((p.selection, p.selection_ring), (p.accent, p.accent));
                assert_eq!(
                    p.selected,
                    p.accent.opacity(0.13),
                    "an amber tint, not grey"
                );
                assert_eq!(
                    p.chrome.0, p.surface,
                    "tab strip and status bars match the sidebar"
                );
            }
            assert_eq!(palette(cx).accent, Hsla::from(rgb(0x9a4a06)), "light amber");
            apply(ThemeChoice::Dark, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert!(!p.dense);
            assert_eq!(p.font, crate::assets::SANS);
            assert_eq!(p.selected, p.muted);
        });
    }

    #[gpui::test]
    fn system_is_mkit_dark_or_metal_light(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            apply(ThemeChoice::System, WindowAppearance::Dark, cx);
            assert_eq!(cx.global::<mkit::core::theme::Theme>().name, "mkit-dark");
            assert!(palette(cx).dark);
            apply(ThemeChoice::System, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert!(!p.dark && p.unified_toolbar, "Metal Light's grey bars");
            assert_eq!(p.background, Hsla::from(rgb(0xffffff)));
        });
    }

    #[gpui::test]
    fn the_accent_maps_onto_tokens_but_not_onto_high_contrast(cx: &mut gpui::TestAppContext) {
        let red: Hsla = rgb(0xc82828).into();
        cx.update(|cx| {
            apply_with_accent(
                ThemeChoice::Dark,
                WindowAppearance::Dark,
                Some([200, 40, 40]),
                cx,
            );
            let p = palette(cx);
            assert_eq!(
                (p.accent, p.focus, p.selection, p.selection_ring),
                (red, red, red, red)
            );
            assert_eq!(
                cx.global::<mkit::core::theme::Theme>().colors.accent,
                rgb(0xc82828)
            );

            apply_with_accent(
                ThemeChoice::HighContrast,
                WindowAppearance::Dark,
                Some([200, 40, 40]),
                cx,
            );
            let p = palette(cx);
            let hc = mkit::core::theme::HIGH_CONTRAST.colors;
            assert_eq!(p.accent, hc.accent.into());
            assert_eq!(p.focus, hc.focus.into());
            assert_eq!(p.selection, p.text, "the theme's own selection bar");

            apply(ThemeChoice::Dark, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert_eq!((p.selection, p.selection_ring), (p.text, p.border));
        });
    }
}
