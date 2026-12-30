//! How each block of a document looks.
use std::ops::Range;

use gpui::{
    FontStyle, FontWeight, HighlightStyle, Rgba, StrikethroughStyle, StyledText, UnderlineStyle,
    canvas, img,
};
use xview_core::markdown::{
    Alignment, Block, BlockQuoteKind, ContainerKind, Content, Mark, Marker, Part, Picture, Text,
    picture_file,
};

use super::{pictures::Shown, *};

const BODY: f32 = 15.;
const INDENT: f32 = 26.;
/// Longer lines of code wrap, because a line that long is slow to lay out in one piece.
const MAX_CODE_LINE: usize = 1000;

fn faded(mut colour: Rgba, alpha: f32) -> Rgba {
    colour.a = alpha;
    colour
}

/// Sorted ranges without overlaps, as GPUI wants them.
fn merged<'a>(ranges: impl Iterator<Item = &'a Range<usize>>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => out.push(range.clone()),
        }
    }
    out
}

fn same(ranges: Vec<Range<usize>>, style: HighlightStyle) -> Vec<(Range<usize>, HighlightStyle)> {
    ranges.into_iter().map(|range| (range, style)).collect()
}

type Styles = [(Range<usize>, HighlightStyle)];

/// Put `top` over `under`. Both are sorted and without overlaps, and so is the result.
/// GPUI's `combine_highlights` leaves open which of two backgrounds is seen.
fn overlay(under: &Styles, top: &Styles) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::with_capacity(under.len() + top.len());
    let (mut under, mut top) = (under.iter().peekable(), top.iter().peekable());
    let mut at = 0;
    loop {
        while under.next_if(|(range, _)| range.end <= at).is_some() {}
        while top.next_if(|(range, _)| range.end <= at).is_some() {}
        let edges = [under.peek(), top.peek()];
        // The next place where either changes.
        let next = edges
            .iter()
            .flatten()
            .flat_map(|(range, _)| [range.start, range.end])
            .filter(|edge| *edge > at)
            .min();
        let Some(next) = next else { return out };
        let style = edges
            .iter()
            .flatten()
            .filter(|(range, _)| range.start <= at)
            .map(|(_, style)| *style)
            .reduce(HighlightStyle::highlight);
        if let Some(style) = style {
            out.push((at..next, style));
        }
        at = next;
    }
}

impl MarkdownReader {
    pub(super) fn block(
        &mut self,
        index: usize,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let document = self.document.clone();
        let Some(block) = document.blocks.get(index) else {
            return div().into_any_element();
        };
        let before = index.checked_sub(1).map(|index| &document.blocks[index]);
        let zoom = self.place.zoom;
        let shared = before.map_or(0, |before| {
            let pairs = before.containers.iter().zip(&block.containers);
            pairs.take_while(|(a, b)| a.id == b.id).count()
        });
        let mut element = div()
            .when(!block.is_centered, |d| d.w_full())
            .min_w_0()
            .child(self.content(index, block, palette, window, cx))
            .into_any_element();
        // The space above lies inside what this block shares with the one before it, so that a
        // quote's line has no holes.
        let gap = gap(before, block, shared) * zoom;
        let depth = block.containers.len();
        for (level, container) in block.containers.iter().enumerate().rev() {
            if level + 1 == shared {
                element = div().w_full().pt(px(gap)).child(element).into_any_element();
            }
            // Very deep nesting would leave no room for the text.
            if level >= 12 {
                continue;
            }
            element = match container.kind {
                ContainerKind::Quote(kind) => {
                    let (name, colour) = quote(kind, palette);
                    let is_new = level >= shared;
                    div()
                        .w_full()
                        .pl(px(14. * zoom))
                        .border_l_2()
                        .border_color(colour)
                        .when(kind.is_none(), |d| d.text_color(palette.text_secondary))
                        .children(name.filter(|_| is_new).map(|name| {
                            div()
                                .pb(px(4. * zoom))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(colour)
                                .child(name)
                        }))
                        .child(element)
                        .into_any_element()
                }
                ContainerKind::Item => {
                    let marker = block.markers.iter().find(|(at, _)| *at == level);
                    div()
                        .w_full()
                        .flex()
                        .child(
                            div()
                                .min_w(px(INDENT * zoom))
                                .pr(px(6. * zoom))
                                .flex_none()
                                .text_color(palette.text_secondary)
                                .children(marker.map(|(_, marker)| self.marker(marker, palette))),
                        )
                        .child(div().flex_1().min_w_0().child(element))
                        .into_any_element()
                }
            };
        }
        let element = if block.is_centered && depth == 0 {
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(element)
                .into_any_element()
        } else {
            element
        };
        let is_last = index + 1 == document.blocks.len();
        div()
            .w_full()
            .flex()
            .justify_center()
            .px(px(MARGIN))
            .pt(px(if index == 0 { MARGIN } else { 0. }))
            .when(is_last, |d| d.pb(px(60.)))
            .text_size(px(BODY * zoom))
            .line_height(px(BODY * zoom * 1.6))
            .text_color(palette.text_body)
            .child(
                div()
                    .w(px(self.column()))
                    .when(shared == 0 || depth == 0, |d| d.pt(px(gap)))
                    .child(element),
            )
            .into_any_element()
    }

    fn marker(&self, marker: &Marker, palette: Palette) -> AnyElement {
        let zoom = self.place.zoom;
        let Marker::Task(is_done) = marker else {
            return div()
                .whitespace_nowrap()
                .child(marker.label())
                .into_any_element();
        };
        div()
            .h(px(BODY * zoom * 1.6))
            .flex()
            .items_center()
            .child(
                div()
                    .size(px(14. * zoom))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(palette.border_strong)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11. * zoom))
                    .line_height(px(12. * zoom))
                    .when(*is_done, |d| {
                        d.bg(palette.accent)
                            .border_color(palette.accent)
                            .text_color(palette.on_accent)
                            .child("✓")
                    }),
            )
            .into_any_element()
    }

    fn content(
        &mut self,
        index: usize,
        block: &Block,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = self.place.zoom;
        match &block.content {
            Content::Empty => div().h(px(BODY * zoom * 1.6)).into_any_element(),
            Content::Rule => div()
                .h(px(1.))
                .my(px(10. * zoom))
                .bg(palette.border_default)
                .into_any_element(),
            Content::Paragraph(text) => self.text((index, 0), text, &[], palette),
            Content::Heading(level, text) => {
                let size = [28., 22., 18., 16., 15., 14.][usize::from(*level - 1).min(5)] * zoom;
                div()
                    .id(("heading-block", index))
                    .role(gpui::Role::Heading)
                    .text_size(px(size))
                    .line_height(px(size * 1.35))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .when(*level <= 2 && !block.is_centered, |d| {
                        d.pb(px(6. * zoom))
                            .border_b_1()
                            .border_color(palette.border_subtle)
                    })
                    .child(self.text((index, 0), text, &[], palette))
                    .into_any_element()
            }
            Content::Code { text, part, .. } => {
                let is_long = text.text.lines().any(|line| line.len() > MAX_CODE_LINE);
                let spans = self.code.spans(index);
                let code = self.text((index, 0), text, spans, palette);
                framed(*part, palette)
                    .id(("code", index))
                    .bg(palette.bg_elevated)
                    .px(px(12. * zoom))
                    .when(part.first, |d| d.pt(px(10. * zoom)))
                    .when(part.last, |d| d.pb(px(10. * zoom)))
                    .font_family(palette.mono)
                    .text_size(px(13. * zoom))
                    .line_height(px(20. * zoom))
                    .map(|d| {
                        if is_long {
                            return d.child(code);
                        }
                        d.whitespace_nowrap()
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .child(div().flex().child(div().flex_none().child(code)))
                    })
                    .into_any_element()
            }
            Content::Table {
                align,
                shares,
                rows,
                part,
            } => {
                let mut cell = 0;
                framed(*part, palette)
                    .overflow_hidden()
                    .children(rows.iter().enumerate().map(|(row, cells)| {
                        let is_heading = part.first && row == 0;
                        let line = div()
                            .flex()
                            .when(is_heading, |d| {
                                d.bg(palette.bg_elevated)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                            })
                            .when(!is_heading, |d| {
                                d.border_t_1().border_color(palette.border_subtle)
                            });
                        line.children(cells.iter().enumerate().map(|(column, text)| {
                            let text = self.text((index, cell), text, &[], palette);
                            cell += 1;
                            let share = shares.get(column).copied().unwrap_or(0.);
                            div()
                                .w(gpui::relative(share))
                                .min_w_0()
                                .flex()
                                .px(px(10. * zoom))
                                .py(px(6. * zoom))
                                .when(column > 0, |d| {
                                    d.border_l_1().border_color(palette.border_subtle)
                                })
                                // Not `text_right`: the pointer finds text by its box.
                                .map(|d| match align.get(column) {
                                    Some(Alignment::Right) => d.justify_end(),
                                    Some(Alignment::Center) => d.justify_center(),
                                    _ => d,
                                })
                                .child(div().min_w_0().child(text))
                        }))
                    }))
                    .into_any_element()
            }
            Content::Pictures(pictures) => {
                let nested = INDENT * zoom * block.containers.len() as f32;
                let room = (self.column() - nested).max(40.);
                let shown: Vec<_> = pictures
                    .iter()
                    .enumerate()
                    .map(|(at, picture)| {
                        self.draw_picture((index, at), picture, room, palette, window, cx)
                    })
                    .collect();
                div()
                    .flex()
                    .flex_wrap()
                    .when(block.is_centered, |d| d.justify_center())
                    .items_end()
                    .gap(px(8.))
                    .children(shown)
                    .into_any_element()
            }
        }
    }

    fn draw_picture(
        &mut self,
        (block, at): (usize, usize),
        picture: &Picture,
        room: f32,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folder = self.source.parent().unwrap_or(&self.source).to_owned();
        let file = picture_file(&folder, &picture.address);
        // One that is not shown can still be opened.
        let mut link = picture.link.clone();
        let shown = match file {
            Some(file) => self.picture(file, block, window, cx),
            None => {
                let address = &picture.address;
                let is_web = address.starts_with("http:") || address.starts_with("https:");
                if is_web && link.is_none() {
                    link = Some(address.clone());
                }
                Shown::Failed(if is_web {
                    "on the web".into()
                } else {
                    "not a file near this document".into()
                })
            }
        };
        let fit = |[width, height]: [f32; 2]| {
            let wanted = picture.width.unwrap_or(width) * self.place.zoom;
            let wide = wanted.min(room).max(1.);
            (wide, (wide * height / width.max(1.)).max(1.))
        };
        let name = if picture.alt.is_empty() {
            let file = picture.address.rsplit('/').next().unwrap_or_default();
            file.split(['?', '#']).next().unwrap_or_default().to_owned()
        } else {
            picture.alt.replace('\n', " ")
        };
        let element = div()
            .id(gpui::ElementId::NamedInteger(
                format!("picture-{at}").into(),
                block as u64,
            ))
            .max_w_full()
            .role(gpui::Role::Image)
            .aria_label(name.clone());
        let element = match shown {
            Shown::Ready(image, size) => {
                let (width, height) = fit(size);
                element.child(img(image).w(px(width)).h(px(height)))
            }
            Shown::Loading(size) => {
                let (width, height) = size.map_or((room.min(160.), 60.), fit);
                element
                    .w(px(width))
                    .h(px(height))
                    .rounded_sm()
                    .bg(palette.bg_elevated)
            }
            Shown::Failed(reason) => element
                .px_2()
                .py(px(2.))
                .rounded_sm()
                .border_1()
                .border_color(palette.border_default)
                .text_size(px(12. * self.place.zoom))
                .text_color(palette.text_muted)
                .child(format!("Picture: {name} ({reason})")),
        };
        let Some(address) = link else {
            return element.into_any_element();
        };
        let for_keyboard = address.clone();
        element
            .tab_index(0)
            .role(gpui::Role::Link)
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(palette.focus))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event, window, cx| {
                if crate::activates(event) {
                    this.follow(&for_keyboard, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.follow(&address, window, cx)))
            .into_any_element()
    }

    /// A run of text with its styles, the matches of a search and the selection.
    fn text(
        &self,
        place: (usize, usize),
        text: &Text,
        colours: &[(Range<usize>, HighlightStyle)],
        palette: Palette,
    ) -> AnyElement {
        let (block, cell) = place;
        let marked = |wanted: Mark| {
            let ranges = text.marks.iter().filter(move |(_, mark)| *mark == wanted);
            merged(ranges.map(|(range, _)| range))
        };
        let code = marked(Mark::Code);
        let italic = marked(Mark::Italic);
        let link = HighlightStyle {
            color: Some(palette.accent_text.into()),
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(faded(palette.accent_text, 0.5).into()),
                wavy: false,
            }),
            ..Default::default()
        };
        let background = |colour: Rgba, alpha| HighlightStyle {
            background_color: Some(faded(colour, alpha).into()),
            ..Default::default()
        };
        let mut layers = vec![
            same(
                marked(Mark::Bold),
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
            ),
            same(
                italic.clone(),
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
            ),
            same(
                marked(Mark::Strike),
                HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                },
            ),
            same(code.clone(), background(palette.text_muted, 0.18)),
            same(merged(text.links.iter().map(|(range, _)| range)), link),
        ];
        let state = &self.text;
        if let Some(link) = state.link.and_then(|link| state.links.get(link))
            && (link.at.block, link.at.cell) == place
        {
            let range = link.at.byte..link.end;
            layers.push(vec![(range, background(palette.focus, 0.35))]);
        }
        let start = |at: &Position| (at.block, at.cell);
        let first = state.matches.partition_point(|(at, _)| start(at) < place);
        let matches = state.matches[first..]
            .iter()
            .enumerate()
            .take_while(|(_, (at, _))| start(at) == place)
            .map(|(offset, (at, length))| {
                let is_active = state.active == Some(first + offset);
                let alpha = if is_active { 0.6 } else { 0.25 };
                (at.byte..at.byte + length, background(palette.accent, alpha))
            });
        layers.push(matches.collect());
        if let Some((from, to)) = state.selected()
            && start(&from) <= place
            && start(&to) >= place
        {
            let begin = if start(&from) == place { from.byte } else { 0 };
            let end = if start(&to) == place {
                to.byte
            } else {
                text.text.len()
            };
            layers.push(vec![(begin..end, background(palette.focus, 0.4))]);
        }
        let styles = layers.into_iter().fold(colours.to_vec(), |styles, layer| {
            if layer.is_empty() {
                return styles;
            }
            overlay(&styles, &layer)
        });
        let slanted = match palette.font {
            blackbird::fonts::SANS => "Xcalibur Slant A",
            blackbird::fonts::PLEX_SANS => "Xcalibur Slant C",
            _ => "Xcalibur Slant B",
        };
        let mut fonts: Vec<(Range<usize>, gpui::SharedString)> = code
            .iter()
            .map(|range| (range.clone(), palette.mono.into()))
            .collect();
        // Code in italics stays upright, in its own font.
        for range in &italic {
            let mut start = range.start;
            for code in code.iter().filter(|code| code.end > range.start) {
                if code.start >= range.end {
                    break;
                }
                if start < code.start {
                    fonts.push((start..code.start, slanted.into()));
                }
                start = code.end;
            }
            if start < range.end {
                fonts.push((start..range.end, slanted.into()));
            }
        }
        fonts.sort_by_key(|(range, _)| range.start);
        let element = StyledText::new(text.text.clone())
            .with_highlights(styles)
            .with_font_family_overrides(fonts);
        let layout = element.layout().clone();
        let layouts = self.layouts.clone();
        div()
            .relative()
            .child(element)
            // Drawn after the text, when its layout has a place on screen.
            .child(
                canvas(
                    move |_, _, _| layouts.borrow_mut().insert((block, cell), layout),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0(),
            )
            .into_any_element()
    }
}

/// The frame around a code block or a table, open where another part of it follows.
fn framed(part: Part, palette: Palette) -> gpui::Div {
    div()
        .w_full()
        .border_l_1()
        .border_r_1()
        .border_color(palette.border_default)
        .when(part.first, |d| d.border_t_1().rounded_t(px(6.)))
        .when(part.last, |d| d.border_b_1().rounded_b(px(6.)))
}

fn gap(before: Option<&Block>, block: &Block, shared: usize) -> f32 {
    let Some(before) = before else { return 0. };
    let is_part = matches!(&block.content,
        Content::Code { part, .. } | Content::Table { part, .. } if !part.first);
    match &block.content {
        _ if is_part => 0.,
        Content::Heading(level, _) => {
            if *level <= 2 {
                26.
            } else {
                20.
            }
        }
        _ if block.tight && (before.tight || shared > 0) => 4.,
        _ => 14.,
    }
}

fn quote(kind: Option<BlockQuoteKind>, palette: Palette) -> (Option<&'static str>, Rgba) {
    match kind {
        None => (None, palette.border_strong),
        Some(BlockQuoteKind::Note) => (Some("Note"), palette.focus),
        Some(BlockQuoteKind::Tip) => (Some("Tip"), palette.progress_complete),
        Some(BlockQuoteKind::Important) => (Some("Important"), palette.accent),
        Some(BlockQuoteKind::Warning) => (Some("Warning"), palette.status_warn),
        Some(BlockQuoteKind::Caution) => (Some("Caution"), palette.status_error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_style_wins_where_two_overlap() {
        let style = |weight: f32| HighlightStyle {
            font_weight: Some(FontWeight(weight)),
            ..Default::default()
        };
        let under = [(0..4, style(1.)), (4..6, style(2.)), (9..12, style(3.))];
        let top = [(2..5, style(7.)), (12..13, style(8.))];
        let weights: Vec<_> = overlay(&under, &top)
            .into_iter()
            .map(|(range, style)| (range, style.font_weight.unwrap().0))
            .collect();
        let expected = [
            (0..2, 1.),
            (2..4, 7.),
            (4..5, 7.),
            (5..6, 2.),
            (9..12, 3.),
            (12..13, 8.),
        ];
        assert_eq!(weights, expected);
        assert!(overlay(&[], &[]).is_empty());
    }
}
