//! Colours for code blocks, worked out after the document is on screen.
use std::{collections::HashMap, ops::Range, sync::OnceLock};

use gpui::{AppContext, Context, FontStyle, FontWeight, HighlightStyle, Rgba};
use syntect::{
    easy::HighlightLines,
    highlighting::{FontStyle as SyntaxStyle, ThemeSet},
    parsing::SyntaxSet,
};
use xview_core::markdown::{Content, Document};

use super::MarkdownReader;

/// Code beyond this much keeps one colour.
const MAX_BYTES: usize = 512 << 10;

pub(super) type Spans = Vec<(Range<usize>, HighlightStyle)>;

#[derive(Default)]
pub(super) struct Colours {
    /// The appearance they are for.
    is_dark: Option<bool>,
    blocks: HashMap<usize, Spans>,
}

impl Colours {
    pub fn spans(&self, block: usize) -> &[(Range<usize>, HighlightStyle)] {
        self.blocks.get(&block).map_or(&[], Vec::as_slice)
    }
}

impl MarkdownReader {
    pub(super) fn colour_code(&mut self, is_dark: bool, cx: &mut Context<Self>) {
        if self.code.is_dark == Some(is_dark) {
            return;
        }
        self.code.is_dark = Some(is_dark);
        let document = self.document.clone();
        let generation = self.generation;
        let work = cx.background_spawn(async move { colours(&document, is_dark) });
        cx.spawn(async move |this, cx| {
            let blocks = work.await;
            let _ = this.update(cx, |reader, cx| {
                if generation == reader.generation && reader.code.is_dark == Some(is_dark) {
                    reader.code.blocks = blocks;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn colours(document: &Document, is_dark: bool) -> HashMap<usize, Spans> {
    static SETS: OnceLock<(SyntaxSet, ThemeSet)> = OnceLock::new();
    let mut out = HashMap::new();
    let mut lines: Option<HighlightLines> = None;
    let mut left = MAX_BYTES;
    for (index, block) in document.blocks.iter().enumerate() {
        let Content::Code {
            language,
            text,
            part,
        } = &block.content
        else {
            continue;
        };
        if language.is_empty() {
            continue;
        }
        let Some(rest) = left.checked_sub(text.text.len()) else {
            break;
        };
        left = rest;
        let (syntaxes, themes) = SETS.get_or_init(|| {
            (
                SyntaxSet::load_defaults_newlines(),
                ThemeSet::load_defaults(),
            )
        });
        if part.first {
            let theme = if is_dark {
                "base16-ocean.dark"
            } else {
                "InspiredGitHub"
            };
            lines = syntaxes
                .find_syntax_by_token(alias(language))
                .map(|syntax| HighlightLines::new(syntax, &themes.themes[theme]));
        }
        let Some(lines) = &mut lines else { continue };
        let mut spans = Spans::new();
        let mut at = 0;
        for line in text.text.split('\n') {
            let end = at + line.len();
            let whole = format!("{line}\n");
            let Ok(pieces) = lines.highlight_line(&whole, syntaxes) else {
                break;
            };
            for (style, piece) in pieces {
                let to = (at + piece.len()).min(end);
                if to > at {
                    spans.push((at..to, highlight(style)));
                }
                at = to;
            }
            at = end + 1;
        }
        out.insert(index, spans);
    }
    out
}

/// Names that people use for a language and syntect does not know.
fn alias(language: &str) -> &str {
    match language.to_ascii_lowercase().as_str() {
        "shell" | "console" | "shell-session" | "zsh" => "sh",
        "jsonc" | "json5" => "json",
        "typescript" | "ts" | "tsx" | "jsx" => "js",
        "c++" => "cpp",
        "golang" => "go",
        _ => language,
    }
}

fn highlight(style: syntect::highlighting::Style) -> HighlightStyle {
    let colour = style.foreground;
    let part = |value: u8| f32::from(value) / 255.;
    HighlightStyle {
        color: Some(
            Rgba {
                r: part(colour.r),
                g: part(colour.g),
                b: part(colour.b),
                a: part(colour.a),
            }
            .into(),
        ),
        font_weight: style
            .font_style
            .contains(SyntaxStyle::BOLD)
            .then_some(FontWeight::BOLD),
        font_style: style
            .font_style
            .contains(SyntaxStyle::ITALIC)
            .then_some(FontStyle::Italic),
        ..Default::default()
    }
}
