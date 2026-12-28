//! xxtract's theme and scale: xxplorer's look, the kit's Dark with the red background tint and a
//! red accent at 85 %, unless `XCAL_XXTRACT_THEME` picks another of the kit's themes (`system`,
//! `blackbird`, `blackbird-light`, `dark`, `light`, `macos-dark`, `macos-light`,
//! `high-contrast`); `XCAL_XXTRACT_SCALE` (a percentage) lays out at another scale. The older
//! `XXTRACT_` names still work.

use blackbird::{
    Accent, Choice, Palette, scale,
    theme::{self, BackgroundTint, Scheme},
};
use gpui::{App, AppContext, FontWeight, Global, Window, WindowAppearance};

struct Look {
    choice: Choice,
    appearance: WindowAppearance,
}
impl Global for Look {}

/// The red accent of the themes that are not Blackbird, whose own red is [`Accent::Red`].
const ACCENT: [u8; 3] = [0xe5, 0x48, 0x4d];
/// What the dark backgrounds lean toward, as xxplorer's Red background.
const TINT: BackgroundTint = BackgroundTint::Red;
/// The scale xxplorer ships at. Tests lay out at 100 %.
const SCALE: f32 = if cfg!(test) { 1. } else { 0.85 };

/// The theme the variable picks, else Dark.
fn choice_from_env() -> Choice {
    x_config::var_string("xxtract", "theme", &["XXTRACT_THEME"])
        .and_then(|token| {
            let choice = Choice::from_token(&token);
            if choice.is_none() {
                tracing::warn!(%token, "unknown theme; using Dark");
            }
            choice
        })
        .unwrap_or(Choice::Dark)
}

pub fn init(cx: &mut App) {
    scale::set(
        x_config::var_string("xxtract", "scale", &["XXTRACT_SCALE"])
            .and_then(|percent| scale::from_percent(&percent))
            .unwrap_or(SCALE),
    );
    if let Err(error) = blackbird::fonts::load(cx) {
        tracing::warn!(%error, "could not load the bundled fonts");
    }
    cx.set_global(Look {
        choice: choice_from_env(),
        appearance: WindowAppearance::Dark,
    });
    apply(cx);

    // Load the font faces the progress dialog introduces before it has to
    // shape its first frame. GPUI does the platform work on a worker.
    if !cfg!(test) {
        let palette = *cx.global::<Palette>();
        let fonts = [
            gpui::font(palette.font),
            gpui::Font {
                weight: FontWeight::MEDIUM,
                ..gpui::font(palette.font)
            },
            gpui::Font {
                weight: FontWeight::SEMIBOLD,
                ..gpui::font(palette.font)
            },
            gpui::font(palette.mono),
        ];
        let text = cx.text_system().clone();
        cx.background_spawn(async move { text.prewarm_fonts(&fonts) })
            .detach();
    }
}

fn apply(cx: &mut App) {
    let look = cx.global::<Look>();
    theme::apply(
        palette(look.choice.scheme(theme::is_dark(look.appearance))),
        cx,
    );
}

/// `scheme` as xxtract paints it.
fn palette(scheme: Scheme) -> Palette {
    if scheme.is_blackbird() {
        Palette::new(scheme, Accent::Red)
    } else {
        Palette::new_tinted(scheme, Accent::Red, TINT).with_accent(ACCENT)
    }
}

/// The Blackbird theme in a test: its bars and their focus order.
#[cfg(test)]
pub(crate) fn use_blackbird(cx: &mut App) {
    cx.global_mut::<Look>().choice = Choice::Blackbird;
    apply(cx);
}

/// A new window: learn the desktop's light or dark setting from it, and follow changes.
pub fn watch_appearance(window: &mut Window, cx: &mut App) {
    appearance_changed(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| appearance_changed(window.appearance(), cx))
        .detach();
}

fn appearance_changed(appearance: WindowAppearance, cx: &mut App) {
    let look = cx.global_mut::<Look>();
    if look.appearance == appearance {
        return;
    }
    look.appearance = appearance;
    if look.choice == Choice::System {
        apply(cx);
        cx.refresh_windows();
    }
}

#[cfg(test)]
#[test]
fn dark_is_nearly_black_with_a_red_accent_and_blackbird_is_untouched() {
    let dark = palette(Scheme::MkitDark);
    assert!(dark.bg_app.r > dark.bg_app.b && dark.bg_app.r < 0.05);
    assert_eq!(dark.accent, gpui::rgb(0xe5484d));
    assert_eq!(
        palette(Scheme::BlackbirdDark),
        Palette::new(Scheme::BlackbirdDark, Accent::Red)
    );
    assert_eq!(
        palette(Scheme::HighContrast),
        Palette::new(Scheme::HighContrast, Accent::Red)
    );
}
