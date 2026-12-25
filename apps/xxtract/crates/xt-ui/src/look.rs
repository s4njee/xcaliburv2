//! xxtract's theme and scale (BLACKBIRD): the kit's Blackbird with xxtract's red accent unless
//! `XCAL_XXTRACT_THEME` picks another of the kit's themes (`system`, `blackbird`,
//! `blackbird-light`, `dark`, `light`, `high-contrast`); `XCAL_XXTRACT_SCALE` (a percentage)
//! lays out at another scale. The older `XXTRACT_` names still work.

use blackbird::{Accent, Choice, Palette, scale, theme};
use gpui::{App, AppContext, FontWeight, Global, Window, WindowAppearance};

struct Look {
    choice: Choice,
    appearance: WindowAppearance,
}
impl Global for Look {}

/// The theme the variable picks, else Blackbird.
fn choice_from_env() -> Choice {
    x_config::var_string("xxtract", "theme", &["XXTRACT_THEME"])
        .and_then(|token| {
            let choice = Choice::from_token(&token);
            if choice.is_none() {
                tracing::warn!(%token, "unknown theme; using Blackbird");
            }
            choice
        })
        .unwrap_or(Choice::Blackbird)
}

pub fn init(cx: &mut App) {
    if let Some(s) = x_config::var_string("xxtract", "scale", &["XXTRACT_SCALE"])
        .and_then(|percent| scale::from_percent(&percent))
    {
        scale::set(s);
    }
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
    let scheme = look.choice.scheme(theme::is_dark(look.appearance));
    theme::apply(Palette::new(scheme, Accent::Red), cx);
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
