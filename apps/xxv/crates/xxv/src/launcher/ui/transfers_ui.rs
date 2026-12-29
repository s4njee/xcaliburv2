use super::*;
use crate::launcher::transfers::{OfferOrigin, Row};
use session::{FileDirection, FileOffer, FilePhase};

impl Launcher {
    pub(super) fn transfers_page(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut running = Vec::new();
        let mut finished = Vec::new();
        for row in &self.file_jobs.rows {
            if row.data.phase.finished() {
                finished.push(transfer_row(row, p, cx));
            } else {
                running.push(transfer_row(row, p, cx));
            }
        }
        let mut offers: Vec<_> = self
            .sessions
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                Some(offer_row(
                    OfferOrigin::Session(index),
                    entry.offer.as_ref()?,
                    &entry.machine.name,
                    p,
                    cx,
                ))
            })
            .collect();
        if let Some((peer, offer)) = &self.file_jobs.local_offer {
            offers.push(offer_row(OfferOrigin::Local, offer, peer, p, cx));
        }
        let empty = running.is_empty() && offers.is_empty() && finished.is_empty();
        div()
            .id("transfer-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(p.space_20))
            .flex()
            .flex_col()
            .gap(px(p.space_20))
            .when(empty, |d| {
                d.child(div().text_color(p.text_muted).child("No transfers"))
            })
            .when(!running.is_empty(), |d| {
                d.child(transfer_section("In progress", running, p))
            })
            .when(!offers.is_empty(), |d| {
                d.child(transfer_section("Waiting for an answer", offers, p))
            })
            .when(!finished.is_empty(), |d| {
                d.child(transfer_section("Finished", finished, p))
            })
    }

    pub(super) fn transfer_counts(&self) -> (usize, usize) {
        (
            self.file_jobs.running(),
            self.sessions
                .iter()
                .filter(|entry| entry.offer.is_some())
                .count()
                + usize::from(self.file_jobs.local_offer.is_some()),
        )
    }
}

fn transfer_section(title: &'static str, children: Vec<Div>, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(p.space_8))
        .child(div().text_color(p.text_muted).child(title))
        .children(children)
}

fn transfer_row(row: &Row, p: Palette, cx: &mut Context<Launcher>) -> Div {
    let (direction, glyph) = match row.data.direction {
        FileDirection::Upload => ("to", "share"),
        FileDirection::Download => ("from", "download"),
    };
    let detail = match row.data.phase {
        FilePhase::Queued => "Queued".into(),
        FilePhase::Waiting => "Waiting for the other machine".into(),
        FilePhase::Reconnecting => "Waiting for the connection".into(),
        FilePhase::Cancelled => "Cancelled".into(),
        FilePhase::Failed => row
            .data
            .error
            .clone()
            .unwrap_or_else(|| "Transfer failed".into()),
        FilePhase::Complete => human_bytes(row.data.total),
        FilePhase::Moving => {
            let moved = format!(
                "{} of {}",
                human_bytes(row.data.bytes),
                human_bytes(row.data.total)
            );
            if row.bytes_per_second == 0 {
                moved
            } else {
                let seconds = row
                    .data
                    .total
                    .saturating_sub(row.data.bytes)
                    .div_ceil(row.bytes_per_second);
                format!(
                    "{moved} · {}/s · {seconds} s left",
                    human_bytes(row.bytes_per_second)
                )
            }
        }
    };
    let progress = if row.data.total == 0 {
        0.
    } else {
        (row.data.bytes as f32 / row.data.total as f32).clamp(0., 1.)
    };
    let origin = row.origin;
    let id = row.data.id;
    div().child(
        div()
            .id(gpui::SharedString::from(format!(
                "transfer-{origin:?}-{id}"
            )))
            .flex()
            .items_start()
            .gap(px(p.space_12))
            .p(px(p.space_8))
            .child(icon(glyph, p.space_16, p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(p.space_4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(p.space_8))
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .gap(px(p.space_8))
                                    .child(div().truncate().child(row.data.name.clone()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(p.text_muted)
                                            .child(format!("{direction} {}", row.peer)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_color(if row.data.phase == FilePhase::Failed {
                                        p.error_text
                                    } else {
                                        p.text_secondary
                                    })
                                    .child(detail),
                            ),
                    )
                    .when(row.data.phase == FilePhase::Moving, |d| {
                        d.child(
                            div()
                                .h(px(p.space_4))
                                .w_full()
                                .rounded(px(p.radius_full))
                                .bg(p.bg_track)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(progress))
                                        .rounded(px(p.radius_full))
                                        .bg(p.progress_active),
                                ),
                        )
                    }),
            )
            .when(!row.data.phase.finished(), |d| {
                d.child(action(
                    cx,
                    "cancel-transfer",
                    "Cancel",
                    bb::Button::Ghost,
                    p,
                    move |this, _, cx| this.cancel_transfer(origin, id, cx),
                ))
            }),
    )
}

fn offer_row(
    origin: OfferOrigin,
    offer: &FileOffer,
    peer: &str,
    p: Palette,
    cx: &mut Context<Launcher>,
) -> Div {
    let choose = offer.clone();
    let save = offer.clone();
    let id = offer.id;
    div().child(
        div()
            .id(gpui::SharedString::from(format!(
                "file-offer-{origin:?}-{id}"
            )))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(p.space_12))
            .p(px(p.space_8))
            .child(icon("download", p.space_16, p))
            .child(offer.name.clone())
            .child(
                div()
                    .flex_1()
                    .text_color(p.text_muted)
                    .child(format!("from {peer}, {}", human_bytes(offer.bytes))),
            )
            .child(action(
                cx,
                "choose-destination",
                "Choose where to save",
                bb::Button::Ghost,
                p,
                move |this, _, cx| this.choose_download(origin, &choose, cx),
            ))
            .child(action(
                cx,
                "save-downloads",
                "Save in Downloads",
                bb::Button::Primary,
                p,
                move |this, _, cx| this.receive_in_downloads(origin, &save, cx),
            ))
            .child(action(
                cx,
                "refuse-file",
                "Refuse",
                bb::Button::Default,
                p,
                move |this, _, cx| {
                    this.refuse_file(origin, id, cx);
                },
            )),
    )
}

fn human_bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 1000. || unit == "TB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1000.;
    }
    unreachable!()
}
