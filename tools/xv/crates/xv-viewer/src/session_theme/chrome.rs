use super::{Bitmap, SessionTheme, text_width};
use ab_glyph::{Font, ScaleFont};
use blackbird_tokens::Rgba;

use crate::menu::Action;
use crate::render::{Rect, Scaling};
use crate::{DisplayButtons, DisplayChoice};

macro_rules! icon {
    (kit, $name:literal) => {
        include_str!(concat!(
            "../../../../../../xxplorer/crates/xx-ui/assets/icons/",
            $name,
            ".svg"
        ))
    };
    (screen, $name:literal) => {
        include_str!(concat!(
            "../../../../../../apps/xxv/design/icons-new/",
            $name,
            ".svg"
        ))
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BarAction {
    Menu,
    Capture,
    Scale(Scaling),
    Display(DisplayChoice),
    Session(Action),
}

#[derive(Clone, Copy)]
pub(crate) struct Region {
    pub rect: Rect,
    pub action: BarAction,
    pub hint: &'static str,
}

impl Region {
    pub fn contains(self, (x, y): (f32, f32)) -> bool {
        let (left, top, w, h) = self.rect;
        x >= left && x < left + w && y >= top && y < top + h
    }
}

pub(crate) struct Bar {
    pub image: Bitmap,
    pub buttons: Vec<Region>,
}

pub(crate) struct BarModel<'a> {
    pub title: &'a str,
    pub route: &'a str,
    pub captured: bool,
    pub can_capture: bool,
    pub view_only: bool,
    pub can_clipboard: bool,
    pub clipboard_on: bool,
    pub clipboard_kind: Option<xv_ctl::viewer::ClipboardKind>,
    pub can_send_files: bool,
    pub muted: bool,
    pub audio: bool,
    pub play: bool,
    pub has_mode: bool,
    pub scaling: Scaling,
    pub has_displays: bool,
    pub displays: DisplayButtons,
    pub connection: bool,
    pub fullscreen: bool,
}

pub(crate) struct Connection<'a> {
    pub rows: [(&'static str, String); 9],
    pub graph: &'a [(f32, bool)],
}

impl SessionTheme {
    pub fn bar_height(&self, scale: f64) -> u32 {
        self.pixels(self.tokens.h_topbar, scale) as u32
    }

    pub fn margin(&self, scale: f64) -> u32 {
        self.pixels(self.tokens.space_8, scale) as u32
    }

    pub fn pixels(&self, points: f32, scale: f64) -> usize {
        (points * scale as f32).round().max(1.) as usize
    }

    pub fn capture_line(&self) -> Bitmap {
        Bitmap::new(1, 1, self.tokens.accent)
    }

    pub fn bar(&self, width: u32, scale: f64, model: &BarModel<'_>) -> Bar {
        let p = &self.tokens;
        let px = |v| self.pixels(v, scale);
        let height = self.bar_height(scale) as usize;
        let width = width as usize;
        let mut image = Bitmap::new(width, height, p.bg_chrome);
        image.fill(0, height - 1, width, 1, p.border_default);
        let font = self.font.as_scaled(p.body_size() * scale as f32);
        let pad = px(p.space_8);
        let control = px(p.h_row).min(height);
        let icon_size = px(p.space_16);
        let y = (height - control) / 2;
        let mut buttons = Vec::new();
        let mut right = width.saturating_sub(pad);
        let reserve = px(p.space_20 * 7.);
        let mut draw =
            |icon: Option<&'static str>, label: &str, action, hint, active, enabled, min_left| {
                let text = text_width(&font, label).ceil() as usize;
                let w = if icon.is_some() {
                    control + if text > 0 { text + pad } else { 0 }
                } else {
                    (text + 2 * pad).max(control)
                };
                let Some(x) = right.checked_sub(w) else {
                    return;
                };
                if x < min_left {
                    return;
                }
                right = x.saturating_sub(px(p.space_4));
                let captured = action == BarAction::Capture && active;
                if captured || active {
                    image.fill(
                        x,
                        y,
                        w,
                        control,
                        if captured {
                            p.accent
                        } else {
                            p.bg_control_active
                        },
                    );
                }
                let colour = if captured {
                    p.on_accent
                } else if enabled {
                    p.text_primary
                } else {
                    p.text_muted
                };
                let mut text_x = x + pad;
                if let Some(icon) = icon {
                    self.draw_icon(
                        &mut image,
                        icon,
                        x + (control - icon_size) / 2,
                        (height - icon_size) / 2,
                        icon_size,
                        colour,
                    );
                    text_x = x + control;
                }
                if text > 0 {
                    image.text(&font, text_x, height / 2, colour, label);
                }
                if enabled {
                    buttons.push(Region {
                        rect: (x as f32, y as f32, w as f32, control as f32),
                        action,
                        hint,
                    });
                }
            };
        use BarAction::Session;
        draw(
            Some(icon!(kit, "more")),
            "",
            BarAction::Menu,
            "Session menu",
            false,
            true,
            0,
        );
        draw(
            Some(icon!(screen, "expand")),
            "",
            Session(Action::Fullscreen),
            "Fullscreen",
            model.fullscreen,
            true,
            reserve,
        );
        draw(
            Some(icon!(screen, "activity")),
            "",
            Session(Action::Connection),
            "Connection",
            model.connection,
            true,
            reserve,
        );
        draw(
            Some(icon!(screen, "volume")),
            "",
            Session(Action::Mute),
            "Mute",
            model.muted,
            model.audio,
            reserve,
        );
        draw(
            Some(icon!(kit, "send")),
            "",
            Session(Action::SendFiles),
            "Send files",
            false,
            model.can_send_files,
            reserve,
        );
        use xv_ctl::viewer::ClipboardKind;
        let clipboard = match (model.clipboard_on, model.clipboard_kind) {
            (false, _) => "Off",
            (true, Some(ClipboardKind::Text)) => "Text",
            (true, Some(ClipboardKind::Picture)) => "Picture",
            (true, Some(ClipboardKind::Files)) => "Files",
            (true, None) => "On",
        };
        draw(
            Some(icon!(kit, "copy")),
            clipboard,
            Session(Action::Clipboard),
            match (model.clipboard_on, model.clipboard_kind) {
                (true, _) => "Clipboard sharing on",
                (false, Some(ClipboardKind::Text)) => "Clipboard off · Last: text",
                (false, Some(ClipboardKind::Picture)) => "Clipboard off · Last: picture",
                (false, Some(ClipboardKind::Files)) => "Clipboard off · Last: files",
                (false, None) => "Clipboard sharing off",
            },
            model.clipboard_on,
            model.can_clipboard,
            reserve,
        );
        draw(
            Some(icon!(screen, "eye")),
            "",
            Session(Action::ViewOnly),
            "View only",
            model.view_only,
            true,
            reserve,
        );
        let keys = if model.captured {
            format!(
                "Keys to {}",
                model.title.chars().take(22).collect::<String>()
            )
        } else {
            "Capture keys".into()
        };
        draw(
            Some(icon!(kit, "keyboard")),
            &keys,
            BarAction::Capture,
            "Capture keyboard",
            model.captured,
            model.can_capture,
            reserve,
        );
        if model.has_mode {
            draw(
                None,
                if model.play { "Play" } else { "Work" },
                Session(Action::Mode),
                "Work or Play",
                true,
                true,
                reserve,
            );
        }
        for (scaling, label) in [
            (Scaling::Fill, "Fill"),
            (Scaling::Actual, "1:1"),
            (Scaling::Fit, "Fit"),
        ] {
            draw(
                None,
                label,
                BarAction::Scale(scaling),
                "Scaling",
                model.scaling == scaling,
                true,
                reserve,
            );
        }
        if model.has_displays {
            let display = model.displays;
            let count = display.count.min(9);
            // Keep the group together. Smaller windows list Display in the session menu.
            if count > 0 && width >= px(p.space_20 * 52.) {
                if display.all && count > 1 {
                    draw(
                        None,
                        "All",
                        BarAction::Display(DisplayChoice::All),
                        "All displays · Ctrl+Alt+Shift+0",
                        display.selected == Some(0),
                        true,
                        reserve,
                    );
                }
                const SHORTCUTS: [&str; 9] = [
                    "Display 1 · Ctrl+Alt+Shift+1",
                    "Display 2 · Ctrl+Alt+Shift+2",
                    "Display 3 · Ctrl+Alt+Shift+3",
                    "Display 4 · Ctrl+Alt+Shift+4",
                    "Display 5 · Ctrl+Alt+Shift+5",
                    "Display 6 · Ctrl+Alt+Shift+6",
                    "Display 7 · Ctrl+Alt+Shift+7",
                    "Display 8 · Ctrl+Alt+Shift+8",
                    "Display 9 · Ctrl+Alt+Shift+9",
                ];
                for i in (1..=count).rev() {
                    draw(
                        None,
                        &i.to_string(),
                        BarAction::Display(DisplayChoice::Number(i)),
                        SHORTCUTS[i - 1],
                        display.selected == Some(i),
                        true,
                        reserve,
                    );
                }
            } else {
                draw(
                    None,
                    "Display",
                    Session(Action::Display),
                    "Display · Ctrl+Alt+Shift+1–9 or 0",
                    true,
                    true,
                    reserve,
                );
            }
        }

        let left = pad + icon_size + pad;
        if left < right {
            self.draw_icon(
                &mut image,
                icon!(kit, "monitor"),
                pad,
                (height - icon_size) / 2,
                icon_size,
                p.text_secondary,
            );
            let title = fitting(&font, model.title, right.saturating_sub(left + pad));
            let end = left + text_width(&font, &title).ceil() as usize + pad;
            image.text(&font, left, height / 2, p.text_primary, &title);
            if end < right {
                let route = fitting(&font, model.route, right - end);
                image.text(&font, end, height / 2, p.text_secondary, &route);
            }
        }
        Bar { image, buttons }
    }

    pub fn reconnect(&self, scale: f64, title: &str, seconds: u64) -> (Bitmap, Region) {
        let p = &self.tokens;
        let px = |v| self.pixels(v, scale);
        let pad = px(p.space_18);
        let width = px(p.space_20 * 17.);
        let height = px(p.space_16 * 12.);
        let font = self.font.as_scaled(p.body_size() * scale as f32);
        let heading = self
            .font
            .as_scaled((p.body_size() + p.space_4) * scale as f32);
        let mut image = Bitmap::panel(width, height, p.bg_chrome, p.border_default);
        let title = fitting(
            &heading,
            &format!("Reconnecting to {title}"),
            width - pad * 2,
        );
        image.text(&heading, pad, px(p.space_20 * 1.5), p.text_primary, &title);
        image.text(
            &font,
            pad,
            px(p.space_20 * 2.55),
            p.text_secondary,
            &format!("Disconnected {seconds} s ago"),
        );
        let track = width - 2 * pad;
        image.fill(
            pad,
            px(p.space_20 * 3.65),
            track,
            px(p.space_4),
            p.bg_control_active,
        );
        let segment = track / 4;
        let progress = (seconds % 9) as usize;
        let progress = if progress > 4 { 8 - progress } else { progress };
        image.fill(
            pad + (track - segment) * progress / 4,
            px(p.space_20 * 3.65),
            segment,
            px(p.space_4),
            p.accent,
        );
        image.text(
            &font,
            pad,
            px(p.space_20 * 5.),
            p.text_secondary,
            "Keys and clicks are paused until the",
        );
        image.text(
            &font,
            pad,
            px(p.space_20 * 6.),
            p.text_secondary,
            "picture returns.",
        );
        let w = text_width(&font, "Disconnect").ceil() as usize + px(p.space_20);
        let h = px(p.h_row);
        let x = width - pad - w;
        let y = height - pad - h;
        image.fill(x, y, w, h, p.border_default);
        image.fill(x + 1, y + 1, w - 2, h - 2, p.bg_control);
        image.text(
            &font,
            x + px(p.space_10),
            y + h / 2,
            p.text_primary,
            "Disconnect",
        );
        let button = Region {
            rect: (x as f32, y as f32, w as f32, h as f32),
            action: BarAction::Session(Action::Quit),
            hint: "Disconnect",
        };
        (image, button)
    }

    pub fn hint(&self, value: &str, scale: f64) -> Bitmap {
        let p = &self.tokens;
        let px = |v| self.pixels(v, scale);
        let font = self.font.as_scaled(p.body_size() * scale as f32);
        let width = text_width(&font, value).ceil() as usize + 2 * px(p.space_8);
        let height = px(p.h_row);
        let mut image = Bitmap::panel(width, height, p.bg_elevated, p.border_default);
        image.text(&font, px(p.space_8), height / 2, p.text_primary, value);
        image
    }

    pub fn connection(&self, scale: f64, model: &Connection<'_>) -> Bitmap {
        let p = &self.tokens;
        let px = |v| self.pixels(v, scale);
        let font = self.font.as_scaled(p.body_size() * scale as f32);
        let width = px(p.space_20 * 13.4);
        let pad = px(p.space_14);
        let row = px(p.space_20);
        let graph_top = px(p.space_20 * 2.);
        let graph_height = px(p.space_20 * 2.25);
        let graph_width = width - 2 * pad;
        let rows_top = graph_top + graph_height + px(p.space_10);
        let height = rows_top + row * model.rows.len() + pad;
        let mut image = Bitmap::panel(width, height, p.bg_elevated, p.border_default);
        image.text(&font, pad, graph_top / 2, p.text_primary, "Connection");
        let last = "last 5 s";
        image.text(
            &font,
            width - pad - text_width(&font, last).ceil() as usize,
            graph_top / 2,
            p.text_secondary,
            last,
        );
        for (col, (sample, stalled)) in model.graph.iter().copied().enumerate() {
            let left = col * graph_width / model.graph.len();
            let right = (col + 1) * graph_width / model.graph.len();
            let h = (sample.clamp(0., 1.) * graph_height as f32).round() as usize;
            if h > 0 {
                image.fill(
                    pad + left,
                    graph_top + graph_height - h,
                    right.saturating_sub(left + 1).max(1),
                    h,
                    if stalled {
                        p.status_error
                    } else {
                        p.progress_complete
                    },
                );
            }
        }
        for (i, (label, value)) in model.rows.iter().enumerate() {
            let y = rows_top + i * row + row / 2;
            image.text(&font, pad, y, p.text_secondary, label);
            let available =
                width - (2 * pad + text_width(&font, label).ceil() as usize + px(p.space_8));
            let value = fitting(&font, value, available);
            let x = width - pad - text_width(&font, &value).ceil() as usize;
            image.text(&font, x, y, p.text_primary, &value);
        }
        image
    }

    pub(super) fn draw_icon(
        &self,
        bitmap: &mut Bitmap,
        svg: &'static str,
        x: usize,
        y: usize,
        size: usize,
        colour: Rgba,
    ) {
        let mut icons = self.icons.borrow_mut();
        let icon = icons.entry((svg, size)).or_insert_with(|| {
            let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default())
                .expect("bundled icon");
            let mut pixmap =
                resvg::tiny_skia::Pixmap::new(size as u32, size as u32).expect("icon size");
            let scale = size as f32 / tree.size().width();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(scale, scale),
                &mut pixmap.as_mut(),
            );
            pixmap
        });
        let rgba = colour.bytes();
        for (i, pixel) in icon.pixels().iter().enumerate() {
            let alpha = u16::from(pixel.alpha());
            let (x, y) = (x + i % size, y + i / size);
            if alpha == 0 || x >= bitmap.size.0 as usize || y >= bitmap.size.1 as usize {
                continue;
            }
            let start = (y * bitmap.size.0 as usize + x) * 4;
            for (channel, ink) in bitmap.pixels[start..start + 3].iter_mut().zip(rgba) {
                *channel =
                    ((u16::from(*channel) * (255 - alpha) + u16::from(ink) * alpha) / 255) as u8;
            }
        }
    }
}

impl Bitmap {
    pub(super) fn panel(width: usize, height: usize, bg: Rgba, border: Rgba) -> Self {
        let mut result = Self::new(width, height, bg);
        result.fill(0, 0, width, 1, border);
        result.fill(0, height - 1, width, 1, border);
        result.fill(0, 0, 1, height, border);
        result.fill(width - 1, 0, 1, height, border);
        result
    }
}

fn fitting<F: Font>(font: &impl ScaleFont<F>, value: &str, max: usize) -> String {
    if text_width(font, value) <= max as f32 {
        return value.into();
    }
    let mut text: String = value.chars().take(100).collect();
    while text_width(font, &text) + text_width(font, "…") > max as f32 {
        if text.pop().is_none() {
            return text;
        }
    }
    text.push('…');
    text
}
