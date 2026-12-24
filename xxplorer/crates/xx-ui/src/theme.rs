//! xxplorer's colours: the Blackbird kit's palette (BLACKBIRD), seen the way xxplorer's views
//! paint — mkit's semantic names plus the few the design adds (`muted`, `input_border`,
//! `subtle_border`, the folder blues, the metal bars). The values live in the kit; this module
//! picks among them per theme.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};

use blackbird::theme::{self as kit, Accent, Scheme};
use gpui::{App, Global, Hsla, Rgba, WindowAppearance, rgb};
use xx_core::config::BackgroundTint;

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
    /// Done, added: mkit's `success`.
    pub success: Hsla,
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
    /// The UI font: Geist, IBM Plex Sans in Blackbird, or Inter in Dark.
    pub font: &'static str,
    /// The UI text and line size: 13/20 in Dark, 14/20 elsewhere.
    pub text_size: (f32, f32),
    /// Dark's shape, OpenCode's (2026-12-14): the window behind everything, the content in a
    /// rounded panel on it, selections as rounded grey fills with no bar, and quieter names.
    pub panels: bool,
    /// What the window paints behind its sidebar and panel.
    pub window: Hsla,
    /// A bar or side pane that is part of the content: `surface`, or the panel itself in Dark.
    pub pane: Hsla,
    /// Text a step quieter than `text_muted`: section labels and list details.
    pub text_faint: Hsla,
    /// An item's name in a list that isn't selected, and its icon.
    pub name: Hsla,
    pub icon: Hsla,
    /// Accent-coloured text that can be clicked.
    pub link: Hsla,
    /// Under the pointer: buttons and sidebar rows, then list rows.
    pub hover: Hsla,
    pub row_hover: Hsla,
    /// The corners of a selected row: square, or 6 px in Dark.
    pub row_radius: f32,
    /// Square corners everywhere (Settings › Appearance › Corners, 2026-12-14): see
    /// [`Palette::corner`].
    pub sharp: bool,
    /// Blackbird's density: shorter rows, uppercase column headers, striped rows, square tabs.
    pub dense: bool,
    /// The fill of every other row in list views when `dense` or `mac`.
    pub row_alt: Hsla,
    /// The macOS themes' shape, Finder's on Tahoe (2026-12-16): the sidebar a rounded card
    /// inside the window, the content straight on the window, toolbar buttons in capsules,
    /// striped rounded rows, and selected items filled with the selection blue, in white.
    pub mac: bool,
    /// A toolbar capsule's fill and hairline, and a pressed segment inside one.
    pub capsule: Hsla,
    pub capsule_edge: Hsla,
    pub capsule_on: Hsla,
    /// A selected item in the list and column views: its fill, and its name's and details'
    /// colours when they change (white on the selection blue in macOS); `selected` elsewhere.
    pub item_selected: Hsla,
    pub item_selected_text: Option<Hsla>,
    pub item_selected_detail: Option<Hsla>,
    /// The sidebar's icons when not selected: `text_muted`, or the accent in macOS.
    pub place_icon: Hsla,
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

/// `top`, which may be see-through, laid over `under`.
fn laid(top: Hsla, under: Rgba) -> Rgba {
    let top = Rgba::from(top);
    let mix = |a: f32, b: f32| a * top.a + b * (1. - top.a);
    Rgba {
        r: mix(top.r, under.r),
        g: mix(top.g, under.g),
        b: mix(top.b, under.b),
        a: 1.,
    }
}

/// WCAG's contrast ratio of `top` on `under`.
fn contrast(top: Hsla, under: Rgba) -> f32 {
    let light = |c: Rgba| {
        let part = |v: f32| match v {
            v if v <= 0.040_45 => v / 12.92,
            v => ((v + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
    };
    let (a, b) = (light(laid(top, under)), light(under));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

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
            success: h(t.progress_complete),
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
            text_size: (14., 20.),
            panels: t.scheme == Scheme::MkitDark,
            window: h(t.bg_app),
            pane: h(t.bg_sidebar),
            text_faint: h(t.text_dim),
            name: h(t.text_primary),
            icon: h(t.text_dim),
            link: h(t.accent),
            hover: h(t.bg_control_active),
            row_hover: h(t.bg_control_active).opacity(0.5),
            row_radius: 0.,
            sharp: false,
            dense: t.dense,
            row_alt: h(t.bg_app),
            mac: t.scheme.is_mac(),
            capsule: h(t.bg_control_active),
            capsule_edge: gpui::transparent_black(),
            capsule_on: h(t.bg_app),
            item_selected: h(t.bg_control_active),
            item_selected_text: None,
            item_selected_detail: None,
            place_icon: h(t.text_dim),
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
        if palette.mac {
            // Over the window: white in dark, black in light, at the board's strengths.
            let over = |dark: f32, light: f32| {
                if t.dark {
                    Hsla::from(rgb(0xffffff)).opacity(dark)
                } else {
                    Hsla::from(rgb(0x000000)).opacity(light)
                }
            };
            palette.text_size = (13., 18.);
            palette.window = h(t.bg_app);
            palette.pane = h(t.bg_app);
            palette.toolbar = (h(t.bg_app), h(t.bg_app));
            palette.chrome = (h(t.bg_app), h(t.bg_app));
            palette.chrome_edge = h(t.border_subtle);
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
            palette.muted = over(0.10, 0.07);
            palette.selected = over(0.12, 0.08);
            palette.hover = over(0.07, 0.05);
            palette.row_hover = over(0.04, 0.03);
            palette.row_radius = 6.;
            palette.row_alt = over(0.035, 0.035);
            palette.capsule = over(0.07, 0.06);
            palette.capsule_edge = over(0.12, 0.08);
            palette.capsule_on = if t.dark {
                over(0.16, 0.)
            } else {
                rgb(0xffffff).into()
            };
            palette.item_selected = palette.accent;
            palette.item_selected_text = Some(h(t.on_accent));
            palette.item_selected_detail = Some(h(t.on_accent).opacity(0.92));
            palette.place_icon = h(t.focus);
            palette.text_faint = h(t.text_dim);
            palette.name = h(t.text_body);
            palette.icon = h(t.text_dim);
            palette.link = h(t.accent_text);
            if t.dark {
                palette.folder = rgb(0x4a9ff0).into();
                palette.folder_fill = rgb(0x3b8ee6).into();
            }
        } else {
            palette.item_selected = palette.selected;
        }
        if desktop_accent {
            palette.selection = palette.accent;
            palette.selection_ring = palette.accent;
            if palette.mac {
                palette.place_icon = palette.accent;
            }
        }
        if palette.panels {
            // OpenCode lays white over what is beneath: 6 % under the pointer, 10 % selected.
            let over = |alpha: f32| Hsla::from(rgb(0xffffff)).opacity(alpha);
            palette.text_size = (13., 20.);
            palette.window = h(t.bg_canvas);
            palette.pane = palette.background;
            palette.surface = h(t.bg_control);
            palette.chrome = (palette.background, palette.background);
            palette.muted = over(0.10);
            palette.selected = over(0.10);
            palette.hover = over(0.06);
            palette.row_hover = over(0.06);
            palette.row_radius = 6.;
            palette.selection_ring = gpui::transparent_black();
            palette.text_faint = h(t.text_faint);
            palette.name = palette.text_muted;
            palette.icon = palette.text_faint;
            palette.link = h(t.accent_text);
            palette.folder = palette.text_muted;
            palette.folder_fill = h(t.text_ghost);
            palette.item_selected = palette.selected;
        }
        let high = t.scheme == Scheme::HighContrast;
        if high {
            // The kit's fills are black on black here: a selected row, the view switcher's
            // pressed button and what is under the pointer need one that shows.
            let fill = h(t.bg_control_selected);
            palette.muted = fill;
            palette.selected = fill;
            palette.item_selected = fill;
            palette.capsule = fill;
            palette.hover = fill;
            palette.row_hover = fill.opacity(0.6);
        }
        if high || !t.dark {
            palette.make_readable(high);
        }
        palette
    }

    /// What text and icons are painted on, first the content.
    fn backs(&self) -> Vec<(&'static str, Rgba)> {
        let window = Rgba::from(self.window);
        let content = laid(self.background, window);
        let surface = laid(self.surface, window);
        vec![
            ("content", content),
            ("window", window),
            ("surface", surface),
            ("pane", laid(self.pane, window)),
            ("elevated", laid(self.elevated_surface, window)),
            ("other rows", laid(self.row_alt, content)),
            ("row under the pointer", laid(self.row_hover, content)),
            ("hover", laid(self.hover, window)),
            ("selected", laid(self.selected, content)),
            ("selected place", laid(self.selected, surface)),
            ("toolbar", laid(self.toolbar.0, window)),
            ("toolbar's foot", laid(self.toolbar.1, window)),
            ("chrome", laid(self.chrome.0, window)),
            ("chrome's foot", laid(self.chrome.1, window)),
        ]
    }

    /// Darken (or lighten, on black) the colours that would be too faint somewhere, only as far
    /// as it takes (PLAN-CONTRAST): text to 4.5:1 and marks to 3:1, or 7:1 and 4.5:1 in high
    /// contrast. An accent from the desktop is held to it too.
    fn make_readable(&mut self, high: bool) {
        let backs = self.backs();
        let step = if self.dark { 0.005 } else { -0.005 };
        let reach = |colour: &mut Hsla, want: f32| {
            let faint = |c: Hsla| backs.iter().any(|(_, back)| contrast(c, *back) < want);
            while faint(*colour) && (0. ..=1.).contains(&(colour.l + step)) {
                colour.l += step;
            }
        };
        let places_are_muted = self.place_icon == self.text_muted;
        let (text, mark) = if high { (7., 4.5) } else { (4.5, 3.) };
        for colour in [
            &mut self.text_muted,
            &mut self.text_faint,
            &mut self.name,
            &mut self.link,
            &mut self.danger,
            &mut self.warning,
        ] {
            reach(colour, text);
        }
        for colour in [
            &mut self.icon,
            &mut self.folder,
            &mut self.place_icon,
            &mut self.success,
            &mut self.focus,
        ] {
            reach(colour, mark);
        }
        if places_are_muted {
            self.place_icon = self.text_muted;
        }
    }

    /// The 16 colours programs in the terminal use, in the order ANSI has them: the theme's own
    /// where it has one, the rest as strong as those. Each reads on the background, but for the
    /// black and white that stand for it.
    pub fn terminal(&self) -> [Hsla; 16] {
        let back = Rgba::from(self.background);
        let reads = |mut colour: Hsla| {
            let step = if self.dark { 0.005 } else { -0.005 };
            while contrast(colour, back) < 4.5 && (0. ..=1.).contains(&(colour.l + step)) {
                colour.l += step;
            }
            colour
        };
        let hue = |degrees: f32| Hsla {
            h: degrees / 360.,
            s: self.danger.s.clamp(0.45, 0.8),
            ..self.danger
        };
        let (red, green, yellow) = (self.danger, self.success, self.warning);
        let plain = [red, green, yellow, hue(215.), hue(300.), hue(185.)].map(reads);
        let bright = plain.map(|mut colour| {
            colour.l += if self.dark { 0.1 } else { -0.08 };
            colour.l = colour.l.clamp(0., 1.);
            colour
        });
        let (black, white) = if self.dark {
            (self.muted, self.text)
        } else {
            (self.text, self.muted)
        };
        let [r, g, y, b, m, c] = plain;
        let [lr, lg, ly, lb, lm, lc] = bright;
        let grey = reads(self.text_muted);
        [
            black, r, g, y, b, m, c, white, grey, lr, lg, ly, lb, lm, lc, self.text,
        ]
    }

    /// A corner of `radius` px at the UI scale, or none when corners are sharp. Circles (dots,
    /// switch knobs, the window buttons) keep `rounded_full`.
    pub fn corner(&self, radius: f32) -> gpui::Pixels {
        crate::scale::px(if self.sharp { 0. } else { radius })
    }

    /// The same palette with square corners: rows, and through [`Palette::corner`] the rest.
    pub fn squared(mut self) -> Self {
        self.sharp = true;
        self.row_radius = 0.;
        self
    }

    /// The bar beside a selected row, for `.shadow()`; Dark and macOS have none.
    pub fn bar(&self) -> Vec<gpui::BoxShadow> {
        if self.panels || self.mac {
            return Vec::new();
        }
        vec![blackbird::widgets::inset_bar(self.selection)]
    }

    /// The weight of the window's own titles: OpenCode's medium in Dark.
    pub fn title_weight(&self) -> gpui::FontWeight {
        if self.panels {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::SEMIBOLD
        }
    }

    /// The weight of a selected item's name.
    pub fn selected_weight(&self) -> gpui::FontWeight {
        if self.panels || self.mac {
            gpui::FontWeight::NORMAL
        } else {
            gpui::FontWeight::MEDIUM
        }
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
    sharp: bool,
    tint: BackgroundTint,
) -> (kit::Palette, bool) {
    let scheme = choice.scheme(appearance);
    let mut tokens = kit::Palette::new(scheme, Accent::Amber);
    tint_backgrounds(&mut tokens, tint);
    if sharp {
        // Pills stay pills: `radius_full` makes dots and switches round, not boxes.
        for radius in [
            &mut tokens.radius_chip,
            &mut tokens.radius_control,
            &mut tokens.radius_card,
            &mut tokens.radius_panel,
            &mut tokens.radius_native,
            &mut tokens.radius_native_window,
        ] {
            *radius = 0.;
        }
    }
    match accent.filter(|_| scheme != Scheme::HighContrast) {
        Some(rgb) => (tokens.with_accent(rgb), true),
        None => (tokens, false),
    }
}

/// How dark a chosen background goes: this share of the theme's own brightness, so Blackbird's
/// #101214 becomes about #080808. Borders keep theirs, so panes still stand apart.
const TINT_DEPTH: f32 = 0.45;
/// How far a tint leans toward its hue: the leading channel at most this share above grey...
const TINT_SHARE: f32 = 0.25;
/// ...and never more than 2 levels of 255, so it is barely there even on a border.
const TINT_MOST: f32 = 2. / 255.;

/// `colour` at `depth` of its brightness, as plain grey (`hue` None) or leaned toward `hue`
/// degrees by a hair.
fn tinted(colour: gpui::Rgba, hue: Option<f32>, depth: f32) -> gpui::Rgba {
    let grey = (colour.r + colour.g + colour.b) / 3. * depth;
    let Some(hue) = hue else {
        return gpui::Rgba {
            r: grey,
            g: grey,
            b: grey,
            a: colour.a,
        };
    };
    let pure = gpui::Rgba::from(Hsla {
        h: hue / 360.,
        s: 1.,
        l: 0.5,
        a: 1.,
    });
    let mean = (pure.r + pure.g + pure.b) / 3.;
    // A pure primary sits 2/3 above the mean: scaled so that one reaches the amount.
    let amount = (TINT_SHARE * grey).min(TINT_MOST) * 1.5;
    let lean = |part: f32| (grey + amount * (part - mean)).clamp(0., 1.);
    gpui::Rgba {
        r: lean(pure.r),
        g: lean(pure.g),
        b: lean(pure.b),
        a: colour.a,
    }
}

/// The dark themes' backgrounds, darker and with `tint` (Settings › Appearance › Background),
/// and their borders with the tint; light and high-contrast themes keep theirs, as do text and
/// the accent.
fn tint_backgrounds(t: &mut kit::Palette, tint: BackgroundTint) {
    if !t.dark || t.scheme == Scheme::HighContrast || tint == BackgroundTint::Theme {
        return;
    }
    let hue = tint.hue();
    for colour in [
        &mut t.bg_canvas,
        &mut t.bg_app,
        &mut t.bg_row_alt,
        &mut t.bg_panel,
        &mut t.bg_chrome,
        &mut t.bg_elevated,
        &mut t.bg_control,
        &mut t.bg_control_active,
        &mut t.bg_track,
        &mut t.bg_track_dim,
        &mut t.bg_sidebar,
        &mut t.bg_toolbar,
    ] {
        *colour = tinted(*colour, hue, TINT_DEPTH);
    }
    for colour in [
        &mut t.border_default,
        &mut t.border_control,
        &mut t.border_subtle,
        &mut t.border_row,
        &mut t.border_row_dim,
        &mut t.border_window,
    ] {
        *colour = tinted(*colour, hue, 1.);
    }
}

/// The palette `choice` paints with, with the theme's own accent.
pub fn palette_for(choice: ThemeChoice, appearance: WindowAppearance) -> Palette {
    let (t, desktop) = tokens(choice, appearance, None, false, BackgroundTint::Theme);
    Palette::from_tokens(&t, desktop)
}

/// The system's light or dark setting, as the windows last reported it.
struct SystemAppearance(WindowAppearance);
impl Global for SystemAppearance {}

/// Install the kit's palette and mkit's `Theme` (components read them) and our `Palette`.
pub fn apply(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    apply_with_accent(choice, appearance, None, false, BackgroundTint::Theme, cx);
}

/// As [`apply`], with the desktop's accent colour (B13) on the theme's accent and focus and
/// the selection marks. High contrast keeps its own colours. `sharp`: square corners in the
/// kit, mkit's components and our own views.
pub fn apply_with_accent(
    choice: ThemeChoice,
    appearance: WindowAppearance,
    accent: Option<[u8; 3]>,
    sharp: bool,
    tint: BackgroundTint,
    cx: &mut App,
) {
    let (t, desktop) = tokens(choice, appearance, accent, sharp, tint);
    kit::apply(t, cx);
    let mut palette = Palette::from_tokens(&t, desktop);
    if sharp {
        palette = palette.squared();
        // mkit's own radii come from the kit only in its dense and Dark themes.
        let radii = &mut cx.global_mut::<mkit::core::theme::Theme>().radii;
        radii.small = 0.;
        radii.medium = 0.;
        radii.large = 0.;
    }
    if let Some(font) = fonts().0 {
        palette.font = font;
    }
    set_flag(&SHARP, sharp);
    set_flag(&PANELS, palette.panels);
    set_flag(&MAC, palette.mac);
    cx.set_global(palette);
}

/// A shape of the theme in effect, read while drawing. Tests apply themes on many threads at
/// once, so there each thread has its own.
macro_rules! theme_flag {
    ($name:ident) => {
        #[cfg(not(test))]
        static $name: AtomicBool = AtomicBool::new(false);
        #[cfg(test)]
        thread_local! {
            static $name: AtomicBool = const { AtomicBool::new(false) };
        }
    };
}

#[cfg(not(test))]
type Flag = AtomicBool;
#[cfg(test)]
type Flag = std::thread::LocalKey<AtomicBool>;

#[cfg(not(test))]
fn flag(flag: &'static Flag) -> bool {
    flag.load(Ordering::Relaxed)
}

#[cfg(test)]
fn flag(flag: &'static Flag) -> bool {
    flag.with(|f| f.load(Ordering::Relaxed))
}

#[cfg(not(test))]
fn set_flag(flag: &'static Flag, on: bool) {
    flag.store(on, Ordering::Relaxed);
}

#[cfg(test)]
fn set_flag(flag: &'static Flag, on: bool) {
    flag.with(|f| f.store(on, Ordering::Relaxed));
}

theme_flag!(SHARP);

/// Whether the theme in effect is dense (Blackbird): for layout code that has no context at
/// hand, like the row height.
pub fn dense() -> bool {
    kit::dense()
}

theme_flag!(PANELS);

/// Whether the theme in effect is Dark, with OpenCode's shape ([`Palette::panels`]).
pub fn panels() -> bool {
    flag(&PANELS)
}

theme_flag!(MAC);

/// Whether the theme in effect is a macOS one ([`Palette::mac`]).
pub fn mac() -> bool {
    flag(&MAC)
}

/// Compact density (S31), for layout code with no context at hand.
static COMPACT: AtomicBool = AtomicBool::new(false);

/// Whether the window is spaced compactly (Settings ▸ Appearance ▸ Density).
pub fn compact() -> bool {
    COMPACT.load(Ordering::Relaxed)
}

/// A list row's height when compact: about a fifth shorter, 4 to 8 px, and never closer than
/// 3 px above and below its icon. Normal rows become Blackbird's (32 → 26, 40 → 32…).
pub fn compact_row(row: f32, icon: f32) -> f32 {
    let cut = (row * 0.2).round().clamp(4., 8.);
    (row - cut).max(icon + 6.)
}

/// How much shorter a sidebar row is when compact.
pub const COMPACT_SIDEBAR: f32 = 4.;

/// The sidebar's width.
pub fn sidebar_width() -> f32 {
    if panels() { 240. } else { 220. }
}

/// The gap between the window's edge, the sidebar and the content panel ([`Palette::panels`]).
pub const PANEL_GAP: f32 = 8.;

/// The font families picked in Settings (S30) over the theme's own: interface, then monospace.
type Fonts = (Option<&'static str>, Option<&'static str>);

#[cfg(not(test))]
static FONTS: std::sync::RwLock<Fonts> = std::sync::RwLock::new((None, None));

fn fonts() -> Fonts {
    #[cfg(not(test))]
    return *FONTS.read().unwrap_or_else(PoisonError::into_inner);
    // Tests run side by side, each on its own thread, and some check the theme's fonts.
    #[cfg(test)]
    TEST_FONTS.with(|f| f.get())
}

fn store_fonts(fonts: Fonts) {
    #[cfg(not(test))]
    {
        *FONTS.write().unwrap_or_else(PoisonError::into_inner) = fonts;
    }
    #[cfg(test)]
    TEST_FONTS.with(|f| f.set(fonts));
}

#[cfg(test)]
thread_local! {
    static TEST_FONTS: std::cell::Cell<Fonts> = const { std::cell::Cell::new((None, None)) };
}

/// Take the font families from the settings; [`apply_with_accent`] and the font functions
/// below use them from then on.
pub fn use_fonts(cx: &App) {
    let config = &crate::settings::get(cx).config;
    store_fonts((
        config.font.as_deref().map(intern),
        config.mono_font.as_deref().map(intern),
    ));
}

/// A font family's name that lasts as long as the app, as the palette keeps `&'static str`.
/// Each name is kept once, and only picked ones are, so this stays small.
fn intern(name: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.iter().find(|n| **n == name) {
        return name;
    }
    let name: &'static str = Box::leak(name.into());
    names.push(name);
    name
}

/// The monospace font: the one picked in Settings, else Geist Mono, OpenMono in Dark, or the
/// macOS themes' own.
pub fn mono() -> &'static str {
    if let Some(mono) = fonts().1 {
        mono
    } else if mac() {
        blackbird::fonts::MAC_MONO
    } else if panels() {
        blackbird::fonts::OPEN_MONO
    } else {
        blackbird::fonts::MONO
    }
}

/// The font of figures and paths in lists and bars: monospace, except that Dark sets them in
/// its UI font as OpenCode does.
pub fn figures() -> &'static str {
    let (ui, mono) = fonts();
    if mac() {
        ui.unwrap_or(blackbird::fonts::MAC_UI)
    } else if panels() {
        ui.unwrap_or(blackbird::fonts::INTER)
    } else {
        mono.unwrap_or(blackbird::fonts::MONO)
    }
}

/// The window edge xxplorer draws round its windows: a hairline in `border`, 10 px corners (or
/// square ones, when corners are sharp) and a soft shadow.
pub fn frame(border: Hsla) -> blackbird::csd::Frame {
    blackbird::csd::Frame {
        border,
        radius: gpui::px(if flag(&SHARP) { 0. } else { 10. }),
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
    use_fonts(cx);
    let appearance = cx
        .try_global::<SystemAppearance>()
        .map_or(WindowAppearance::Dark, |a| a.0);
    // Unit tests run side by side and share the scale, so there it stays at 100 %.
    if !cfg!(test) {
        crate::scale::set(crate::settings::scale(cx));
        crate::settings::apply_size_units(cx);
        crate::settings::apply_icon_label_lines(cx);
        let compact = crate::settings::density(cx) == xx_core::config::Density::Compact;
        COMPACT.store(compact, Ordering::Relaxed);
    }
    let accent = crate::settings::accent(cx);
    let mac = crate::plasma::mac(cx);
    let sharp = crate::settings::corners(cx) == xx_core::config::Corners::Sharp;
    let tint = crate::settings::tint(cx);
    apply_with_accent(choice(cx), appearance, accent, sharp, tint, cx);
    // The Mac's highlight colour goes with its accent, and only where that is followed.
    if let (Some(highlight), xx_core::config::Accent::Plasma, false) = (
        mac.highlight,
        crate::settings::accent_setting(cx),
        choice(cx) == ThemeChoice::HighContrast,
    ) {
        let palette = cx.global_mut::<Palette>();
        let [r, g, b] = highlight.map(|part| f32::from(part) / 255.);
        let color = Hsla::from(gpui::Rgba { r, g, b, a: 1. });
        palette.selected = color.opacity(if palette.dark { 0.3 } else { 0.7 });
        if !palette.mac {
            palette.item_selected = palette.selected;
        }
    }
    SIDEBAR_ICONS.store(mac.sidebar_icons, Ordering::Relaxed);
    cx.refresh_windows();
}

/// The theme to paint with: the one set, except that System with the Mac's Increase Contrast
/// on is High contrast.
pub(crate) fn choice(cx: &App) -> ThemeChoice {
    match crate::settings::theme_choice(cx) {
        ThemeChoice::System if crate::plasma::mac(cx).increase_contrast => {
            ThemeChoice::HighContrast
        }
        choice => choice,
    }
}

/// System Settings' sidebar icon size: 1 small, 2 medium, 3 large.
static SIDEBAR_ICONS: AtomicU8 = AtomicU8::new(2);

/// The size of a sidebar icon, and how much higher or lower than usual its row is.
pub fn sidebar_icons() -> (f32, f32) {
    match SIDEBAR_ICONS.load(Ordering::Relaxed) {
        1 => (14., -4.),
        3 => (20., 6.),
        _ => (16., 0.),
    }
}

/// Whether the theme to paint with is Dark, picked or because the desktop is dark.
pub fn in_dark(cx: &App) -> bool {
    let appearance = cx
        .try_global::<SystemAppearance>()
        .map_or(WindowAppearance::Dark, |a| a.0);
    choice(cx).scheme(appearance) == Scheme::MkitDark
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
        Theme::MacDark => ThemeChoice::MacDark,
        Theme::MacLight => ThemeChoice::MacLight,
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

    /// The colours are nudged, not replaced: the same hue, and those that read stay as they are.
    #[test]
    fn only_faint_colours_change() {
        let hue = |c: Hsla| (c.h * 360.).round();
        let raw = kit::Palette::new(Scheme::MkitLight, Accent::Amber);
        let p = Palette::from_tokens(&raw, false);
        assert_eq!(p.text, Hsla::from(raw.text_primary));
        assert_eq!(p.accent, Hsla::from(raw.accent));
        let was = Hsla::from(raw.status_error);
        assert!(p.danger.l < was.l && p.danger.l > 0.25, "{:?}", p.danger);
        assert_eq!(hue(p.danger), hue(was));
        assert!((p.text_muted.l - Hsla::from(raw.text_dim).l).abs() < 0.05);
    }

    /// Text needs 4.5:1 on what is behind it (WCAG AA) and icons and marks 3:1; high contrast
    /// promises 7:1 (AAA) and 4.5:1 (PLAN-CONTRAST).
    #[test]
    fn everything_reads_in_light_and_high_contrast() {
        let mut faint = Vec::new();
        for choice in ThemeChoice::ALL {
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                let p = palette_for(choice, appearance);
                let high = choice == ThemeChoice::HighContrast;
                if p.dark && !high {
                    // Their quiet greys are the design's; the kit tests their text.
                    continue;
                }
                let backs = p.backs();
                let texts = [
                    ("text", p.text),
                    ("muted text", p.text_muted),
                    ("faint text", p.text_faint),
                    ("names", p.name),
                    ("links", p.link),
                    ("danger", p.danger),
                    ("warnings", p.warning),
                ];
                let marks = [
                    ("icons", p.icon),
                    ("folders", p.folder),
                    ("places", p.place_icon),
                    ("success", p.success),
                    ("focus", p.focus),
                ];
                let mut check = |what: &str, on: &str, got: f32, want: f32| {
                    if got < want {
                        faint.push(format!("{choice:?}: {what} on {on}: {got:.2} < {want}"));
                    }
                };
                for (on, back) in &backs {
                    for (what, colour) in texts {
                        check(
                            what,
                            on,
                            contrast(colour, *back),
                            if high { 7. } else { 4.5 },
                        );
                    }
                    for (what, colour) in marks {
                        check(
                            what,
                            on,
                            contrast(colour, *back),
                            if high { 4.5 } else { 3. },
                        );
                    }
                }
                let picked = laid(p.item_selected, backs[0].1);
                let name = p.item_selected_text.unwrap_or(p.text);
                let detail = p.item_selected_detail.unwrap_or(p.text_faint);
                let want = if high { 7. } else { 4.5 };
                check("a selected name", "its row", contrast(name, picked), want);
                check(
                    "a selected detail",
                    "its row",
                    contrast(detail, picked),
                    want,
                );
                check(
                    "button text",
                    "the accent",
                    contrast(p.accent_text, p.accent.into()),
                    want,
                );
                let c = p.console;
                for (what, colour) in [
                    ("text", c.text),
                    ("muted", c.muted),
                    ("ok", c.ok),
                    ("warn", c.warn),
                    ("error", c.error),
                ] {
                    check(
                        what,
                        "the console",
                        contrast(colour, c.background.into()),
                        want,
                    );
                }
            }
        }
        // Fills show too, if only just in most themes; high contrast had none.
        let p = palette_for(ThemeChoice::HighContrast, WindowAppearance::Dark);
        for (what, fill) in [
            ("selected", p.selected),
            ("hover", p.hover),
            ("pressed", p.muted),
        ] {
            let shown = contrast(fill, p.background.into());
            assert!(shown > 1.3, "high contrast: {what} {shown:.2}:1");
        }
        faint.sort();
        faint.dedup();
        assert!(faint.is_empty(), "\n{}", faint.join("\n"));
    }

    /// S31: compact rows are about a fifth shorter, and keep room round their icon. The
    /// default theme's become Blackbird's.
    #[test]
    fn compact_rows_are_shorter_and_keep_room_for_the_icon() {
        let normal = xx_core::view::ROW_SIZES.map(|(row, icon)| compact_row(row, icon));
        assert_eq!(normal, xx_core::view::ROW_SIZES_DENSE.map(|(row, _)| row));
        assert_eq!(
            compact_row(26., 16.),
            22.,
            "Blackbird's own rows go no tighter than this"
        );
        assert_eq!(compact_row(30., 16.), 24.);
        assert_eq!(compact_row(112., 96.), 104.);
    }

    #[test]
    fn a_tint_is_barely_there_and_much_darker() {
        let theme = |tint| {
            tokens(
                ThemeChoice::Blackbird,
                WindowAppearance::Dark,
                None,
                false,
                tint,
            )
            .0
        };
        let own = theme(BackgroundTint::Theme);
        assert_eq!(own, kit::Palette::new(Scheme::BlackbirdDark, Accent::Amber));
        let level = |c: gpui::Rgba| (c.r + c.g + c.b) / 3.;
        let spread = |c: gpui::Rgba| c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b);
        let byte = |c: gpui::Rgba| [c.r, c.g, c.b].map(|part| (part * 255.).round() as u8);
        let neutral = theme(BackgroundTint::Neutral);
        assert_eq!(byte(neutral.bg_app), [8, 8, 8]);
        assert_eq!(spread(neutral.bg_sidebar), 0.);
        let mut apps = Vec::new();
        for tint in BackgroundTint::ALL
            .into_iter()
            .filter(|t| t.hue().is_some())
        {
            let t = theme(tint);
            for (was, now, depth) in [
                (own.bg_canvas, t.bg_canvas, TINT_DEPTH),
                (own.bg_app, t.bg_app, TINT_DEPTH),
                (own.bg_sidebar, t.bg_sidebar, TINT_DEPTH),
                (own.border_default, t.border_default, 1.),
            ] {
                assert!(
                    (level(now) - level(was) * depth).abs() < 0.5 / 255.,
                    "{tint:?}"
                );
                // Never more than 3 levels of 255 between its channels.
                assert!(spread(now) <= 3.01 / 255., "{tint:?} {:?}", byte(now));
                assert!(spread(now) > 0., "{tint:?}: tinted at all");
            }
            assert!(level(t.bg_app) < 10. / 255., "{tint:?}: all but black");
            let hue = Hsla::from(t.bg_app).h * 360.;
            let wanted = tint.hue().unwrap();
            let off = ((hue - wanted + 540.) % 360. - 180.).abs();
            assert!(off < 3., "{tint:?}: hue {hue}");
            assert_eq!((t.text_primary, t.accent), (own.text_primary, own.accent));
            apps.push(t.bg_app);
        }
        apps.dedup();
        assert_eq!(apps.len(), 6, "every tint differs");
        assert_eq!(byte(theme(BackgroundTint::Red).bg_sidebar), [13, 10, 10]);
        assert_eq!(byte(theme(BackgroundTint::Brown).bg_sidebar), [13, 11, 10]);
        for choice in [ThemeChoice::BlackbirdLight, ThemeChoice::HighContrast] {
            let plain = tokens(
                choice,
                WindowAppearance::Dark,
                None,
                false,
                BackgroundTint::Theme,
            );
            let tinted = tokens(
                choice,
                WindowAppearance::Dark,
                None,
                false,
                BackgroundTint::Red,
            );
            assert_eq!(plain.0, tinted.0, "{choice:?}");
        }
    }

    #[gpui::test]
    fn blackbird_is_dense_amber_and_plex(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for (choice, dark) in [
                (ThemeChoice::Blackbird, true),
                (ThemeChoice::BlackbirdLight, false),
            ] {
                apply_with_accent(
                    choice,
                    WindowAppearance::Light,
                    None,
                    false,
                    BackgroundTint::Theme,
                    cx,
                );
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
            assert_eq!(p.font, blackbird::fonts::INTER);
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
    fn sharp_corners_square_the_kit_mkit_and_our_rows(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for choice in [
                ThemeChoice::Blackbird,
                ThemeChoice::Dark,
                ThemeChoice::Light,
                ThemeChoice::HighContrast,
            ] {
                apply_with_accent(
                    choice,
                    WindowAppearance::Dark,
                    None,
                    true,
                    BackgroundTint::Theme,
                    cx,
                );
                let p = palette(cx);
                assert!(p.sharp, "{choice:?}");
                assert_eq!((p.row_radius, p.corner(6.)), (0., gpui::px(0.)));
                let r = cx.global::<mkit::core::theme::Theme>().radii;
                assert_eq!((r.small, r.medium, r.large), (0., 0., 0.), "{choice:?}");
                let t = *cx.global::<kit::Palette>();
                assert_eq!((t.radius_control, t.radius_panel), (0., 0.));
                assert!(t.radius_full > 100., "pills stay round");
            }
            apply(ThemeChoice::Dark, WindowAppearance::Dark, cx);
            let p = palette(cx);
            assert!(!p.sharp);
            assert_eq!((p.row_radius, p.corner(6.)), (6., gpui::px(6.)));
            assert!(cx.global::<mkit::core::theme::Theme>().radii.medium > 0.);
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
                false,
                BackgroundTint::Theme,
                cx,
            );
            let p = palette(cx);
            assert_eq!(
                (p.accent, p.focus, p.selection, p.link),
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
                false,
                BackgroundTint::Theme,
                cx,
            );
            let p = palette(cx);
            let hc = mkit::core::theme::HIGH_CONTRAST.colors;
            assert_eq!(p.accent, hc.accent.into());
            assert_eq!(p.focus, hc.focus.into());
            assert_eq!(p.selection, p.text, "the theme's own selection bar");

            apply(ThemeChoice::Dark, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert_eq!(p.selection, p.text);
        });
    }

    #[gpui::test]
    fn dark_has_opencodes_shape(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            apply(ThemeChoice::Dark, WindowAppearance::Light, cx);
            let p = palette(cx);
            assert!(p.panels);
            assert_eq!(
                (p.window, p.background),
                (rgb(0x080808).into(), rgb(0x161616).into())
            );
            assert_eq!((p.text_size, p.row_radius), ((13., 20.), 6.));
            assert!(p.bar().is_empty(), "a grey fill marks the selection");
            assert_eq!(p.link, Hsla::from(rgb(0xa2bcff)));
            for other in [
                ThemeChoice::Blackbird,
                ThemeChoice::BlackbirdLight,
                ThemeChoice::Light,
                ThemeChoice::HighContrast,
            ] {
                apply(other, WindowAppearance::Light, cx);
                let p = palette(cx);
                assert!(!p.panels, "{other:?}");
                assert_eq!((p.row_radius, p.bar().len()), (0., 1), "{other:?}");
                assert_eq!((p.window, p.name), (p.background, p.text), "{other:?}");
                assert_eq!(p.hover, p.muted, "{other:?}");
            }
        });
    }

    /// The default red is for the themes drawn round it; Dark is blue until a colour is picked.
    #[gpui::test]
    fn the_default_accent_is_not_darks(cx: &mut gpui::TestAppContext) {
        use xx_core::config::{Accent, Config, Theme};
        let red = Some([0xe5, 0x48, 0x4d]);
        let accent = |theme, accent_chosen, cx: &mut App| {
            let config = Config {
                theme,
                accent_chosen,
                ..Default::default()
            };
            crate::settings::install(config, cx);
            crate::settings::accent(cx)
        };
        cx.update(|cx| {
            assert_eq!(accent(Theme::Blackbird, false, cx), red);
            assert_eq!(accent(Theme::Dark, false, cx), None);
            assert_eq!(crate::settings::accent_setting(cx), Accent::Theme);
            assert_eq!(accent(Theme::Dark, true, cx), red);
            // The macOS themes keep the system's blue in both appearances until one is picked.
            for mac in [Theme::MacDark, Theme::MacLight] {
                assert_eq!(accent(mac, false, cx), None, "{mac:?}");
                assert_eq!(accent(mac, true, cx), red, "{mac:?}");
            }
        });
    }

    /// The macOS themes, the canvas's "Browse · macOS native" boards: a sidebar card on the
    /// window, selected items filled with the selection blue in white, striped rounded rows.
    #[gpui::test]
    fn macos_has_finders_shape_in_both_appearances(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for (choice, window, blue) in [
                (ThemeChoice::MacDark, 0x1e1e20, 0x0058d0),
                (ThemeChoice::MacLight, 0xffffff, 0x0063e1),
            ] {
                apply(choice, WindowAppearance::Dark, cx);
                let p = palette(cx);
                assert!(p.mac && !p.panels && !p.dense, "{choice:?}");
                assert!(mac() && !panels());
                assert_eq!(
                    (p.window, p.background),
                    (rgb(window).into(), rgb(window).into())
                );
                assert_eq!(p.item_selected, Hsla::from(rgb(blue)), "{choice:?}");
                assert_eq!(p.item_selected_text, Some(rgb(0xffffff).into()));
                assert_ne!(
                    p.selected, p.item_selected,
                    "the sidebar's selection is grey"
                );
                assert!(p.bar().is_empty());
                assert_eq!((p.text_size, p.row_radius), ((13., 18.), 6.));
                assert_ne!(p.row_alt, gpui::transparent_black());
                assert_eq!(p.place_icon, p.focus, "the sidebar's icons are tinted");
            }
            for other in [
                ThemeChoice::Blackbird,
                ThemeChoice::Dark,
                ThemeChoice::Light,
            ] {
                apply(other, WindowAppearance::Light, cx);
                let p = palette(cx);
                assert!(!p.mac && !mac(), "{other:?}");
                assert_eq!(p.item_selected, p.selected, "{other:?}");
                assert_eq!(p.item_selected_text, None, "{other:?}");
                assert_eq!(p.place_icon, p.text_muted, "{other:?}");
            }
        });
    }
}
