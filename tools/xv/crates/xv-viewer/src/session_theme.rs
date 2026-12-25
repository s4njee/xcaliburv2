//! Blackbird styling for xv windows opened as xxv sessions.

use ab_glyph::{Font, FontRef, ScaleFont, point};
use blackbird_tokens::{Accent, BackgroundTint, Choice, Palette, Rgba};
use winit::window::{Theme, WindowAttributes};

use crate::menu::Action;

mod chrome;
pub(crate) use chrome::{Bar, BarAction, BarModel, Connection, Region};

#[cfg(target_os = "linux")]
const APP_ID: &str = "dev.xxv.Xxv";

pub(crate) struct SessionTheme {
    tokens: Palette,
    font: FontRef<'static>,
    capture_indicator: bool,
    icons: std::cell::RefCell<
        std::collections::HashMap<(&'static str, usize), resvg::tiny_skia::Pixmap>,
    >,
}

impl SessionTheme {
    /// The launcher passes its resolved theme. A standalone xv window keeps its usual look.
    pub(crate) fn from_env() -> Option<Self> {
        let theme = std::env::var("XCAL_XV_VIEWER_THEME").ok()?;
        let choice = match Choice::from_token(&theme) {
            Some(choice) if choice != Choice::System => choice,
            _ => {
                tracing::warn!("XCAL_XV_VIEWER_THEME must name a concrete Blackbird theme");
                return None;
            }
        };
        let tint = std::env::var("XCAL_XV_VIEWER_BACKGROUND")
            .ok()
            .as_deref()
            .and_then(BackgroundTint::from_token)
            .unwrap_or(BackgroundTint::Red);
        let mut theme = Self::new(choice, tint)?;
        theme.capture_indicator =
            std::env::var_os("XCAL_XV_VIEWER_CAPTURE_INDICATOR").is_none_or(|value| value != "0");
        Some(theme)
    }

    fn new(choice: Choice, tint: BackgroundTint) -> Option<Self> {
        let tokens = Palette::new(choice.scheme(false), Accent::Teal).with_background_tint(tint);
        let font = FontRef::try_from_slice(tokens.regular_font()).ok()?;
        Some(Self {
            tokens,
            font,
            capture_indicator: true,
            icons: Default::default(),
        })
    }

    pub(crate) fn window_attributes(&self, attrs: WindowAttributes) -> WindowAttributes {
        let theme = if self.tokens.dark {
            Theme::Dark
        } else {
            Theme::Light
        };
        let attrs = attrs.with_theme(Some(theme));
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            // Winit reads the same application name for the Wayland ID and X11 class.
            attrs
                .with_name(APP_ID, APP_ID)
                .with_window_icon(load_icon())
        };
        attrs
    }

    pub(crate) fn capture_indicator(&self) -> bool {
        self.capture_indicator
    }

    pub(crate) fn menu_rows_geometry(&self, scale: f64) -> (f32, f32) {
        let px = |value: f32| (value * scale as f32).round().max(1.);
        (px(self.tokens.h_topbar), px(self.tokens.h_row))
    }

    pub(crate) fn menu(
        &self,
        items: &[(Action, String)],
        selected: usize,
        rate_prompt: bool,
        scale: f64,
        shortcuts: &xv_ctl::shortcuts::Shortcuts,
    ) -> Bitmap {
        let p = &self.tokens;
        let scaled = |value: f32| value * scale as f32;
        let px = |value: f32| scaled(value).round().max(1.) as usize;
        let pad = px(p.space_12);
        let row = px(p.h_row);
        let header = px(p.h_topbar);
        let font = self.font.as_scaled(scaled(p.body_size()));
        let (title, rows) = if rate_prompt {
            (
                "Weak connection",
                vec![("Keep FPS".into(), ""), ("Use 30 FPS".into(), "")],
            )
        } else {
            (
                "Session menu",
                items
                    .iter()
                    .map(|(action, label)| {
                        (
                            label.chars().take(48).collect::<String>(),
                            action.key(shortcuts),
                        )
                    })
                    .collect(),
            )
        };
        let hint = "Each key with Ctrl+Alt+Shift";
        let label_width = rows
            .iter()
            .map(|(label, _)| text_width(&font, label))
            .fold(0., f32::max);
        let key_width = rows
            .iter()
            .map(|(_, key)| text_width(&font, key))
            .fold(0., f32::max);
        let width = (label_width + key_width + scaled(p.space_20))
            .max(text_width(&font, hint))
            .ceil() as usize
            + pad * 4;
        let height = header + row * (rows.len() + 1) + pad;
        let mut image = Bitmap::new(width, height, p.bg_elevated);
        image.fill(0, 0, width, 1, p.border_default);
        image.fill(0, height - 1, width, 1, p.border_default);
        image.fill(0, 0, 1, height, p.border_default);
        image.fill(width - 1, 0, 1, height, p.border_default);
        image.text(&font, pad * 2, header / 2, p.text_primary, title);
        for (index, (label, key)) in rows.iter().enumerate() {
            let y = header + index * row;
            let selected = index == selected;
            let (primary, secondary) = if selected {
                image.fill(pad, y, width - 2 * pad, row, p.accent);
                (p.on_accent, p.on_accent)
            } else {
                (p.text_body, p.text_muted)
            };
            image.text(&font, pad * 2, y + row / 2, primary, label);
            let key_at = width - 2 * pad - text_width(&font, key).ceil() as usize;
            image.text(&font, key_at, y + row / 2, secondary, key);
        }
        image.text(&font, pad * 2, height - pad - row / 2, p.text_muted, hint);
        image
    }
}

#[cfg(target_os = "linux")]
fn load_icon() -> Option<winit::window::Icon> {
    use std::io::Cursor;
    let bytes = include_bytes!("../../../../../apps/xxv/assets/dev.xxv.Xxv.png");
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    pixels.truncate(info.buffer_size());
    winit::window::Icon::from_rgba(pixels, info.width, info.height).ok()
}

pub(crate) struct Bitmap {
    pub size: (u32, u32),
    pub pixels: Vec<u8>,
}

impl Bitmap {
    fn new(width: usize, height: usize, fill: Rgba) -> Self {
        Self {
            size: (width as u32, height as u32),
            pixels: fill.bytes().repeat(width * height),
        }
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, fill: Rgba) {
        let width = self.size.0 as usize;
        if x >= width {
            return;
        }
        let w = w.min(width - x);
        let fill = fill.bytes();
        for row in self.pixels.chunks_exact_mut(width * 4).skip(y).take(h) {
            row[x * 4..(x + w) * 4].as_chunks_mut::<4>().0.fill(fill);
        }
    }

    fn text<F: Font>(
        &mut self,
        font: &impl ScaleFont<F>,
        left: usize,
        centre: usize,
        colour: Rgba,
        text: &str,
    ) {
        let mut x = left as f32;
        let baseline = centre as f32 + (font.ascent() + font.descent()) / 2.;
        let mut previous = None;
        let colour = colour.bytes();
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            if let Some(previous) = previous {
                x += font.kern(previous, id);
            }
            let mut glyph = id.with_scale(font.scale());
            glyph.position = point(x, baseline);
            if let Some(glyph) = font.outline_glyph(glyph) {
                let bounds = glyph.px_bounds();
                glyph.draw(|column, row, coverage| {
                    let column = (bounds.min.x as i32 + column as i32) as u32;
                    let row = (bounds.min.y as i32 + row as i32) as u32;
                    if column < self.size.0 && row < self.size.1 {
                        let start = ((row * self.size.0 + column) * 4) as usize;
                        for (channel, ink) in self.pixels[start..start + 3].iter_mut().zip(colour) {
                            *channel = (f32::from(*channel) * (1. - coverage)
                                + f32::from(ink) * coverage)
                                .round() as u8;
                        }
                    }
                });
            }
            x += font.h_advance(id);
            previous = Some(id);
        }
    }
}

fn text_width<F: Font>(font: &impl ScaleFont<F>, text: &str) -> f32 {
    let mut previous = None;
    text.chars()
        .map(|ch| {
            let id = font.glyph_id(ch);
            let kerning = previous.map_or(0., |previous| font.kern(previous, id));
            previous = Some(id);
            font.h_advance(id) + kerning
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_renders_shared_background_and_selection_in_all_seven_themes() {
        for choice in Choice::ALL
            .into_iter()
            .filter(|choice| *choice != Choice::System)
        {
            let theme = SessionTheme::new(choice, BackgroundTint::Red).unwrap();
            let bitmap = theme.menu(
                &[(Action::Resume, "Resume".into())],
                0,
                false,
                1.,
                &Default::default(),
            );
            let p = theme.tokens;
            let width = bitmap.size.0 as usize;
            let pixel = |x: usize, y: usize| {
                let start = (y * width + x) * 4;
                &bitmap.pixels[start..start + 4]
            };
            assert_eq!(pixel(2, 2), p.bg_elevated.bytes(), "{choice:?}");
            assert_eq!(
                pixel(p.space_12 as usize, p.h_topbar as usize),
                p.accent.bytes(),
                "{choice:?}"
            );
            let retina = theme.menu(
                &[(Action::Resume, "Resume".into())],
                0,
                false,
                2.,
                &Default::default(),
            );
            assert_eq!(retina.size.1, bitmap.size.1 * 2, "{choice:?}");
        }
    }
}
