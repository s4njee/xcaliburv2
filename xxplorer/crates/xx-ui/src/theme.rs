//! Colours the UI paints with: mkit's semantic tokens plus the few the design adds
//! (`muted`, `input_border`, `subtle_border`, the folder blues). Values for the added tokens
//! come from `design/mkit-tokens.json`, which mirrors `mkit-core/src/theme.rs`.

use gpui::{App, Global, Hsla, WindowAppearance, rgb};
use mkit::core::theme::{self as mk, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeChoice {
    /// shadcn dark when the system is dark, metal light otherwise (plan §3.3).
    #[default]
    System,
    ShadcnDark,
    ShadcnLight,
    /// xxplorer's light theme: Finder's grey metal chrome around white content (2026-11-30).
    MetalLight,
    Dark,
    Light,
    HighContrast,
    /// shadcn dark around the file views, which use [`light_files`]' light grey (2026-12-01).
    DarkChrome,
    /// The Blackbird design system (2026-12-03): dark, dense, one amber accent.
    Blackbird,
}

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
    fn for_theme(high_contrast: bool) -> Self {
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
    pub fn for_theme(theme: &Theme) -> Self {
        let c = &theme.colors;
        // Tokens mkit-core's ColorTokens does not carry, per theme (design/mkit-tokens.json).
        let (muted, input_border, subtle_border, dark) = match theme.name {
            METAL_LIGHT_NAME => (0xd5d9e0, 0xbcbcc1, 0xd8d8dc, false),
            LIGHT_FILES_NAME => (0xbfc1c9, 0xa8a9b0, 0xbebfc5, false),
            n if n == mk::SHADCN_LIGHT.name => (0xf5f5f5, 0xe5e5e5, 0xe5e5e5, false),
            n if n == mk::LIGHT.name => (0xeeeff1, 0xd8dce3, 0xd8dce3, false),
            n if n == mk::DARK.name => (0x313339, 0x383a3f, 0x35383f, true),
            n if n == mk::HIGH_CONTRAST.name => (0x000000, 0xffffff, 0xffffff, true),
            // bg-control-active, border-control, border-subtle.
            BLACKBIRD_NAME => (0x1f2429, 0x2c3035, 0x1c1f23, true),
            _ => (0x272727, 0x2e2e2e, 0x2e2e2e, true),
        };
        let (folder, folder_fill) = if dark {
            (rgb(0x60a5fa), rgb(0x3b82f6))
        } else {
            (rgb(0x2563eb), rgb(0x3b82f6))
        };
        let mut palette = Self {
            background: c.background.into(),
            surface: c.surface.into(),
            elevated_surface: c.elevated_surface.into(),
            text: c.text.into(),
            text_muted: c.text_muted.into(),
            border: c.border.into(),
            accent: c.accent.into(),
            accent_text: c.accent_text.into(),
            focus: c.focus.into(),
            danger: c.danger.into(),
            warning: c.warning.into(),
            disabled: c.disabled.into(),
            muted: rgb(muted).into(),
            input_border: rgb(input_border).into(),
            subtle_border: rgb(subtle_border).into(),
            folder: folder.into(),
            folder_fill: folder_fill.into(),
            selection: c.text.into(),
            selected: rgb(muted).into(),
            selection_ring: c.border.into(),
            toolbar: (c.background.into(), c.background.into()),
            chrome: (c.surface.into(), c.surface.into()),
            chrome_edge: c.border.into(),
            unified_toolbar: false,
            dark,
            font: crate::assets::SANS,
            dense: false,
            row_alt: c.background.into(),
            console: ConsoleColors::for_theme(theme.name == mk::HIGH_CONTRAST.name),
        };
        if theme.name == LIGHT_FILES_NAME {
            // Grey headers a step below the grey content, selections in the accent colour.
            palette.toolbar = (rgb(0xcdced3).into(), rgb(0xbebfc5).into());
            palette.chrome = palette.toolbar;
            palette.chrome_edge = rgb(0x9b9ca4).into();
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
        }
        if theme.name == BLACKBIRD_NAME {
            // Blackbird's surfaces (design system tokens.json): toolbar, then the sidebar's
            // grey for the tab strip and status bars; amber marks selections.
            palette.toolbar = (rgb(0x131619).into(), rgb(0x131619).into());
            palette.chrome = (rgb(0x16191c).into(), rgb(0x16191c).into());
            palette.chrome_edge = c.border.into();
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
            // accent-tint, from accent-tint's 10% up to TorrentRow's 13% so it reads on bg-app.
            palette.selected = palette.accent.opacity(0.13);
            palette.folder = rgb(0x9aa0a7).into();
            palette.folder_fill = rgb(0x2c3035).into();
            palette.font = crate::assets::PLEX_SANS;
            palette.dense = true;
            palette.row_alt = rgb(0x121417).into();
        }
        if theme.name == METAL_LIGHT_NAME {
            // Finder's metal: brushed grey bars, and selections in the accent colour.
            palette.toolbar = (rgb(0xeeeeef).into(), rgb(0xcdcdd1).into());
            palette.chrome = (rgb(0xe7e7e9).into(), rgb(0xcfcfd3).into());
            palette.chrome_edge = rgb(0x9c9ca1).into();
            palette.unified_toolbar = true;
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

const METAL_LIGHT_NAME: &str = "xxplorer-metal-light";
const BLACKBIRD_NAME: &str = "xxplorer-blackbird";

/// The Blackbird design system (2026-12-03), from its `tokens.json`: an operator-tool dark
/// with one amber accent. The surfaces step up in lightness as they come forward (bg-app,
/// bg-sidebar, bg-elevated); `text-dim` is its muted text, the lightest grey that keeps
/// 4.5:1 on every surface. Square-ish controls (3px), cards and menus 4px, panels 6px.
pub fn blackbird() -> Theme {
    let mut theme = mk::SHADCN_DARK;
    theme.name = BLACKBIRD_NAME;
    let c = &mut theme.colors;
    c.background = rgb(0x101214);
    c.surface = rgb(0x16191c);
    c.elevated_surface = rgb(0x1a1e22);
    c.text = rgb(0xe8eaed);
    c.text_muted = rgb(0x8b9199);
    c.border = rgb(0x26292e);
    c.accent = rgb(0xf59e0b);
    c.accent_text = rgb(0x0b0c0d);
    c.focus = rgb(0xf59e0b);
    c.success = rgb(0x3fb950);
    c.warning = rgb(0xc9a86a);
    c.danger = rgb(0xe0705a);
    c.disabled = rgb(0x4b5158);
    theme.radii.small = 2.;
    theme.radii.medium = 3.;
    theme.radii.large = 6.;
    theme
}
const LIGHT_FILES_NAME: &str = "xxplorer-light-files";

/// The file views inside dark chrome (theme "dark-chrome", 2026-12-01): metal light on a light
/// grey rather than white, which glared beside the dark chrome and lost the bundled icons'
/// cream pages. Muted text is darker to keep 4.5:1 on the grey.
pub fn light_files() -> Theme {
    let mut theme = metal_light();
    theme.name = LIGHT_FILES_NAME;
    let c = &mut theme.colors;
    c.background = rgb(0xd2d3d8);
    c.surface = rgb(0xc6c7cd);
    c.elevated_surface = rgb(0xdcdce0);
    c.text_muted = rgb(0x4d4d53);
    c.border = rgb(0xa9aab2);
    theme
}

/// xxplorer's light theme (2026-11-30): mkit's shadcn light with Finder's grey metal colours.
/// White content, a cool grey sidebar, grey hairlines, and a blue accent.
pub fn metal_light() -> Theme {
    let mut theme = mk::SHADCN_LIGHT;
    theme.name = METAL_LIGHT_NAME;
    let c = &mut theme.colors;
    c.background = rgb(0xffffff);
    c.surface = rgb(0xe3e5e9);
    c.elevated_surface = rgb(0xf6f6f7);
    c.text = rgb(0x1d1d1f);
    c.text_muted = rgb(0x6b6b70);
    c.border = rgb(0xc6c6cb);
    c.accent = rgb(0x2b6cd4);
    c.accent_text = rgb(0xffffff);
    c.focus = rgb(0x2b6cd4);
    theme
}

pub fn resolve(choice: ThemeChoice, appearance: WindowAppearance) -> Theme {
    let system_dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    match choice {
        ThemeChoice::System if system_dark => mk::SHADCN_DARK,
        ThemeChoice::System => metal_light(),
        ThemeChoice::ShadcnDark => mk::SHADCN_DARK,
        ThemeChoice::ShadcnLight => mk::SHADCN_LIGHT,
        ThemeChoice::MetalLight => metal_light(),
        ThemeChoice::Dark => mk::DARK,
        ThemeChoice::Light => mk::LIGHT,
        ThemeChoice::HighContrast => mk::HIGH_CONTRAST,
        ThemeChoice::DarkChrome => mk::SHADCN_DARK,
        ThemeChoice::Blackbird => blackbird(),
    }
}

/// The theme of the file views when it differs from the rest of the window's.
pub fn resolve_content(choice: ThemeChoice) -> Option<Theme> {
    (choice == ThemeChoice::DarkChrome).then(light_files)
}

/// The palette the file views paint with: the window's, or the light one inside dark chrome.
/// `None` when it's the window's own.
struct ContentPalette(Option<Palette>);
impl Global for ContentPalette {}

/// The system's light or dark setting, as the windows last reported it.
struct SystemAppearance(WindowAppearance);
impl Global for SystemAppearance {}

/// Install both mkit's `Theme` global (components read it) and our `Palette`.
pub fn apply(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    apply_with_accent(choice, appearance, None, cx);
}

/// As [`apply`], with the desktop's accent colour (B13) mapped onto the theme's accent and
/// focus tokens and the selection marks. High contrast keeps its own colours.
pub fn apply_with_accent(
    choice: ThemeChoice,
    appearance: WindowAppearance,
    accent: Option<[u8; 3]>,
    cx: &mut App,
) {
    let mut theme = scaled(resolve(choice, appearance), crate::scale::get());
    let accent = accent.filter(|_| theme.name != mk::HIGH_CONTRAST.name);
    let palette = accented_palette(&mut theme, accent);
    let content = resolve_content(choice).map(|content| {
        let mut content = scaled(content, crate::scale::get());
        accented_palette(&mut content, accent)
    });
    DENSE.store(palette.dense, std::sync::atomic::Ordering::Relaxed);
    cx.set_global(palette);
    cx.set_global(ContentPalette(content));
    mk::set_theme(cx, theme);
}

/// Whether the theme in effect is dense (Blackbird): for layout code that has no context at
/// hand, like the UI scale in `crate::scale`.
static DENSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn dense() -> bool {
    DENSE.load(std::sync::atomic::Ordering::Relaxed)
}

/// `theme` with the desktop's accent on its accent and focus tokens, and its palette with the
/// accent on the selection marks.
fn accented_palette(theme: &mut Theme, accent: Option<[u8; 3]>) -> Palette {
    if let Some(rgb) = accent {
        let colour = rgba(rgb);
        theme.colors.accent = colour;
        theme.colors.accent_text = text_on(rgb);
        theme.colors.focus = colour;
    }
    let mut palette = Palette::for_theme(theme);
    if accent.is_some() {
        palette.selection = palette.accent;
        palette.selection_ring = palette.accent;
    }
    palette
}

/// mkit's sizes at the UI scale (B13): text, spacing and control heights, so its components
/// grow with xxplorer's own layout. Radii, borders and shadows stay as designed.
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

fn rgba([r, g, b]: [u8; 3]) -> gpui::Rgba {
    gpui::Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
}

/// WCAG relative luminance of an sRGB colour.
fn luminance(rgb: [u8; 3]) -> f32 {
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
fn text_on(background: [u8; 3]) -> gpui::Rgba {
    let l = luminance(background);
    let on_white = 1.05 / (l + 0.05);
    let on_black = (l + 0.05) / 0.05;
    if on_black >= on_white {
        rgba([0, 0, 0])
    } else {
        rgba([255, 255, 255])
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

impl From<xx_core::config::Theme> for ThemeChoice {
    fn from(theme: xx_core::config::Theme) -> Self {
        match theme {
            xx_core::config::Theme::System => ThemeChoice::System,
            xx_core::config::Theme::Light => ThemeChoice::MetalLight,
            xx_core::config::Theme::Dark => ThemeChoice::ShadcnDark,
            xx_core::config::Theme::DarkChrome => ThemeChoice::DarkChrome,
            xx_core::config::Theme::HighContrast => ThemeChoice::HighContrast,
            xx_core::config::Theme::Blackbird => ThemeChoice::Blackbird,
        }
    }
}

/// `XXPLORER_THEME=shadcn-dark|shadcn-light|metal-light|dark|light|high-contrast|dark-chrome|
/// blackbird`
/// overrides the setting.
pub fn choice_from_env() -> Option<ThemeChoice> {
    match std::env::var("XXPLORER_THEME").as_deref() {
        Ok("shadcn-dark") => Some(ThemeChoice::ShadcnDark),
        Ok("shadcn-light") => Some(ThemeChoice::ShadcnLight),
        Ok("metal-light") => Some(ThemeChoice::MetalLight),
        Ok("dark") => Some(ThemeChoice::Dark),
        Ok("light") => Some(ThemeChoice::Light),
        Ok("high-contrast") => Some(ThemeChoice::HighContrast),
        Ok("dark-chrome") => Some(ThemeChoice::DarkChrome),
        Ok("blackbird") => Some(ThemeChoice::Blackbird),
        _ => None,
    }
}

pub fn palette(cx: &App) -> Palette {
    *cx.global::<Palette>()
}

/// The palette for the file views (list, icons, columns, their headers and the preview pane).
/// The same as [`palette`] except in [`ThemeChoice::DarkChrome`].
pub fn content_palette(cx: &App) -> Palette {
    cx.try_global::<ContentPalette>()
        .and_then(|c| c.0)
        .unwrap_or_else(|| palette(cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn dark_chrome_paints_the_file_views_light(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            apply_with_accent(
                ThemeChoice::DarkChrome,
                WindowAppearance::Light,
                Some([0xe5, 0x48, 0x4d]),
                cx,
            );
            let (chrome, content) = (palette(cx), content_palette(cx));
            assert!(chrome.dark && !content.dark);
            assert_eq!(content.background, Hsla::from(rgb(0xd2d3d8)));
            // The accent reaches both, so selections match the rest of the window.
            assert_eq!(content.selection, chrome.selection);
            // Every other theme paints the file views like the rest of the window.
            apply(ThemeChoice::ShadcnDark, WindowAppearance::Light, cx);
            assert_eq!(content_palette(cx), palette(cx));
        });
    }

    #[test]
    fn light_files_text_meets_wcag_aa_on_its_grey() {
        let hex = |c: gpui::Rgba| [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
        let contrast = |a: [u8; 3], b: [u8; 3]| {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        };
        let c = light_files().colors;
        for (name, fg, bg) in [
            ("text on background", c.text, c.background),
            ("muted on background", c.text_muted, c.background),
            ("muted on surface", c.text_muted, c.surface),
        ] {
            let ratio = contrast(hex(fg), hex(bg));
            assert!(ratio >= 4.5, "{name}: {ratio:.2}:1");
        }
    }

    #[test]
    fn blackbird_text_meets_wcag_aa_on_every_surface() {
        let hex = |c: gpui::Rgba| [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
        let contrast = |a: [u8; 3], b: [u8; 3]| {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        };
        let c = blackbird().colors;
        for (name, fg, bg) in [
            ("muted on background", c.text_muted, c.background),
            ("muted on sidebar", c.text_muted, c.surface),
            ("muted on menus", c.text_muted, c.elevated_surface),
            ("accent on background", c.accent, c.background),
            ("text on the accent", c.accent_text, c.accent),
            ("danger on background", c.danger, c.background),
        ] {
            let ratio = contrast(hex(fg), hex(bg));
            assert!(ratio >= 4.5, "{name}: {ratio:.2}:1");
        }
    }

    #[gpui::test]
    fn blackbird_is_dense_amber_and_plex(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            apply_with_accent(ThemeChoice::Blackbird, WindowAppearance::Light, None, cx);
            let p = palette(cx);
            // (`dense()` is process-wide, and tests on other threads apply other themes.)
            assert!(p.dark && p.dense);
            assert_eq!(p.font, crate::assets::PLEX_SANS);
            assert_eq!(p.accent, Hsla::from(rgb(0xf59e0b)));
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
            apply(ThemeChoice::ShadcnDark, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert!(!p.dense);
            assert_eq!(p.font, crate::assets::SANS);
            assert_eq!(p.selected, p.muted);
        });
    }

    #[test]
    fn text_on_an_accent_is_the_more_readable_of_black_and_white() {
        let black = rgba([0, 0, 0]);
        let white = rgba([255, 255, 255]);
        // Breeze's blue is light enough for black text; a deep blue needs white.
        assert_eq!(text_on([61, 174, 233]), black);
        assert_eq!(text_on([30, 60, 160]), white);
        assert_eq!(text_on([255, 255, 255]), black);
        assert_eq!(text_on([0, 0, 0]), white);
    }

    #[test]
    fn mkit_sizes_follow_the_ui_scale_but_radii_do_not() {
        let base = mk::SHADCN_DARK;
        let big = scaled(base, 1.5);
        assert_eq!(big.typography.body, base.typography.body * 1.5);
        assert_eq!(big.typography.caption, base.typography.caption * 1.5);
        assert_eq!(big.spacing.large, base.spacing.large * 1.5);
        assert_eq!(big.controls.medium, base.controls.medium * 1.5);
        assert_eq!(big.radii, base.radii);
        assert_eq!(big.borders, base.borders);
        assert_eq!(scaled(base, 1.).typography, base.typography);
    }

    #[gpui::test]
    fn the_accent_maps_onto_tokens_but_not_onto_high_contrast(cx: &mut gpui::TestAppContext) {
        let red: Hsla = rgba([200, 40, 40]).into();
        cx.update(|cx| {
            apply_with_accent(
                ThemeChoice::ShadcnDark,
                WindowAppearance::Dark,
                Some([200, 40, 40]),
                cx,
            );
            let p = palette(cx);
            assert_eq!(
                (p.accent, p.focus, p.selection, p.selection_ring),
                (red, red, red, red)
            );
            assert_eq!(cx.global::<Theme>().colors.accent, rgba([200, 40, 40]));

            apply_with_accent(
                ThemeChoice::HighContrast,
                WindowAppearance::Dark,
                Some([200, 40, 40]),
                cx,
            );
            let p = palette(cx);
            let hc = mk::HIGH_CONTRAST.colors;
            assert_eq!(p.accent, hc.accent.into());
            assert_eq!(p.focus, hc.focus.into());
            assert_eq!(p.selection, p.text, "the theme's own selection bar");

            apply(ThemeChoice::ShadcnLight, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert_eq!((p.selection, p.selection_ring), (p.text, p.border));
        });
    }
}
