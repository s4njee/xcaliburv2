//! The first page (GUI-2), as in design/Main.dc.html.

use crate::bb::{self, Dot, Progress, ProgressStyle, Rate, Tone};
use crate::keys;
use crate::link::Model;
use crate::protect::{self, Fix, Grade, Health, Rule};
use crate::say;
use crate::theme::Palette;
use crate::window::{MainWindow, row};
use blackbird::scale::px;
use gpui::{AnyElement, Context, Div, FontWeight, Role, SharedString, div, prelude::*};
use jiff::Timestamp;
use std::time::Duration;
use xb_proto::{Job, PlanStatus, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Range {
    Day,
    Week,
    Month,
}

impl Range {
    const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

    fn text(self) -> &'static str {
        match self {
            Self::Day => "24 h",
            Self::Week => "7 d",
            Self::Month => "30 d",
        }
    }

    fn time(self) -> Duration {
        Duration::from_secs(match self {
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::Month => 30 * 86_400,
        })
    }
}

pub(crate) fn heading(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    p: Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(title.into()),
        )
        .child(div().text_color(p.text_dim).child(text.into()))
}

/// The page of a section, which scrolls.
pub(crate) fn page(id: &'static str) -> keys::Scroll {
    let page = div()
        .id(id)
        .debug_selector(|| id.into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .px(px(20.))
        .pt(px(18.))
        .pb(px(20.))
        .gap(px(16.));
    keys::scroll(page)
}

pub(crate) fn card(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_card))
        .overflow_hidden()
}

pub(crate) fn card_title(title: &'static str, side: impl IntoElement, p: Palette) -> Div {
    row()
        .flex_none()
        .justify_between()
        .h(px(32.))
        .px(px(12.))
        .bg(p.bg_chrome)
        .border_b_1()
        .border_color(p.border_default)
        .text_size(px(12.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(title),
        )
        .child(div().text_color(p.text_dim).child(side))
}

struct Card {
    id: &'static str,
    label: &'static str,
    value: String,
    text: String,
    rate: Rate,
}

fn cards(model: &Model, now: Timestamp) -> [Card; 5] {
    let none = || String::from("—");
    let plans = &model.plans.plans;
    // The files of a plan are the same at each of its destinations.
    let (mut files, mut bytes) = (0, 0);
    for status in plans {
        let name = Some(status.plan.name.as_str());
        let last = model.history.iter().find(|job| {
            job.plan.as_deref() == name
                && job.kind == "backup"
                && matches!(job.state, State::Succeeded | State::Partial)
        });
        if let Some(job) = last {
            files += job.progress.entries;
            bytes += job.progress.read;
        }
    }
    let last = plans
        .iter()
        .flat_map(|status| {
            let times = status.last_success.iter();
            times.filter_map(|(repository, time)| {
                Some((say::parse(time)?, &status.plan.name, repository))
            })
        })
        .max();
    let sizes = || model.sizes.values();
    let stored: u64 = sizes().map(|size| size.stored_bytes).sum();
    let content: u64 = sizes().map(|size| size.content_bytes).sum();
    let restore: u64 = sizes().map(|size| size.restore_bytes).sum();
    let ratio = |from: u64, to: u64| from as f64 / to.max(1) as f64;
    let next = plans
        .iter()
        .filter_map(|status| Some((say::parse(status.next.as_deref()?)?, &status.plan.name)))
        .min();
    let upload = model.upload();
    let running = model.running().next();
    [
        Card {
            id: "stat-protected",
            label: "Protected data",
            value: if files > 0 { say::size(bytes) } else { none() },
            text: format!(
                "{} files · {}",
                say::count(files),
                say::things(plans.len(), "plan", "plans")
            ),
            rate: Rate::Neutral,
        },
        Card {
            id: "stat-last",
            label: "Last success",
            value: last.map_or_else(none, |(time, ..)| say::ago(time, now)),
            text: last.map_or_else(
                || "There is no good backup yet".into(),
                |(_, plan, repository)| format!("{plan} → {repository}"),
            ),
            rate: Rate::Neutral,
        },
        Card {
            id: "stat-stored",
            label: "Stored",
            value: if stored > 0 {
                say::size(stored)
            } else {
                none()
            },
            text: if stored > 0 {
                format!(
                    "{:.1}× dedup · {:.1}× zstd",
                    ratio(restore, content),
                    ratio(content, stored)
                )
            } else {
                "Measured after the next backup".into()
            },
            rate: Rate::Neutral,
        },
        Card {
            id: "stat-upload",
            label: "Uploading",
            value: upload.map_or_else(none, |rate| format!("{}/s", say::size(rate as u64))),
            text: running.map_or_else(|| "Nothing is running".into(), route),
            rate: if upload.is_some() {
                Rate::Up
            } else {
                Rate::Neutral
            },
        },
        Card {
            id: "stat-next",
            label: "Next run",
            value: next.map_or_else(none, |(time, _)| say::moment(time.max(now), now)),
            text: next.map_or_else(
                || "No plan has a schedule".into(),
                |(time, plan)| match say::age(now, time) {
                    wait if wait.is_zero() => format!("{plan} · due"),
                    wait => format!("{plan} · in {}", say::time(wait)),
                },
            ),
            rate: Rate::Neutral,
        },
    ]
}

/// `home → nas`
pub(crate) fn route(job: &Job) -> String {
    let what = job.plan.as_ref().unwrap_or(&job.kind);
    format!("{} → {}", what.replace('_', " "), job.repository)
}

/// The columns of plans.
pub(crate) fn columns(cells: [AnyElement; 7]) -> Div {
    let widths = [160., 0., 150., 190., 100., 140., 120.];
    row()
        .gap(px(10.))
        .px(px(14.))
        .children(cells.into_iter().zip(widths).map(|(cell, width)| {
            let cell = div().min_w_0().truncate().child(cell);
            if width == 0. {
                cell.flex_1().min_w(px(120.))
            } else {
                cell.flex_none().w(px(width))
            }
        }))
}

pub(crate) fn table_head(titles: &[&'static str], p: Palette) -> Vec<AnyElement> {
    let titles = titles.iter();
    titles
        .map(|title| {
            div()
                .text_size(px(10.5))
                .text_color(p.text_dim)
                .child(title.to_uppercase())
                .into_any_element()
        })
        .collect()
}

pub(crate) fn dot(health: &Health) -> Dot {
    match health {
        Health::Running => Dot::Downloading,
        Health::Queued | Health::Waiting(_) => Dot::Idle,
        Health::Failed => Dot::Error,
        Health::Late | Health::New => Dot::Warn,
        Health::Off => Dot::Stopped,
        Health::Protected => Dot::Seeding,
    }
}

/// How much of the allowed time has passed since the last good backup.
fn age_bar(status: &PlanStatus, model: &Model, now: Timestamp, p: Palette) -> AnyElement {
    let name = &status.plan.name;
    let id = format!("rpo-{name}");
    let style = ProgressStyle {
        thin: false,
        show_text: true,
    };
    let running = model
        .running()
        .find(|job| job.kind == "backup" && job.plan.as_ref() == Some(name));
    if let Some(job) = running {
        let part = fraction(job).unwrap_or(0.);
        let text = format!("running {:.0}%", part * 100.);
        let label = "How far the backup is";
        return bb::progress_with(id, label, part, Progress::Active, style, text, p)
            .into_any_element();
    }
    let limit = status.plan.rpo.as_deref();
    let limit = limit.and_then(|text| x_time::parse_duration(text).ok());
    let (Some(limit), Some(last)) = (limit, protect::oldest(status)) else {
        let text = if status.plan.rpo.is_some() {
            "—"
        } else {
            "no limit"
        };
        return div().text_color(p.text_dim).child(text).into_any_element();
    };
    let age = say::age(last, now);
    let part = age.as_secs_f32() / limit.as_secs_f32().max(1.);
    let state = if part > 1. {
        Progress::Error
    } else {
        Progress::Complete
    };
    let text = format!("{} / {}", say::time(age), say::time(limit));
    let label = "Age of the last good backup";
    bb::progress_with(id, label, part, state, style, text, p).into_any_element()
}

/// Of the bytes, as far as the scan has counted them.
pub(crate) fn fraction(job: &Job) -> Option<f32> {
    let progress = &job.progress;
    match (progress.total_bytes, progress.total_files) {
        (0, 0) => None,
        (0, files) => Some(progress.entries as f32 / files as f32),
        (bytes, _) => Some(progress.read as f32 / bytes as f32),
    }
    .map(|part| part.min(1.))
}

pub(crate) fn state(job: &Job) -> (Dot, &'static str) {
    match job.state {
        State::Queued => (Dot::Idle, "Waiting"),
        State::Running => (Dot::Downloading, "Running"),
        State::Succeeded => (Dot::Seeding, "Succeeded"),
        State::Partial => (Dot::Warn, "Some files failed"),
        State::Failed => (Dot::Error, "Failed"),
        State::Cancelled => (Dot::Stopped, "Cancelled"),
        State::Unknown => (Dot::Stopped, "Unknown"),
    }
}

impl MainWindow {
    pub(crate) fn overview(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let now = Timestamp::now();
        let plans = &model.plans.plans;
        let text = format!(
            "{} to {}",
            say::things(plans.len(), "plan", "plans"),
            say::things(model.repositories.len(), "repository", "repositories")
        );
        let ranges = Range::ALL.map(|range| {
            let chosen = self.range == range;
            let act = Self::act(cx, move |this, _, cx| {
                this.range = range;
                cx.notify();
            });
            let button = div()
                .id(range.text())
                .role(Role::Button)
                .aria_label(range.text())
                .aria_selected(chosen)
                .px(px(10.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(px(p.radius_control))
                .text_size(px(12.))
                .text_color(if chosen { p.text_primary } else { p.text_muted })
                .when(chosen, |d| d.bg(p.bg_control_active))
                .child(range.text());
            bb::activate(button, p, act)
        });
        page("overview")
            .child(
                row()
                    .flex_none()
                    .items_end()
                    .gap(px(12.))
                    .child(heading("Overview", text, p))
                    .when(plans.is_empty(), |d| {
                        let button =
                            bb::button("set-up", "Set up backups…", bb::Button::Primary, false, p);
                        let act = Self::act(cx, |this, _, cx| this.go("Set up", cx));
                        d.child(bb::activate(button, p, act))
                    })
                    .child(
                        row()
                            .flex_none()
                            .p(px(2.))
                            .rounded(px(p.radius_control))
                            .border_1()
                            .border_color(p.border_control)
                            .bg(p.bg_control)
                            .children(ranges),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(10.))
                    .children(cards(model, now).map(|card| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(bb::stat_card(
                                card.id, card.label, card.value, card.text, card.rate, p,
                            ))
                    })),
            )
            .children(model.plans.broken.iter().enumerate().map(|(index, text)| {
                div()
                    .id(("broken", index))
                    .role(Role::Alert)
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(p.radius_card))
                    .bg(p.warn_tint)
                    .text_color(p.status_warn)
                    .child(text.clone())
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(14.))
                    .child(div().flex_1().min_w_0().child(self.rules(p, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(self.traffic(now, p, cx))
                            .child(self.growth(now, p, cx)),
                    ),
            )
            .child(self.plan_table("overview-plans", p, cx))
            .child(self.activity(now, p, cx))
    }

    fn rules(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let rules = protect::worst(&model.plans.plans, &model.repositories, &model.history);
        let title = card_title("Protection rule 3-2-1-1-0", "the worst of all plans", p);
        let Some(rules) = rules else {
            return card(p).child(title).child(
                div()
                    .p(px(16.))
                    .text_color(p.text_muted)
                    .child("There is no plan that is switched on."),
            );
        };
        let rows = rules.into_iter().enumerate().map(|(index, rule)| {
            let line = row()
                .id(("rule", index))
                .debug_selector(move || format!("rule-{index}"))
                .gap(px(10.))
                .min_h(px(44.))
                .px(px(12.))
                .py(px(6.))
                .when(index > 0, |d| d.border_t_1().border_color(p.border_row))
                .child(
                    div()
                        .flex_none()
                        .w(px(24.))
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(rule.number),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_color(p.text_primary).child(rule.title))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(p.text_dim)
                                .child(rule.detail.clone()),
                        ),
                );
            let (tone, word) = grade(&rule);
            let line = line.child(bb::chip(format!("grade-{index}"), word, tone, false, p));
            let Some(fix) = rule.fix else {
                return line.into_any_element();
            };
            let line = line
                .role(Role::Button)
                .aria_label(format!("{}: {}. {}", rule.title, rule.detail, action(&fix)))
                .hover(|d| d.bg(crate::theme::hover()))
                .child(div().text_color(p.accent_text).child(action(&fix)));
            let act = Self::act(cx, move |this, _, cx| match &fix {
                Fix::Destinations(plan) => this.edit_destinations(plan, cx),
                Fix::Check(repository) => {
                    let request = serde_json::json!({"op": "check", "repo": repository});
                    this.model.update(cx, |model, cx| model.start(request, cx));
                }
            });
            bb::activate(line, p, act).into_any_element()
        });
        card(p).child(title).children(rows)
    }

    fn traffic(&self, now: Timestamp, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let mut jobs = model.history.clone();
        jobs.extend(model.running().cloned());
        let (down, up) = protect::traffic(&jobs, now, self.range.time(), 48);
        let peak = down.iter().chain(&up).copied().fold(0., f32::max);
        let keys = row()
            .gap(px(10.))
            .child(div().text_color(p.accent_text).child("▼ restore"))
            .child(div().text_color(p.rate_up_text).child("▲ backup"));
        let title = format!("Backup and restore traffic · {}", self.range.text());
        let peak = format!("peak {}/s", say::size(peak as u64));
        bb::chart("traffic", title, peak, (&down, &up), keys, 76., p)
    }

    /// What all repositories take up.
    fn growth(&self, now: Timestamp, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        const POINTS: usize = 48;
        let range = self.range.time().as_secs_f64();
        let mut sum = vec![0.; POINTS];
        for size in model.sizes.values() {
            let growth: Vec<(f64, u64)> = size
                .growth
                .iter()
                .filter_map(|(time, bytes)| Some((say::parse(time)?.as_second() as f64, *bytes)))
                .collect();
            for (index, sum) in sum.iter_mut().enumerate() {
                let left = range * (1. - (index + 1) as f64 / POINTS as f64);
                let time = now.as_second() as f64 - left;
                let known = growth.iter().take_while(|(at, _)| *at <= time).last();
                *sum += known.map_or(0., |(_, bytes)| *bytes as f32);
            }
        }
        let title = format!("Storage growth · {}", self.range.text());
        let last = sum.last().copied().unwrap_or(0.);
        let grown = last - sum.first().copied().unwrap_or(0.);
        let text = format!("+{}", say::size(grown.max(0.) as u64));
        bb::chart("growth", title, text, (&[], &sum), div(), 76., p)
    }

    pub(crate) fn plan_table(
        &self,
        id: &'static str,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let model = self.model.read(cx);
        let now = Timestamp::now();
        let titles = [
            "Plan",
            "Sources",
            "Schedule",
            "Destinations",
            "Last success",
            "RPO",
            "Status",
        ];
        let head = table_head(&titles, p).try_into().ok().map(columns);
        let rows = model.plans.plans.iter().enumerate().map(|(index, status)| {
            let plan = &status.plan;
            let health = protect::health(status, model.active(), &model.history);
            let to: Vec<&str> = plan
                .destinations
                .iter()
                .filter(|to| to.enabled)
                .map(|to| to.repository.as_str())
                .collect();
            let text = |text: String, color: gpui::Rgba| {
                div()
                    .truncate()
                    .text_color(color)
                    .child(text)
                    .into_any_element()
            };
            let last = protect::oldest(status);
            let last = last.map_or_else(|| "never".into(), |last| say::ago(last, now));
            let line = columns([
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_primary)
                    .child(plan.name.clone())
                    .into_any_element(),
                div()
                    .truncate()
                    .font_family(p.mono)
                    .text_size(px(11.5))
                    .text_color(p.text_secondary)
                    .child(plan.what())
                    .into_any_element(),
                text(protect::schedule(status), p.text_muted),
                text(to.join(", "), p.text_muted),
                text(last, p.text_muted),
                age_bar(status, model, now, p),
                row()
                    .gap(px(6.))
                    .text_color(p.text_secondary)
                    .child(bb::status_dot(
                        format!("dot-{}", plan.name),
                        health.text(),
                        dot(&health),
                        p,
                    ))
                    .child(div().truncate().child(health.text()))
                    .into_any_element(),
            ])
            .id(("plan", index))
            .debug_selector({
                let name = plan.name.clone();
                move || format!("{id}-{name}")
            })
            .role(Role::Button)
            .aria_label(format!("Plan {}: {}", plan.name, health.text()))
            .h(px(30.))
            .border_t_1()
            .border_color(p.border_row)
            .when(index % 2 == 1, |d| d.bg(p.bg_row_alt))
            .hover(|d| d.bg(crate::theme::hover()));
            let name = plan.name.clone();
            let act = Self::act(cx, move |this, _, cx| this.edit_plan(&name, cx));
            bb::activate(line, p, act)
        });
        card(p).flex_none().id(id).overflow_x_scroll().child(
            div()
                .min_w(px(980.))
                .children(head.map(|head| head.h(px(28.)).bg(p.bg_chrome)))
                .children(rows),
        )
    }

    fn activity(&self, now: Timestamp, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let jobs = model.history.iter().take(6);
        let all = bb::activate(
            div()
                .id("all-jobs")
                .role(Role::Button)
                .aria_label("All jobs")
                .text_color(p.accent_text)
                .child("All jobs"),
            p,
            Self::act(cx, |this, _, cx| this.go("Jobs", cx)),
        );
        let none = model.history.is_empty();
        card(p)
            .flex_none()
            .child(card_title("Recent activity", all, p))
            .children(jobs.map(|job| self.job_line("recent", job, now, p, cx)))
            .when(none, |d| {
                let text = "No job has ended yet.";
                d.child(div().p(px(12.)).text_color(p.text_muted).child(text))
            })
    }
}

fn action(fix: &Fix) -> &'static str {
    match fix {
        Fix::Destinations(_) => "Edit plan",
        Fix::Check(_) => "Check now",
    }
}

fn grade(rule: &Rule) -> (Tone, &'static str) {
    match rule.grade {
        Grade::Met if rule.title == "Immutable" => (Tone::Apps, "Met"),
        Grade::Met => (Tone::Accent, "Met"),
        Grade::Unknown => (Tone::Skip, "Unknown"),
        Grade::Missing => (Tone::Warn, "Not met"),
    }
}
