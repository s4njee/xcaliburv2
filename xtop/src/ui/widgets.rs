use crate::theme::{Theme, usage_level};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Color,
    text::{Line, Span},
    widgets::{Block, Borders, Widget},
};

pub fn panel(title: String, color: Color, focus: bool, theme: Theme) -> Block<'static> {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border_type())
        .border_style(theme.accent(if focus { theme.focused_border } else { color }))
        .style(theme.base())
        .title(Line::from(format!(" {title} ")))
        .title_style(theme.accent(color));
    if theme.ascii {
        block.border_set(ratatui::symbols::border::Set {
            top_left: "+",
            top_right: "+",
            bottom_left: "+",
            bottom_right: "+",
            vertical_left: "|",
            vertical_right: "|",
            horizontal_top: "-",
            horizontal_bottom: "-",
        })
    } else {
        block
    }
}

pub fn meter(ratio: f64, width: usize, theme: Theme) -> Line<'static> {
    let filled = (ratio.clamp(0.0, 1.0) * width as f64).round() as usize;
    let (on, off) = (theme.meter_full.to_string(), theme.meter_empty.to_string());
    Line::from(vec![
        Span::styled(on.repeat(filled), theme.accent(theme.usage(Some(ratio)))),
        Span::styled(off.repeat(width - filled), theme.accent(theme.grid)),
    ])
}

pub struct History<'a> {
    pub values: &'a [Option<u64>],
    pub max: u64,
    pub color_max: f64,
    pub theme: Theme,
    pub symbol: crate::config::GraphSymbol,
}

impl Widget for History<'_> {
    fn render(mut self, area: Rect, buf: &mut Buffer) {
        if self.symbol == crate::config::GraphSymbol::Tty {
            self.theme.ascii = true;
            self.theme.graph_grid = '.';
        }
        if area.width == 0 || area.height == 0 || self.values.is_empty() {
            return;
        }
        let max = self.max.max(1);
        if self.symbol == crate::config::GraphSymbol::Block {
            let blocks = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
            for x in 0..area.width {
                let Some(value) = sample(self.values, x as usize, area.width as usize) else {
                    continue;
                };
                let color = self.theme.usage(Some(value as f64 / self.color_max));
                let units = value.min(max) as u128 * area.height as u128 * 8 / max as u128;
                for y in 0..area.height {
                    let level = units
                        .saturating_sub((area.height - y - 1) as u128 * 8)
                        .min(8) as usize;
                    if level > 0 {
                        buf[(area.x + x, area.y + y)]
                            .set_symbol(if self.theme.ascii { "#" } else { blocks[level] })
                            .set_fg(color);
                    }
                }
            }
            return;
        }
        for x in 0..area.width {
            for y in 0..area.height {
                if y == area.height / 2 && x % 2 == 0 {
                    buf[(area.x + x, area.y + y)]
                        .set_symbol(&self.theme.graph_grid.to_string())
                        .set_fg(self.theme.grid);
                }
            }
        }
        let resolution = if self.theme.ascii { 1 } else { 2 };
        let vertical = if self.theme.ascii { 1 } else { 4 };
        let width = area.width as usize * resolution;
        let height = area.height as usize * vertical;
        let mut dots = vec![(0u8, 0u8); area.width as usize * area.height as usize];
        let mut previous = None;
        for x in 0..width {
            let Some(value) = sample(self.values, x, width) else {
                previous = None;
                continue;
            };
            let level = usage_level(value as f64 / self.color_max);
            let y =
                height - 1 - (value.min(max) as u128 * (height - 1) as u128 / max as u128) as usize;
            if self.theme.ascii {
                let row = y as u16;
                buf[(area.x + x as u16, area.y + row)]
                    .set_symbol("*")
                    .set_fg(self.theme.usage_color(level));
            } else {
                let start = previous.map_or(y, |p: usize| p.min(y));
                let end = previous.map_or(y, |p: usize| p.max(y));
                for point in start..=end {
                    let bits = [[0, 1, 2, 6], [3, 4, 5, 7]];
                    let (dots, color) = &mut dots[(point / 4) * area.width as usize + x / 2];
                    *dots |= 1 << bits[x % 2][point % 4];
                    // A terminal cell can only have one foreground color.
                    *color = (*color).max(level);
                }
            }
            previous = Some(y);
        }
        if !self.theme.ascii {
            for y in 0..area.height {
                for x in 0..area.width {
                    let (value, level) = dots[y as usize * area.width as usize + x as usize];
                    if value != 0 {
                        buf[(area.x + x, area.y + y)]
                            .set_char(char::from_u32(0x2800 + value as u32).unwrap_or(' '))
                            .set_fg(self.theme.usage_color(level));
                    }
                }
            }
        }
    }
}

/// Maximum bucket aggregation preserves short peaks when the graph is narrower than history.
fn sample(values: &[Option<u64>], x: usize, width: usize) -> Option<u64> {
    let start = x * values.len() / width.max(1);
    let end = ((x + 1) * values.len() / width.max(1))
        .max(start + 1)
        .min(values.len());
    values[start.min(values.len() - 1)..end]
        .iter()
        .flatten()
        .copied()
        .max()
}
