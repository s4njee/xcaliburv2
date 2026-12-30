use std::{collections::HashMap, ops::Range};

use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};

use super::{
    Alignment, Block, CODE_LINES, Container, ContainerKind, Content, Document, Heading, MAX_BLOCKS,
    Mark, Marker, PARAGRAPH_BYTES, Part, Picture, TABLE_ROWS, Text,
    html::{self, Piece, attribute},
};

pub(super) fn parse(source: &str) -> Document {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_GFM;
    let mut builder = Builder::default();
    for event in Parser::new_ext(source, options) {
        if builder.document.blocks.len() >= MAX_BLOCKS {
            builder.document.is_cut = true;
            break;
        }
        builder.event(event);
    }
    builder.finish();
    builder.document
}

#[derive(Default)]
struct Builder {
    document: Document,
    slugs: HashMap<String, usize>,
    containers: Vec<Container>,
    next_container: usize,
    /// Markers whose first block is still to come.
    markers: Vec<(usize, Marker)>,
    lists: Vec<Option<u64>>,
    text: Text,
    open_marks: Vec<(usize, Mark)>,
    open_links: Vec<(usize, String)>,
    pictures: Vec<Picture>,
    /// The picture whose description is being read, and the pictures nested in it.
    picture: Option<(Picture, usize)>,
    heading: Option<u8>,
    in_paragraph: bool,
    code: Option<(String, String)>,
    html: Option<String>,
    /// HTML blocks that are open, and whether each centers what is in it.
    aligned: Vec<(String, bool)>,
    table: Option<(Vec<Alignment>, Vec<Vec<Text>>)>,
    /// Names from HTML that the next block answers to.
    anchors: Vec<String>,
}

impl Builder {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                if let Some((_, code)) = &mut self.code {
                    code.push_str(&text);
                } else {
                    self.push(&text);
                }
            }
            Event::Code(text) => {
                self.open_marks.push((self.text.text.len(), Mark::Code));
                self.push(&text);
                self.close_mark(Mark::Code);
            }
            Event::Html(text) => match &mut self.html {
                Some(html) => html.push_str(&text),
                None => self.html(&text, true),
            },
            Event::InlineHtml(text) => self.html(&text, false),
            Event::SoftBreak => self.push(" "),
            Event::HardBreak => self.push("\n"),
            Event::Rule => {
                self.flush();
                self.block(Content::Rule);
            }
            Event::FootnoteReference(label) => {
                let start = self.text.text.len();
                self.push(&format!("[{label}]"));
                let link = (
                    start..self.text.text.len(),
                    format!("#{}", footnote(&label)),
                );
                self.text.links.push(link);
            }
            Event::TaskListMarker(is_done) => {
                if let Some((_, marker)) = self.markers.last_mut() {
                    *marker = Marker::Task(is_done);
                }
            }
            // Only with an option that is off.
            Event::InlineMath(text) | Event::DisplayMath(text) => self.push(&text),
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                self.flush();
                self.in_paragraph = true;
            }
            Tag::Heading { level, .. } => {
                self.flush();
                self.heading = Some(level as u8);
            }
            Tag::BlockQuote(kind) => self.enter(ContainerKind::Quote(kind)),
            Tag::CodeBlock(kind) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split([' ', ',', '{'])
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::MetadataBlock(_) => self.code = Some(("yaml".into(), String::new())),
            Tag::HtmlBlock => {
                self.flush();
                self.html = Some(String::new());
            }
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        Marker::Number(*number - 1)
                    }
                    _ => Marker::Bullet,
                };
                self.enter(ContainerKind::Item);
                self.markers.push((self.containers.len() - 1, marker));
            }
            Tag::FootnoteDefinition(label) => {
                self.enter(ContainerKind::Item);
                self.anchors.push(footnote(&label));
                let marker = Marker::Footnote(label.into_string());
                self.markers.push((self.containers.len() - 1, marker));
            }
            Tag::Table(align) => {
                self.flush();
                self.table = Some((align, Vec::new()));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some((_, rows)) = &mut self.table {
                    rows.push(Vec::new());
                }
            }
            Tag::Emphasis => self.open_mark(Mark::Italic),
            Tag::Strong => self.open_mark(Mark::Bold),
            Tag::Strikethrough => self.open_mark(Mark::Strike),
            Tag::Link { dest_url, .. } => self.open_link(dest_url),
            Tag::Image { dest_url, .. } => match &mut self.picture {
                Some((_, nested)) => *nested += 1,
                None => {
                    let picture = Picture {
                        address: dest_url.into_string(),
                        alt: String::new(),
                        link: self.open_links.last().map(|(_, link)| link.clone()),
                        width: None,
                    };
                    self.picture = Some((picture, 0));
                }
            },
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                self.in_paragraph = false;
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.heading = None;
            }
            TagEnd::BlockQuote(_) => self.leave(),
            TagEnd::Item | TagEnd::FootnoteDefinition => {
                self.flush();
                let depth = self.containers.len();
                if self.markers.last().is_some_and(|(at, _)| at + 1 == depth) {
                    self.block(Content::Empty);
                }
                self.leave();
            }
            TagEnd::List(_) => drop(self.lists.pop()),
            TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => self.end_code(),
            TagEnd::HtmlBlock => {
                if let Some(html) = self.html.take() {
                    self.html(&html, true);
                    self.flush();
                    self.heading = None;
                    // These cannot hold the Markdown that follows.
                    self.aligned
                        .retain(|(name, _)| name != "p" && heading(name).is_none());
                }
            }
            TagEnd::TableCell => {
                let text = self.take(true);
                if let Some(row) = self.table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                    row.push(text);
                }
            }
            TagEnd::Table => self.end_table(),
            TagEnd::Emphasis => self.close_mark(Mark::Italic),
            TagEnd::Strong => self.close_mark(Mark::Bold),
            TagEnd::Strikethrough => self.close_mark(Mark::Strike),
            TagEnd::Link => self.close_link(),
            TagEnd::Image => match &mut self.picture {
                Some((_, nested)) if *nested > 0 => *nested -= 1,
                _ => {
                    if let Some((picture, _)) = self.picture.take() {
                        self.add_picture(picture);
                    }
                }
            },
            _ => {}
        }
    }

    fn finish(&mut self) {
        self.flush();
        // Only when the document was cut.
        self.end_code();
        self.end_table();
    }

    fn enter(&mut self, kind: ContainerKind) {
        self.flush();
        self.containers.push(Container {
            id: self.next_container,
            kind,
        });
        self.next_container += 1;
    }

    fn leave(&mut self) {
        self.flush();
        self.containers.pop();
        let depth = self.containers.len();
        self.markers.retain(|(at, _)| *at < depth);
    }

    fn block(&mut self, content: Content) {
        let index = self.document.blocks.len();
        for name in self.anchors.drain(..) {
            self.document.anchors.entry(name).or_insert(index);
        }
        if let Content::Heading(level, text) = &content {
            let slug = slug(&text.text);
            let count = self.slugs.entry(slug.clone()).or_default();
            let name = if *count == 0 {
                slug
            } else {
                format!("{slug}-{count}")
            };
            *count += 1;
            self.document.anchors.entry(name).or_insert(index);
            self.document.headings.push(Heading {
                block: index,
                level: *level,
                text: text.text.replace('\n', " "),
            });
        }
        let is_item = matches!(
            self.containers.last().map(|container| container.kind),
            Some(ContainerKind::Item)
        );
        self.document.blocks.push(Block {
            containers: self.containers.clone(),
            markers: std::mem::take(&mut self.markers),
            tight: is_item && !self.in_paragraph && !matches!(content, Content::Code { .. }),
            is_centered: self
                .aligned
                .last()
                .is_some_and(|(_, is_centered)| *is_centered),
            content,
        });
    }

    fn push(&mut self, text: &str) {
        if let Some((picture, _)) = &mut self.picture {
            picture.alt.push_str(text);
        } else if self.text.text.is_empty() || self.text.text.ends_with('\n') {
            self.text
                .text
                .push_str(text.trim_start_matches([' ', '\n']));
        } else {
            self.text.text.push_str(text);
        }
    }

    fn open_mark(&mut self, mark: Mark) {
        self.open_marks.push((self.text.text.len(), mark));
    }

    fn close_mark(&mut self, mark: Mark) {
        if let Some(index) = self.open_marks.iter().rposition(|(_, open)| *open == mark) {
            let (start, _) = self.open_marks.remove(index);
            self.text.marks.push((start..self.text.text.len(), mark));
        }
    }

    fn open_link(&mut self, address: CowStr) {
        self.open_links
            .push((self.text.text.len(), address.into_string()));
    }

    fn close_link(&mut self) {
        if let Some((start, address)) = self.open_links.pop() {
            self.text.links.push((start..self.text.text.len(), address));
        }
    }

    /// The text so far. Styles that are still open go on after it unless this `is_end`.
    fn take(&mut self, is_end: bool) -> Text {
        let mut text = std::mem::take(&mut self.text);
        let length = text.text.len();
        for (start, mark) in &mut self.open_marks {
            text.marks.push((std::mem::take(start)..length, *mark));
        }
        for (start, address) in &mut self.open_links {
            text.links
                .push((std::mem::take(start)..length, address.clone()));
        }
        if is_end {
            self.open_marks.clear();
            self.open_links.clear();
        }
        tidy(&mut text);
        text
    }

    fn flush(&mut self) {
        self.flush_text(true);
        self.flush_pictures();
    }

    fn flush_pictures(&mut self) {
        if !self.pictures.is_empty() {
            let pictures = std::mem::take(&mut self.pictures);
            self.block(Content::Pictures(pictures));
        }
    }

    fn flush_text(&mut self, is_end: bool) {
        let text = self.take(is_end);
        if text.text.is_empty() {
            return;
        }
        self.flush_pictures();
        if let Some(level) = self.heading {
            self.block(Content::Heading(level, text));
            return;
        }
        for piece in split(text) {
            self.block(Content::Paragraph(piece));
        }
    }

    fn add_picture(&mut self, picture: Picture) {
        if self.table.is_some() || self.heading.is_some() {
            // There is no room for it in a line, so its description stands in.
            let link = picture.link.is_none().then_some(picture.address);
            let start = self.text.text.len();
            self.push(if picture.alt.is_empty() {
                "Picture"
            } else {
                &picture.alt
            });
            if let Some(address) = link {
                self.text.links.push((start..self.text.text.len(), address));
            }
            return;
        }
        self.flush_text(false);
        self.pictures.push(picture);
    }

    fn end_code(&mut self) {
        let Some((language, code)) = self.code.take() else {
            return;
        };
        let code = code
            .strip_suffix('\n')
            .unwrap_or(&code)
            .replace('\t', "    ");
        let lines: Vec<&str> = code.split('\n').collect();
        let count = lines.len().div_ceil(CODE_LINES);
        for (index, lines) in lines.chunks(CODE_LINES).enumerate() {
            self.block(Content::Code {
                language: language.clone(),
                text: Text {
                    text: lines.join("\n"),
                    ..Default::default()
                },
                part: Part {
                    first: index == 0,
                    last: index + 1 == count,
                },
            });
        }
    }

    fn end_table(&mut self) {
        let Some((align, rows)) = self.table.take() else {
            return;
        };
        // The least width, and room for the space around the text.
        let mut widths = vec![6_usize; align.len()];
        for row in &rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.text.chars().count().min(48) + 4);
            }
        }
        let total = widths.iter().sum::<usize>().max(1) as f32;
        let shares: Vec<f32> = widths.iter().map(|&width| width as f32 / total).collect();
        let count = rows.len().div_ceil(TABLE_ROWS);
        let mut rows = rows.into_iter();
        for index in 0..count {
            self.block(Content::Table {
                align: align.clone(),
                shares: shares.clone(),
                rows: rows.by_ref().take(TABLE_ROWS).collect(),
                part: Part {
                    first: index == 0,
                    last: index + 1 == count,
                },
            });
        }
    }

    fn html(&mut self, source: &str, is_block: bool) {
        for piece in html::pieces(source) {
            match piece {
                Piece::Text(text) if is_block => {
                    let words = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                    let has_space = |at: Option<char>| at.is_some_and(|c| c.is_ascii_whitespace());
                    if has_space(text.chars().next()) && !self.text.text.ends_with([' ', '\n']) {
                        self.push(" ");
                    }
                    self.push(&words);
                    if !words.is_empty() && has_space(text.chars().last()) {
                        self.push(" ");
                    }
                }
                Piece::Text(text) => self.push(&text),
                Piece::Open(name, attributes) => self.open_tag(&name, &attributes, is_block),
                Piece::Close(name) => self.close_tag(&name, is_block),
            }
        }
    }

    fn open_tag(&mut self, name: &str, attributes: &[(String, String)], is_block: bool) {
        for key in ["id", "name"] {
            if let Some(value) = attribute(attributes, key).filter(|value| !value.is_empty()) {
                self.anchors.push(value.to_owned());
            }
        }
        match name {
            "br" => self.push("\n"),
            "img" => {
                if let Some(address) = attribute(attributes, "src") {
                    let width = attribute(attributes, "width")
                        .and_then(|width| width.trim_end_matches("px").parse::<f32>().ok())
                        .filter(|width| (1. ..=10_000.).contains(width));
                    self.add_picture(Picture {
                        address: address.to_owned(),
                        alt: attribute(attributes, "alt").unwrap_or_default().to_owned(),
                        link: self.open_links.last().map(|(_, link)| link.clone()),
                        width,
                    });
                }
            }
            "a" => {
                if let Some(address) = attribute(attributes, "href") {
                    self.open_link(address.to_owned().into());
                }
            }
            "hr" if is_block => {
                self.flush();
                self.block(Content::Rule);
            }
            _ => {
                if let Some(mark) = mark(name) {
                    self.open_mark(mark);
                } else if is_block && is_block_tag(name) {
                    self.flush();
                    self.heading = heading(name);
                    let align = attribute(attributes, "align");
                    let is_centered = match align {
                        Some(align) => align.eq_ignore_ascii_case("center"),
                        None => name == "center" || self.aligned.last().is_some_and(|(_, on)| *on),
                    };
                    self.aligned.push((name.to_owned(), is_centered));
                    if name == "li" {
                        self.push("• ");
                    }
                } else if is_block && matches!(name, "td" | "th") && !self.text.text.is_empty() {
                    self.push("  ");
                }
            }
        }
    }

    fn close_tag(&mut self, name: &str, is_block: bool) {
        if name == "a" {
            self.close_link();
        } else if let Some(mark) = mark(name) {
            self.close_mark(mark);
        } else if is_block && is_block_tag(name) {
            self.flush();
            self.heading = None;
            if let Some(at) = self.aligned.iter().rposition(|(open, _)| open == name) {
                self.aligned.truncate(at);
            }
        }
    }
}

fn mark(tag: &str) -> Option<Mark> {
    Some(match tag {
        "b" | "strong" | "summary" => Mark::Bold,
        "i" | "em" => Mark::Italic,
        "s" | "del" | "strike" => Mark::Strike,
        "code" | "kbd" | "samp" | "tt" => Mark::Code,
        _ => return None,
    })
}

fn heading(tag: &str) -> Option<u8> {
    let level = tag.strip_prefix('h')?.parse().ok()?;
    (1..=6).contains(&level).then_some(level)
}

fn is_block_tag(tag: &str) -> bool {
    heading(tag).is_some()
        || matches!(
            tag,
            "p" | "div"
                | "center"
                | "section"
                | "ul"
                | "ol"
                | "li"
                | "dl"
                | "dt"
                | "dd"
                | "table"
                | "tr"
                | "details"
                | "blockquote"
                | "pre"
                | "header"
                | "footer"
        )
}

fn footnote(label: &str) -> String {
    format!("xview-footnote-{}", label.to_lowercase())
}

/// The name GitHub gives a heading, so that links between sections work.
fn slug(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Trim the end, find plain web addresses, and put the styles in order.
fn tidy(text: &mut Text) {
    text.text.truncate(text.text.trim_end().len());
    let length = text.text.len();
    let fit = |range: &mut Range<usize>| {
        range.end = range.end.min(length);
        range.start < range.end
    };
    text.marks.retain_mut(|(range, _)| fit(range));
    text.links.retain_mut(|(range, _)| fit(range));
    text.links.sort_by_key(|(range, _)| range.start);
    let mut plain = web_addresses(&text.text);
    plain.retain(|range| {
        let is_apart = |other: &Range<usize>| other.end <= range.start || other.start >= range.end;
        let code = text.marks.iter().filter(|(_, mark)| *mark == Mark::Code);
        text.links.iter().all(|(link, _)| is_apart(link))
            && code.into_iter().all(|(c, _)| is_apart(c))
    });
    for range in plain {
        let address = text.text[range.clone()].to_owned();
        text.links.push((range, address));
    }
    text.links.sort_by_key(|(range, _)| range.start);
    text.marks.sort_by_key(|(range, _)| range.start);
}

fn web_addresses(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("http") {
        let start = from + at;
        from = start + 4;
        let rest = &text[start..];
        let is_word = text[..start].ends_with(|c: char| c.is_alphanumeric());
        let Some(prefix) = ["http://", "https://"]
            .iter()
            .find(|p| rest.starts_with(**p))
        else {
            continue;
        };
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
            .unwrap_or(rest.len());
        let mut address = &rest[..end];
        loop {
            let trimmed = address.trim_end_matches(['.', ',', ':', ';', '!', '?', '\'', '*', '_']);
            let count = |c| trimmed.matches(c).count();
            let is_open = trimmed.ends_with(')') && count(')') > count('(');
            let next = if is_open {
                &trimmed[..trimmed.len() - 1]
            } else {
                trimmed
            };
            if next.len() == address.len() {
                break;
            }
            address = next;
        }
        if !is_word && address.len() > prefix.len() {
            found.push(start..start + address.len());
            from = start + address.len();
        }
    }
    found
}

/// Cut a very long paragraph between words.
fn split(mut text: Text) -> Vec<Text> {
    let mut out = Vec::new();
    while text.text.len() > PARAGRAPH_BYTES * 2 {
        let near = text.text.floor_char_boundary(PARAGRAPH_BYTES);
        let at = text.text[..near]
            .rfind([' ', '\n'])
            .filter(|at| *at > 0)
            .unwrap_or(near);
        let rest = text.text.split_off(at);
        let skipped = rest.len() - rest.trim_start().len();
        let after = Text {
            marks: later(&mut text.marks, at, skipped),
            links: later(&mut text.links, at, skipped),
            text: rest.trim_start().to_owned(),
        };
        out.push(std::mem::replace(&mut text, after));
    }
    out.push(text);
    out
}

/// Take the styles from `at` on, and count them from there.
fn later<T: Clone>(
    styles: &mut Vec<(Range<usize>, T)>,
    at: usize,
    skipped: usize,
) -> Vec<(Range<usize>, T)> {
    let start = at + skipped;
    let after = styles
        .iter()
        .filter(|(range, _)| range.end > start)
        .map(|(range, style)| {
            let range = range.start.max(start) - start..range.end - start;
            (range, style.clone())
        })
        .collect();
    styles.retain_mut(|(range, _)| {
        range.end = range.end.min(at);
        range.start < range.end
    });
    after
}
