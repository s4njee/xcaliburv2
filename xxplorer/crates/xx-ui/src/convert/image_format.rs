//! Blackbird's Format controls, backed by the exact codec settings the worker uses.
use gpui::{App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::{
    checkbox::Checkbox,
    segmented_control::{Item, SegmentedControl},
};
use xx_convert::{BitDepth, Chroma, Format, ImageEncoding, ImageJob, Tools};

use super::{Choice, Convert, index_of};
use crate::{scale::px, theme::palette};

const LOSSY: &str = "lossy";
const LOSSLESS: &str = "lossless";
const KEEP_ALPHA: &str = "Keep transparency";
const PROGRESSIVE: &str = "Progressive";
const INTERLACED: &str = "Interlaced";
const HUFFMAN: &str = "Optimize Huffman tables";
const JPEG_RECOMPRESS: &str = "Lossless JPEG recompression for JPEG sources";
const DEFLATE: &str = "Deflate compression";

#[derive(Default)]
pub(super) struct FormatEditor {
    mode: Option<Entity<SegmentedControl>>,
    depth_map: Option<Entity<Checkbox>>,
    layers: Option<Entity<Checkbox>>,
}

fn depth_key(format: Format) -> &'static str {
    match format {
        Format::Avif => "AVIF bit depth",
        Format::Jxl => "JPEG XL bit depth",
        Format::Heic => "HEIC bit depth",
        Format::Png => "PNG bit depth",
        Format::Tiff => "TIFF bit depth",
        Format::Jpeg | Format::WebP => "8-bit",
    }
}

fn chroma_key(format: Format) -> &'static str {
    match format {
        Format::Jpeg => "JPEG chroma subsampling",
        Format::Avif => "AVIF chroma subsampling",
        Format::Heic => "HEIC chroma subsampling",
        _ => "Chroma subsampling",
    }
}

impl Convert {
    pub(super) fn configure_image_format(
        &mut self,
        job: &ImageJob,
        tools: &Tools,
        cx: &mut Context<Self>,
    ) {
        let opts = job.encoding;
        let mode = cx.new(|_| {
            SegmentedControl::new(
                "Compression mode",
                vec![Item::new(LOSSY, "Lossy"), Item::new(LOSSLESS, "Lossless")],
                Some(if job.lossless { LOSSLESS } else { LOSSY }.into()),
            )
        });
        self.fields
            .subscriptions
            .push(cx.observe(&mode, |_, _, cx| cx.notify()));
        self.format_editor = FormatEditor {
            mode: Some(mode),
            depth_map: Some(cx.new(|_| Checkbox::new("Keep depth map", false).disabled(true))),
            layers: Some(cx.new(|_| Checkbox::new("Keep layers", false).disabled(true))),
        };
        self.toggle(KEEP_ALPHA, opts.keep_alpha, cx);
        self.toggle(
            PROGRESSIVE,
            if matches!(job.format, Format::Jpeg | Format::Jxl) {
                opts.progressive(job.format)
            } else {
                true
            },
            cx,
        );
        self.toggle(
            INTERLACED,
            job.format == Format::Png && opts.progressive(Format::Png),
            cx,
        );
        self.toggle(HUFFMAN, opts.optimize_huffman, cx);
        self.toggle(JPEG_RECOMPRESS, opts.recompress_jpeg, cx);
        self.toggle(DEFLATE, opts.tiff_deflate, cx);
        self.slide("Quality", job.quality, 1, 100, cx);
        for format in Format::ALL {
            if let Some(key) = format.effort_label() {
                self.slide(key, job.effort, 0, 9, cx);
            }
            if format.depths().len() > 1 {
                let depth = if format == job.format {
                    opts.depth
                } else {
                    BitDepth::Auto
                };
                let choices = format
                    .depths()
                    .iter()
                    .map(|depth| Choice::enabled(depth.label()))
                    .collect();
                let index = format
                    .depths()
                    .iter()
                    .position(|d| *d == depth)
                    .unwrap_or_default();
                self.choose(depth_key(format), choices, index, cx);
            }
            if format.selectable_chroma() {
                let value = if format == job.format {
                    opts.chroma
                } else {
                    Chroma::Auto
                };
                let choices = Chroma::ALL
                    .into_iter()
                    .map(|chroma| {
                        if format == Format::Jpeg
                            && chroma == Chroma::Cs422
                            && !tools.jpeg_422_available()
                        {
                            Choice {
                                title: "4:2:2 · install ImageMagick".into(),
                                available: false,
                            }
                        } else {
                            Choice::enabled(chroma.label())
                        }
                    })
                    .collect();
                self.choose(
                    chroma_key(format),
                    choices,
                    index_of(Chroma::ALL, value),
                    cx,
                );
            }
        }
    }

    pub(super) fn image_lossless(&self, format: Format, cx: &App) -> bool {
        format.lossless_only()
            || (format.has_mode_switch()
                && self
                    .format_editor
                    .mode
                    .as_ref()
                    .is_some_and(|mode| mode.read(cx).value() == Some(LOSSLESS)))
    }

    pub(super) fn image_effort(&self, format: Format, cx: &App) -> u8 {
        format.effort_label().map_or_else(
            || {
                self.base
                    .as_ref()
                    .and_then(|base| match base {
                        xx_convert::Job::Image(image) => Some(image.effort),
                        _ => None,
                    })
                    .unwrap_or(6)
            },
            |key| self.value(key, cx),
        )
    }

    pub(super) fn read_image_encoding(
        &self,
        format: Format,
        lossless: bool,
        cx: &App,
    ) -> ImageEncoding {
        let progressive = match format {
            Format::Png if self.checked(INTERLACED) => Some(true),
            Format::Jpeg | Format::Jxl if !self.checked(PROGRESSIVE) => Some(false),
            _ => None,
        };
        ImageEncoding {
            depth: if format.depths().len() == 1 {
                BitDepth::Auto
            } else {
                format.depths()[self.choice(depth_key(format), cx)]
            },
            chroma: if !lossless && format.selectable_chroma() {
                Chroma::ALL[self.choice(chroma_key(format), cx)]
            } else {
                Chroma::Auto
            },
            keep_alpha: !matches!(format, Format::WebP | Format::Avif | Format::Png)
                || self.checked(KEEP_ALPHA),
            progressive,
            optimize_huffman: format != Format::Jpeg || self.checked(HUFFMAN),
            recompress_jpeg: format != Format::Jxl || self.checked(JPEG_RECOMPRESS),
            tiff_deflate: format != Format::Tiff || self.checked(DEFLATE),
        }
    }

    pub(super) fn render_image_format(&self, cx: &Context<Self>) -> impl IntoElement {
        let format = Format::ALL[self.choice("Format", cx)];
        let lossless = self.image_lossless(format, cx);
        let p = palette(cx);
        let chip = |label: &str| {
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .bg(p.surface)
                .rounded(p.corner(4.))
                .px(px(7.))
                .py(px(3.))
                .child(label.to_owned())
        };
        let small = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(text)
        };
        let checks = div()
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .when(
                matches!(format, Format::WebP | Format::Avif | Format::Png),
                |d| d.child(self.check(KEEP_ALPHA)),
            )
            .when(format == Format::Jpeg, |d| {
                d.child(self.check(PROGRESSIVE)).child(self.check(HUFFMAN))
            })
            .when(format == Format::Jxl, |d| {
                d.child(self.check(JPEG_RECOMPRESS))
                    .child(self.check(PROGRESSIVE))
            })
            .when(format == Format::Png, |d| d.child(self.check(INTERLACED)))
            .when(format == Format::Heic, |d| {
                d.child(self.format_editor.depth_map.as_ref().unwrap().clone())
            })
            .when(format == Format::Tiff, |d| {
                d.child(self.check(DEFLATE))
                    .child(self.format_editor.layers.as_ref().unwrap().clone())
            });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.pick_row("Format", cx))
            .when(format.has_mode_switch(), |d| {
                d.child(self.row(
                    "Compression",
                    self.format_editor.mode.as_ref().unwrap().clone(),
                    cx,
                ))
            })
            .when(!format.has_mode_switch(), |d| {
                d.child(self.row(
                    "Compression",
                    chip(if lossless {
                        "Lossless only"
                    } else {
                        "Lossy only"
                    }),
                    cx,
                ))
            })
            .when(!lossless, |d| d.child(self.slide_row("Quality", cx)))
            .when_some(format.effort_label(), |d, label| {
                d.child(
                    self.row(
                        label,
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().flex_1().child(self.fields.sliders[label].clone()))
                                    .child(
                                        div().w(px(66.)).text_right().child(
                                            format.effort_value(self.image_effort(format, cx)),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .child(small("Faster"))
                                    .child(small("Slower")),
                            ),
                        cx,
                    ),
                )
            })
            .when(!lossless && format.selectable_chroma(), |d| {
                d.child(self.row(
                    "Chroma subsampling",
                    self.fields.picks[chroma_key(format)].clone(),
                    cx,
                ))
            })
            .when(!lossless && format == Format::WebP, |d| {
                d.child(self.row("Chroma subsampling", chip("4:2:0"), cx))
            })
            .when(format.depths().len() == 1, |d| {
                d.child(self.row("Bit depth", chip("8-bit"), cx))
            })
            .when(format.depths().len() > 1, |d| {
                d.child(self.row(
                    "Bit depth",
                    self.fields.picks[depth_key(format)].clone(),
                    cx,
                ))
            })
            .child(self.row("Options", checks, cx))
            .when(format == Format::Heic, |d| {
                d.child(small(
                    "The HEIC writer cannot copy the source's separate depth map.",
                ))
            })
            .when(format == Format::Jxl && !lossless, |d| {
                d.child(small(
                    "Select Lossless to enable reversible JPEG recompression.",
                ))
            })
            .child(small(format.note()))
    }
}
