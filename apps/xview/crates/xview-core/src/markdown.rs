//! A Markdown document as a flat list of blocks that a viewer can draw one at a time.
//! Nothing here reads a file or the network.
use std::{collections::HashMap, ops::Range};

mod html;
mod parse;
mod target;
#[cfg(test)]
mod tests;

pub use pulldown_cmark::{Alignment, BlockQuoteKind};
pub use target::{Target, picture_file, target};

pub const MAX_BYTES: u64 = 16 << 20;
/// Longer documents are cut and say so.
const MAX_BLOCKS: usize = 100_000;
/// Long code blocks, tables and paragraphs become several blocks, so each stays quick to lay out.
const CODE_LINES: usize = 100;
const TABLE_ROWS: usize = 40;
const PARAGRAPH_BYTES: usize = 8 << 10;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
}

/// A run of text with its styles. The ranges are in bytes, sorted by their start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
    pub links: Vec<(Range<usize>, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContainerKind {
    Quote(Option<BlockQuoteKind>),
    Item,
}

/// A quote or a list item around a block. Blocks in the same one share its `id`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Container {
    pub id: usize,
    pub kind: ContainerKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Marker {
    Bullet,
    Number(u64),
    Task(bool),
    Footnote(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub address: String,
    pub alt: String,
    pub link: Option<String>,
    pub width: Option<f32>,
}

/// Where a block lies in the code block or table that it is part of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub first: bool,
    pub last: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// A list item without text.
    Empty,
    Heading(u8, Text),
    Paragraph(Text),
    Code {
        language: String,
        text: Text,
        part: Part,
    },
    Table {
        align: Vec<Alignment>,
        /// Each column's share of the width. They add up to 1.
        shares: Vec<f32>,
        rows: Vec<Vec<Text>>,
        /// The heading is the first row of the first part.
        part: Part,
    },
    /// Pictures side by side.
    Pictures(Vec<Picture>),
    Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub containers: Vec<Container>,
    /// List markers that begin here, with the index of their container.
    pub markers: Vec<(usize, Marker)>,
    /// Part of a list whose items have no space between them.
    pub tight: bool,
    /// HTML asked for it to be in the middle.
    pub is_centered: bool,
    pub content: Content,
}

impl Block {
    pub fn texts(&self) -> impl Iterator<Item = &Text> {
        let (one, rows) = match &self.content {
            Content::Heading(_, text) | Content::Paragraph(text) | Content::Code { text, .. } => {
                (Some(text), &[][..])
            }
            Content::Table { rows, .. } => (None, &rows[..]),
            Content::Empty | Content::Pictures(_) | Content::Rule => (None, &[][..]),
        };
        one.into_iter().chain(rows.iter().flatten())
    }

    pub fn text(&self, cell: usize) -> Option<&Text> {
        self.texts().nth(cell)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    pub block: usize,
    pub level: u8,
    pub text: String,
}

/// A place in the text. In a table, `cell` counts the cells row by row.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position {
    pub block: usize,
    pub cell: usize,
    pub byte: usize,
}

#[derive(Debug, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub headings: Vec<Heading>,
    anchors: HashMap<String, usize>,
    pub is_cut: bool,
}

impl Document {
    pub fn parse(source: &str) -> Self {
        parse::parse(source)
    }

    /// Decode a file. Text that isn't valid is shown with replacement characters.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let units = |bytes: &[u8], unit: fn([u8; 2]) -> u16| -> String {
            let units = bytes.as_chunks::<2>().0.iter().map(|&pair| unit(pair));
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        };
        let text = match bytes {
            [0xff, 0xfe, rest @ ..] => units(rest, u16::from_le_bytes),
            [0xfe, 0xff, rest @ ..] => units(rest, u16::from_be_bytes),
            [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
            _ => String::from_utf8_lossy(bytes).into_owned(),
        };
        Self::parse(&text.replace("\r\n", "\n").replace('\r', "\n"))
    }

    /// The block that `#name` in a link means.
    pub fn anchor(&self, name: &str) -> Option<usize> {
        let name = percent_encoding::percent_decode_str(name).decode_utf8_lossy();
        self.anchors
            .get(name.as_ref())
            .or_else(|| self.anchors.get(&name.to_lowercase()))
            .copied()
            .or_else(|| (name.is_empty() || name == "top").then_some(0))
    }

    /// The last position in the document.
    pub fn end(&self) -> Position {
        self.blocks
            .iter()
            .enumerate()
            .rev()
            .find_map(|(block, content)| {
                let (cell, text) = content.texts().enumerate().last()?;
                Some(Position {
                    block,
                    cell,
                    byte: text.text.len(),
                })
            })
            .unwrap_or_default()
    }

    /// The text between two positions as a person would type it, without the Markdown marks.
    pub fn copy(&self, from: Position, to: Position) -> String {
        let mut out = String::new();
        let mut last_block: Option<usize> = None;
        for (index, block) in self.blocks.iter().enumerate() {
            if index < from.block || index > to.block {
                continue;
            }
            let columns = match &block.content {
                Content::Table { align, .. } => align.len().max(1),
                _ => 1,
            };
            for (cell, text) in block.texts().enumerate() {
                let start = if (index, cell) == (from.block, from.cell) {
                    from.byte
                } else if (index, cell) < (from.block, from.cell) {
                    continue;
                } else {
                    0
                };
                let end = if (index, cell) == (to.block, to.cell) {
                    to.byte
                } else if (index, cell) > (to.block, to.cell) {
                    break;
                } else {
                    text.text.len()
                };
                match last_block {
                    Some(last) if last == index => {
                        out.push(if cell % columns == 0 { '\n' } else { '\t' });
                    }
                    Some(last) => {
                        let is_joined = block.tight && self.blocks[last].tight
                            || matches!(&block.content,
                                Content::Code { part, .. } | Content::Table { part, .. }
                                if !part.first);
                        out.push_str(if is_joined { "\n" } else { "\n\n" });
                    }
                    None => {}
                }
                last_block = Some(index);
                if cell == 0 && start == 0 {
                    if !block.markers.is_empty() {
                        let is_item = |c: &&Container| c.kind == ContainerKind::Item;
                        let depth = block.containers.iter().filter(is_item).count();
                        out.push_str(&"  ".repeat(depth - block.markers.len()));
                    }
                    for (_, marker) in &block.markers {
                        out.push_str(&marker.label());
                        out.push(' ');
                    }
                }
                out.push_str(text.text.get(start..end).unwrap_or_default());
            }
        }
        out
    }

    /// Every place that holds `query`, ignoring case, up to `limit`.
    pub fn find(&self, query: &str, limit: usize) -> Vec<(Position, usize)> {
        let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        let mut lower = Vec::new();
        for (block, content) in self.blocks.iter().enumerate() {
            for (cell, text) in content.texts().enumerate() {
                lower.clear();
                lower.extend(text.text.char_indices().flat_map(|(byte, c)| {
                    // A line break in the document is a space to the reader.
                    let c = if c == '\n' { ' ' } else { c };
                    c.to_lowercase()
                        .map(move |c| (byte, byte + c.len_utf8(), c))
                }));
                let mut at = 0;
                while at + query.len() <= lower.len() {
                    let hit = &lower[at..at + query.len()];
                    if !hit.iter().map(|&(_, _, c)| c).eq(query.iter().copied()) {
                        at += 1;
                        continue;
                    }
                    let byte = hit[0].0;
                    // The original character's end, which lower case may have changed.
                    let end = hit[hit.len() - 1].0;
                    let end = end + text.text[end..].chars().next().map_or(0, char::len_utf8);
                    found.push((Position { block, cell, byte }, end - byte));
                    if found.len() == limit {
                        return found;
                    }
                    at += query.len();
                }
            }
        }
        found
    }
}

impl Marker {
    pub fn label(&self) -> String {
        match self {
            Self::Bullet => "•".into(),
            Self::Number(number) => format!("{number}."),
            Self::Task(true) => "☑".into(),
            Self::Task(false) => "☐".into(),
            Self::Footnote(label) => format!("[{label}]"),
        }
    }
}
