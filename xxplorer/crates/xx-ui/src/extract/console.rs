//! The Extract dialog's console (plan-extract §4.2): a black, monospace, line-per-event log.
//! A virtualized list over a ring buffer of the last [`CAPACITY`] lines (the full log is on
//! disk); it follows the newest line until the user scrolls up, then offers "Jump to latest".

use std::collections::VecDeque;

use crate::scale::px;
use gpui::{
    App, Context, IntoElement, ParentElement, Render, ScrollStrategy, SharedString, Styled,
    UniformListScrollHandle, Window, div, prelude::*, uniform_list,
};

use crate::theme::palette;

/// Lines kept for display; older ones drop off (the log file keeps everything).
pub const CAPACITY: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Info,
    Ok,
    Skip,
    Warn,
    Error,
    /// Output of an external tool (7-Zip, unrar), verbatim.
    Tool,
}

impl Tag {
    pub fn label(self) -> &'static str {
        match self {
            Tag::Info => "info",
            Tag::Ok => "ok",
            Tag::Skip => "skip",
            Tag::Warn => "warn",
            Tag::Error => "error",
            Tag::Tool => "tool",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub tag: Tag,
    pub text: SharedString,
    pub size: Option<SharedString>,
}

impl Line {
    /// The line as written to the log file and copied to the clipboard.
    pub fn plain(&self) -> String {
        match &self.size {
            Some(size) => format!("{:<5} {}  {size}", self.tag.label(), self.text),
            None => format!("{:<5} {}", self.tag.label(), self.text),
        }
    }
}

pub struct Console {
    lines: VecDeque<Line>,
    /// Lines ever pushed (more than `lines.len()` once the buffer wraps).
    pushed: u64,
    follow: bool,
    scroll: UniformListScrollHandle,
}

impl Console {
    pub fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            pushed: 0,
            follow: true,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub fn push(&mut self, line: Line) {
        if self.lines.len() == CAPACITY {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.pushed += 1;
    }

    /// After a batch of pushes: keep the newest line in view while following.
    pub fn settle(&mut self, cx: &mut Context<Self>) {
        if self.follow && !self.lines.is_empty() {
            self.scroll
                .scroll_to_item(self.lines.len() - 1, ScrollStrategy::Bottom);
        }
        cx.notify();
    }

    pub fn lines(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.pushed - self.lines.len() as u64
    }

    /// The first error, to scroll to when the job fails.
    pub fn first_error(&self) -> Option<usize> {
        self.lines.iter().position(|l| l.tag == Tag::Error)
    }

    pub fn show(&mut self, ix: usize, cx: &mut Context<Self>) {
        // Showing the newest line is following.
        self.follow = ix + 1 == self.lines.len();
        self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        cx.notify();
    }

    /// The buffered lines as text, for Copy log.
    pub fn text(&self) -> String {
        let mut s = String::new();
        if self.dropped() > 0 {
            s.push_str(&format!(
                "… {} earlier lines are in the log file\n",
                self.dropped()
            ));
        }
        for l in &self.lines {
            s.push_str(&l.plain());
            s.push('\n');
        }
        s
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.settle(cx);
    }
}

impl Default for Console {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for Console {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let c = p.console;
        let first_error = self.first_error();
        // Rows are built for the visible range only, reading the buffer in place (no copy of
        // 50,000 lines per frame).
        let this = cx.entity();
        let list = uniform_list(
            "console-lines",
            self.lines.len(),
            move |range, _, cx: &mut App| {
                let console = this.read(cx);
                range
                    .filter_map(|i| console.lines.get(i).map(|l| (i, l.clone())))
                    .map(|(i, l)| {
                        let tag_color = match l.tag {
                            Tag::Info | Tag::Tool => c.muted,
                            Tag::Ok => c.ok,
                            Tag::Skip | Tag::Warn => c.warn,
                            Tag::Error => c.error,
                        };
                        let mut row = div()
                            .id(i)
                            .role(gpui::Role::Label)
                            .aria_value(l.plain())
                            .flex()
                            .gap(px(8.))
                            .h(px(18.))
                            .px(px(4.))
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .w(px(40.))
                                    .flex_none()
                                    .text_color(tag_color)
                                    .child(l.tag.label()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_color(if l.tag == Tag::Info { c.muted } else { c.text })
                                    .child(l.text.clone()),
                            )
                            .children(
                                l.size
                                    .clone()
                                    .map(|s| div().flex_none().text_color(c.muted).child(s)),
                            );
                        if Some(i) == first_error {
                            // The first error stands out (the design: error at 15 % behind it).
                            row = row.bg(c.error.opacity(0.15)).rounded(p.corner(3.));
                        }
                        row
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .size_full();
        let following = self.follow;
        div()
            .id("console")
            .role(gpui::Role::Log)
            .aria_label("Extraction log")
            .relative()
            .h(px(260.))
            .w_full()
            .bg(c.background)
            .rounded(p.corner(8.))
            .p(px(8.))
            .font_family(crate::theme::mono())
            .text_size(px(12.))
            .line_height(px(18.))
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, _, cx| {
                // Scrolling up stops following; the chip brings it back.
                if e.delta.pixel_delta(px(18.)).y > px(0.) {
                    this.follow = false;
                    cx.notify();
                }
            }))
            .child(list)
            .when(!following, |d| {
                d.child(
                    div()
                        .id("console-jump")
                        .absolute()
                        .right(px(10.))
                        .bottom(px(8.))
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(p.corner(12.))
                        .bg(c.muted.opacity(0.35))
                        .text_color(c.text)
                        .font_family(palette(cx).font)
                        .cursor_pointer()
                        .child("Jump to latest ↓")
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
                )
            })
    }
}
