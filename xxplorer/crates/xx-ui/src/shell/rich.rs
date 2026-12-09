//! Rich previews (plan §6.10): syntax-highlighted code and rendered Markdown. Both are computed
//! off the UI thread from the text excerpt the preview loader already read; the views only
//! paint styled runs.

use std::ops::Range;
use std::sync::OnceLock;

use gpui::{FontStyle, FontWeight, HighlightStyle, Hsla, Rgba, SharedString};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle as SynFont, ThemeSet};
use syntect::parsing::SyntaxSet;

/// Lines highlighted per file; the rest of the excerpt stays plain.
const MAX_HIGHLIGHT_LINES: usize = 2_000;
/// Markdown blocks rendered per file.
const MAX_BLOCKS: usize = 2_000;

pub(super) type Spans = Vec<(Range<usize>, HighlightStyle)>;

pub(super) enum Rich {
    /// Per-line highlight runs (index-aligned with the excerpt's lines).
    Code(Vec<Spans>),
    Markdown(Vec<Block>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Inline {
    pub text: SharedString,
    pub marks: Vec<(Range<usize>, Mark)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Bold,
    Italic,
    Code,
    Link,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Block {
    Heading(u8, Inline),
    Paragraph(Inline),
    Item {
        depth: usize,
        marker: SharedString,
        text: Inline,
    },
    Code(Vec<SharedString>),
    Quote(Inline),
    Rule,
}

fn sets() -> &'static (SyntaxSet, ThemeSet) {
    static SETS: OnceLock<(SyntaxSet, ThemeSet)> = OnceLock::new();
    SETS.get_or_init(|| {
        (
            SyntaxSet::load_defaults_newlines(),
            ThemeSet::load_defaults(),
        )
    })
}

fn hsla(c: syntect::highlighting::Color) -> Hsla {
    Rgba {
        r: c.r as f32 / 255.,
        g: c.g as f32 / 255.,
        b: c.b as f32 / 255.,
        a: c.a as f32 / 255.,
    }
    .into()
}

/// Highlight `lines` by the file's extension (or its first line, e.g. a shebang). `None` for
/// plain text or unknown languages.
pub(super) fn highlight(lines: &[SharedString], file_name: &str, dark: bool) -> Option<Vec<Spans>> {
    let (ss, ts) = sets();
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or(file_name);
    let syntax = ss
        .find_syntax_by_extension(ext)
        .or_else(|| ss.find_syntax_by_first_line(lines.first()?.as_ref()))?;
    if syntax.name == "Plain Text" {
        return None;
    }
    let theme = &ts.themes[if dark {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    }];
    let mut h = HighlightLines::new(syntax, theme);
    let mut out = Vec::with_capacity(lines.len().min(MAX_HIGHLIGHT_LINES));
    for line in lines.iter().take(MAX_HIGHLIGHT_LINES) {
        let with_nl = format!("{line}\n");
        let regions = h.highlight_line(&with_nl, ss).ok()?;
        let mut spans = Vec::new();
        let mut at = 0;
        for (style, piece) in regions {
            let end = (at + piece.len()).min(line.len());
            if end > at {
                spans.push((
                    at..end,
                    HighlightStyle {
                        color: Some(hsla(style.foreground)),
                        font_weight: style
                            .font_style
                            .contains(SynFont::BOLD)
                            .then_some(FontWeight::BOLD),
                        font_style: style
                            .font_style
                            .contains(SynFont::ITALIC)
                            .then_some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            at += piece.len();
        }
        out.push(spans);
    }
    Some(out)
}

#[derive(Default)]
struct InlineBuf {
    text: String,
    marks: Vec<(Range<usize>, Mark)>,
    open: Vec<(usize, Mark)>,
}

impl InlineBuf {
    fn push(&mut self, s: &str, mark: Option<Mark>) {
        let start = self.text.len();
        self.text.push_str(s);
        if let Some(m) = mark {
            self.marks.push((start..self.text.len(), m));
        }
    }
    fn begin(&mut self, m: Mark) {
        self.open.push((self.text.len(), m));
    }
    fn end(&mut self, m: Mark) {
        if let Some(i) = self.open.iter().rposition(|(_, x)| *x == m) {
            let (start, _) = self.open.remove(i);
            if start < self.text.len() {
                self.marks.push((start..self.text.len(), m));
            }
        }
    }
    fn take(&mut self) -> Inline {
        let text = std::mem::take(&mut self.text);
        let trimmed = text.trim_end().len();
        let marks = std::mem::take(&mut self.marks)
            .into_iter()
            .filter_map(|(r, m)| (r.start < trimmed).then(|| (r.start..r.end.min(trimmed), m)))
            .collect();
        self.open.clear();
        Inline {
            text: text[..trimmed].to_string().into(),
            marks,
        }
    }
}

/// Parse Markdown into blocks the Quick Look view draws (CommonMark; no raw HTML).
pub(super) fn markdown(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut buf = InlineBuf::default();
    // Per open list: Some(next number) for ordered lists, None for bullets.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_marker: Option<SharedString> = None;
    let mut code: Option<String> = None;
    let mut quote = 0usize;
    let mut heading: Option<u8> = None;
    for event in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH) {
        if blocks.len() >= MAX_BLOCKS {
            break;
        }
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    _ => 4,
                })
            }
            Event::End(TagEnd::Heading(_)) => {
                blocks.push(Block::Heading(heading.take().unwrap_or(1), buf.take()))
            }
            Event::Start(Tag::List(start)) => {
                // A nested list: the parent item's own text comes first.
                if let Some(marker) = item_marker.take() {
                    blocks.push(Block::Item {
                        depth: lists.len().saturating_sub(1),
                        marker,
                        text: buf.take(),
                    });
                }
                lists.push(start)
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "•".to_string(),
                };
                item_marker = Some(marker.into());
            }
            Event::End(TagEnd::Item) => {
                let text = buf.take();
                if let Some(marker) = item_marker.take() {
                    blocks.push(Block::Item {
                        depth: lists.len().saturating_sub(1),
                        marker,
                        text,
                    });
                }
            }
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => {
                if item_marker.is_some() {
                    buf.push(" ", None); // a loose list item's paragraphs join
                } else if quote > 0 {
                    blocks.push(Block::Quote(buf.take()));
                } else {
                    blocks.push(Block::Paragraph(buf.take()));
                }
            }
            Event::Start(Tag::BlockQuote(_)) => quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote = quote.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => code = Some(String::new()),
            Event::End(TagEnd::CodeBlock) => {
                let text = code.take().unwrap_or_default();
                blocks.push(Block::Code(
                    text.trim_end_matches('\n')
                        .lines()
                        .map(|l| SharedString::from(l.replace('\t', "    ")))
                        .collect(),
                ));
            }
            Event::Start(Tag::Emphasis) => buf.begin(Mark::Italic),
            Event::End(TagEnd::Emphasis) => buf.end(Mark::Italic),
            Event::Start(Tag::Strong) => buf.begin(Mark::Bold),
            Event::End(TagEnd::Strong) => buf.end(Mark::Bold),
            Event::Start(Tag::Link { .. }) => buf.begin(Mark::Link),
            Event::End(TagEnd::Link) => buf.end(Mark::Link),
            Event::Text(t) => match code.as_mut() {
                Some(c) => c.push_str(&t),
                None => buf.push(&t, None),
            },
            Event::Code(t) => buf.push(&t, Some(Mark::Code)),
            Event::SoftBreak | Event::HardBreak => buf.push(" ", None),
            Event::Rule => blocks.push(Block::Rule),
            // Images keep their alt text; raw HTML is shown as nothing.
            _ => {}
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_is_highlighted_with_several_colours() {
        let lines: Vec<SharedString> = ["fn main() {", "    let x = \"hi\"; // note", "}"]
            .map(SharedString::from)
            .to_vec();
        let spans = highlight(&lines, "main.rs", true).unwrap();
        assert_eq!(spans.len(), 3);
        let colours: std::collections::HashSet<String> = spans[1]
            .iter()
            .map(|(_, s)| format!("{:?}", s.color))
            .collect();
        assert!(colours.len() >= 3, "keyword, string and comment differ");
        // Ranges stay within each line.
        for (line, s) in lines.iter().zip(&spans) {
            assert!(s.iter().all(|(r, _)| r.end <= line.len()));
        }
        assert!(highlight(&lines, "notes.txt", true).is_none());
        let sh: Vec<SharedString> = vec!["#!/bin/sh".into(), "echo hi".into()];
        assert!(
            highlight(&sh, "script", true).is_some(),
            "shebang detects the language"
        );
    }

    #[test]
    fn markdown_blocks_and_marks() {
        let md = "# Title\n\nSome **bold** and *it* with `code` and [a link](x).\n\n\
                  - one\n- two\n  1. nested\n\n> quoted\n\n```\nlet a = 1;\n```\n\n---\n";
        let b = markdown(md);
        assert_eq!(
            b[0],
            Block::Heading(
                1,
                Inline {
                    text: "Title".into(),
                    marks: vec![]
                }
            )
        );
        let Block::Paragraph(p) = &b[1] else {
            panic!("{:?}", b[1])
        };
        assert_eq!(p.text.as_ref(), "Some bold and it with code and a link.");
        let marks: Vec<Mark> = p.marks.iter().map(|(_, m)| *m).collect();
        assert_eq!(marks, [Mark::Bold, Mark::Italic, Mark::Code, Mark::Link]);
        assert_eq!(&p.text[p.marks[0].0.clone()], "bold");
        assert!(matches!(&b[2], Block::Item { depth: 0, marker, .. } if marker.as_ref() == "•"));
        assert!(matches!(&b[4], Block::Item { depth: 1, marker, .. } if marker.as_ref() == "1."));
        assert!(matches!(&b[5], Block::Quote(q) if q.text.as_ref() == "quoted"));
        assert_eq!(b[6], Block::Code(vec!["let a = 1;".into()]));
        assert_eq!(b[7], Block::Rule);
    }
}
