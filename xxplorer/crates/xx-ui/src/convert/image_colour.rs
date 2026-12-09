//! Image Colour tab controls, using the same settings as preview and publication.
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription, div,
    prelude::*,
};
use mkit::select::{OptionItem, Select};
use xx_convert::{
    ColourProfile, Format, GainCarrier, GainMapMode, ImageColour, ImageJob, Matte, RenderingIntent,
};

use super::{Convert, Kind, index_of};
use crate::{scale::px, theme::palette};

const PROFILE: &str = "Colour profile";
const INTENT: &str = "Rendering intent";
const GAIN: &str = "HDR gain map";
const MATTE: &str = "Flatten onto";
const GRAYSCALE: &str = "Grayscale";
const LEVELS: &str = "Auto levels";

#[derive(Clone, Copy, Eq, PartialEq)]
struct GainOptions {
    keep: bool,
    tone: bool,
    count: usize,
    note: &'static str,
}

impl GainOptions {
    fn allows(self, mode: GainMapMode) -> bool {
        match mode {
            GainMapMode::Keep => self.keep,
            GainMapMode::ToneMap => self.tone,
            _ => true,
        }
    }
}

pub(super) struct GainPicker {
    options: GainOptions,
    control: Entity<Select>,
    _change: Subscription,
}

impl GainPicker {
    fn new(options: GainOptions, preferred: GainMapMode, cx: &mut Context<Convert>) -> Self {
        let selected = if options.allows(preferred) {
            preferred
        } else {
            GainMapMode::Auto
        };
        let control = cx.new(|_| {
            Select::new(
                GAIN,
                GainMapMode::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(i, mode)| {
                        OptionItem::new(i.to_string(), mode.label()).disabled(!options.allows(mode))
                    })
                    .collect(),
                Some(index_of(GainMapMode::ALL, selected).to_string()),
            )
        });
        let change = cx.observe(&control, |_, _, cx| cx.notify());
        Self {
            options,
            control,
            _change: change,
        }
    }

    fn value(&self, cx: &App) -> GainMapMode {
        self.control
            .read(cx)
            .value()
            .and_then(|value| value.parse::<usize>().ok())
            .and_then(|i| GainMapMode::ALL.get(i).copied())
            .unwrap_or_default()
    }
}

impl Convert {
    pub(super) fn configure_image_colour(&mut self, job: &ImageJob, cx: &mut Context<Self>) {
        let colour = job.colour();
        self.pick(
            PROFILE,
            ColourProfile::ALL.map(ColourProfile::label),
            index_of(ColourProfile::ALL, colour.profile),
            cx,
        );
        self.pick(
            INTENT,
            RenderingIntent::ALL.map(RenderingIntent::label),
            index_of(RenderingIntent::ALL, colour.intent),
            cx,
        );
        self.text(MATTE, &colour.matte.to_string(), cx);
        self.toggle(GRAYSCALE, colour.grayscale, cx);
        self.toggle(LEVELS, colour.auto_levels, cx);
        self.gain_picker = Some(GainPicker::new(
            self.image_gain_options(cx),
            colour.gain_map,
            cx,
        ));
    }

    fn image_gain_options(&self, cx: &App) -> GainOptions {
        let count = self
            .image_gains
            .iter()
            .filter(|source| source.carrier != GainCarrier::None)
            .count();
        let problem = if count == 0 {
            Some("No HDR gain map detected in this selection.")
        } else if !self
            .tools
            .is_some_and(xx_convert::Tools::gain_map_available)
        {
            Some("Install avifgainmaputil to process HDR gain maps.")
        } else if self
            .image_gains
            .iter()
            .any(|source| source.carrier == GainCarrier::Heif)
        {
            Some(
                "Keeping and tone-mapping this HEIF gain map are unavailable. Drop uses only the base image.",
            )
        } else if self.image_gains.iter().any(|source| source.blocked_profile) {
            Some(
                "The gain-map renderer does not support these embedded ICC profiles. Drop uses only the base image.",
            )
        } else {
            None
        };
        let tone = problem.is_none();
        let (keep, note) = if let Some(reason) = problem {
            (false, reason)
        } else if Format::ALL[self.choice("Format", cx)] != Format::Avif {
            (
                false,
                "Only AVIF output can keep the gain map. Other formats can render it to SDR.",
            )
        } else if ColourProfile::ALL[self.choice(PROFILE, cx)] != ColourProfile::Embedded
            || self.checked(GRAYSCALE)
            || self.checked(LEVELS)
        {
            (
                false,
                "Keeping the gain map requires Keep embedded profile with Grayscale and Auto levels off.",
            )
        } else {
            (
                true,
                "AVIF re-encodes the SDR and HDR versions with the same size and crop.",
            )
        };
        GainOptions {
            keep,
            tone,
            count,
            note,
        }
    }

    pub(super) fn sync_image_gain(&mut self, cx: &mut Context<Self>) {
        if self.kind != Kind::Images {
            return;
        }
        let Some(picker) = &self.gain_picker else {
            return;
        };
        let new = self.image_gain_options(cx);
        if picker.options != new {
            self.gain_picker = Some(GainPicker::new(new, picker.value(cx), cx));
        }
    }

    pub(super) fn read_image_colour(
        &self,
        format: Format,
        cx: &App,
    ) -> anyhow::Result<ImageColour> {
        Ok(ImageColour {
            profile: ColourProfile::ALL[self.choice(PROFILE, cx)],
            intent: RenderingIntent::ALL[self.choice(INTENT, cx)],
            gain_map: self
                .gain_picker
                .as_ref()
                .map(|picker| picker.value(cx))
                .unwrap_or_default(),
            matte: if format.supports_alpha() {
                Matte::default()
            } else {
                self.string(MATTE, cx).parse()?
            },
            grayscale: self.checked(GRAYSCALE),
            auto_levels: self.checked(LEVELS),
        })
    }

    pub(super) fn render_image_colour(&self, cx: &Context<Self>) -> impl IntoElement {
        let format = Format::ALL[self.choice("Format", cx)];
        let p = palette(cx);
        let note = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.pick_row(PROFILE, cx))
            .child(self.pick_row(INTENT, cx))
            .when_some(self.gain_picker.as_ref(), |d, picker| {
                let count = picker.options.count;
                let info = if count == 0 {
                    picker.options.note.into()
                } else {
                    format!(
                        "{count} of {} images have a gain map. {}",
                        self.sources.len(),
                        picker.options.note
                    )
                };
                d.child(self.row(GAIN, picker.control.clone(), cx)).child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child(info),
                )
            })
            .when(!format.supports_alpha(), |d| {
                d.child(self.text_row(MATTE, cx))
            })
            .when(format.supports_alpha(), |d| {
                d.child(note(
                    if self
                        .read_image_encoding(format, self.image_lossless(format, cx), cx)
                        .keep_alpha
                    {
                        "This export keeps transparency."
                    } else {
                        "This export flattens transparency onto white."
                    },
                ))
            })
            .child(
                self.row(
                    "Adjust",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(12.))
                        .child(self.check(GRAYSCALE))
                        .child(self.check(LEVELS)),
                    cx,
                ),
            )
    }
}
