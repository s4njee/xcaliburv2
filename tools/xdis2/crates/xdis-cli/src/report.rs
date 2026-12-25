//! `xdis2 report`: what a title took, and how fast the machines are over the weeks
//! (backlog.md G24). The ledger has all of it; no coordinator is needed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Result, ensure};
use serde::Serialize;
use x_term::{exit, fmt};
use xdis_core::settings::Video;
use xdis_core::{JobState, TaskKind};
use xdis_store::{Encoded, HostChange, JobRow, Store, Used};

use crate::cli::Env;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The title, as `xdis2 queue` shows it
    #[arg(required_unless_present = "speed")]
    title: Option<String>,
    /// How fast each machine was week by week, and what changed on it
    #[arg(long, conflicts_with_all = ["title", "price", "html"])]
    speed: bool,
    /// How many weeks to look back with --speed
    #[arg(long, value_name = "N", default_value_t = 12, requires = "speed",
        value_parser = clap::value_parser!(u32).range(1..=520))]
    weeks: u32,
    /// What a kilowatt hour costs, for the price of the energy
    #[arg(long, value_name = "PRICE", value_parser = price)]
    price: Option<f64>,
    /// Write one JSON object
    #[arg(long, conflicts_with = "html")]
    json: bool,
    /// Write a page to open in a browser
    #[arg(long)]
    html: bool,
}

fn price(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(price) if price.is_finite() && price >= 0.0 => Ok(price),
        _ => Err("a price is a number such as 0.32".into()),
    }
}

/// What was spent on an episode, by a machine, or by all on the whole title.
#[derive(Clone, Debug, Default, Serialize)]
struct Spent {
    frames: u64,
    chunks: u64,
    encode_ms: u64,
    index_ms: u64,
    /// Joining the file, with its sound and subtitles.
    join_ms: u64,
    copy_ms: u64,
    copied_bytes: u64,
    idle_ms: u64,
    /// `None` without any power reading.
    kwh: Option<f64>,
    /// How much of the encoding time had a reading.
    measured: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost: Option<f64>,
    #[serde(skip)]
    work_ms: u64,
    #[serde(skip)]
    power_ms: u64,
}

impl Spent {
    fn add(&mut self, other: &Spent) {
        self.frames += other.frames;
        self.chunks += other.chunks;
        self.encode_ms += other.encode_ms;
        self.index_ms += other.index_ms;
        self.join_ms += other.join_ms;
        self.copy_ms += other.copy_ms;
        self.copied_bytes += other.copied_bytes;
        self.idle_ms += other.idle_ms;
        self.work_ms += other.work_ms;
        self.power_ms += other.power_ms;
        if let Some(kwh) = other.kwh {
            *self.kwh.get_or_insert(0.0) += kwh;
        }
    }

    fn settle(&mut self, price: Option<f64>) {
        self.measured = self.power_ms as f64 / self.work_ms.max(1) as f64;
        self.cost = self.kwh.zip(price).map(|(kwh, price)| kwh * price);
    }

    /// Frames a second of one slot.
    fn speed(&self) -> f64 {
        self.frames as f64 * 1000.0 / self.encode_ms.max(1) as f64
    }

    fn energy(&self) -> String {
        let Some(kwh) = self.kwh else {
            return "no reading".into();
        };
        let mut text = format!("{kwh:.2} kWh");
        if let Some(cost) = self.cost {
            let _ = write!(text, ", costs {cost:.2}");
        }
        if self.measured < 0.95 {
            let _ = write!(text, " (for {:.0}% of the time)", self.measured * 100.0);
        }
        text
    }
}

#[derive(Debug, Serialize)]
struct Episode {
    job: i64,
    name: String,
    state: JobState,
    before_bytes: u64,
    after_bytes: Option<u64>,
    /// From the first task to the published file.
    ms: Option<u64>,
    frames: u64,
    #[serde(flatten)]
    spent: Spent,
}

#[derive(Debug, Serialize)]
struct Machine {
    host: String,
    /// Of all frames that were encoded.
    share: f64,
    #[serde(flatten)]
    spent: Spent,
}

#[derive(Debug, Serialize)]
struct Failures {
    host: String,
    kind: TaskKind,
    class: &'static str,
    message: String,
    times: usize,
}

#[derive(Debug, Serialize)]
struct Report {
    title: String,
    published: usize,
    /// Of the published episodes only, so that they compare.
    before_bytes: u64,
    after_bytes: u64,
    /// From the first task of the title to its last published file.
    ms: Option<u64>,
    frames_per_second: Option<f64>,
    total: Spent,
    episodes: Vec<Episode>,
    machines: Vec<Machine>,
    failures: Vec<Failures>,
}

fn collect(store: &Store, title: &str, price: Option<f64>) -> Result<Report> {
    let mut jobs = store.jobs(None)?;
    jobs.retain(|job| job.title == title && job.state != JobState::Withdrawn);
    ensure!(!jobs.is_empty(), "there is no title {title:?}");
    let mut machines = BTreeMap::<String, Spent>::new();
    let mut failures = BTreeMap::<(String, &'static str, &'static str, String), Failures>::new();
    let mut episodes = Vec::new();
    for job in &jobs {
        let mut here = BTreeMap::<String, Spent>::new();
        for times in store.task_times(job.id)? {
            let spent = here.entry(times.host).or_default();
            match times.kind {
                TaskKind::Encode => {
                    spent.encode_ms += times.ms;
                    spent.frames += times.frames;
                    spent.chunks += times.tasks;
                }
                TaskKind::Index => spent.index_ms += times.ms,
                TaskKind::Audio | TaskKind::Subs | TaskKind::Mux => spent.join_ms += times.ms,
            }
        }
        for used in store.usage(job.id)? {
            let spent = here.entry(used.host).or_default();
            match used.what {
                Used::In | Used::Out => {
                    spent.copy_ms += used.ms;
                    spent.copied_bytes += used.amount;
                }
                Used::Idle => spent.idle_ms += used.ms,
                Used::Work => spent.work_ms += used.ms,
                Used::Power => {
                    spent.power_ms += used.ms;
                    *spent.kwh.get_or_insert(0.0) += used.amount as f64 / 3.6e9;
                }
            }
        }
        for failure in store.failures(job.id)? {
            let host = failure.host.unwrap_or_else(|| "?".into());
            let class = failure.class.as_str();
            let alike = xdis_fleet::daemon::alike(&failure.message);
            failures
                .entry((host.clone(), failure.kind.as_str(), class, alike))
                .or_insert(Failures {
                    host,
                    kind: failure.kind,
                    class,
                    message: failure.message,
                    times: 0,
                })
                .times += 1;
        }
        let mut spent = Spent::default();
        for (host, on) in here {
            spent.add(&on);
            machines.entry(host).or_default().add(&on);
        }
        spent.settle(price);
        let published = job.state == JobState::Published;
        episodes.push(Episode {
            job: job.id,
            name: name(job),
            state: job.state,
            before_bytes: job.spec.source_id.size,
            after_bytes: job.published_size.filter(|_| published),
            ms: span(job).filter(|_| published),
            frames: job.spec.decision.frames,
            spent,
        });
    }
    let mut total = Spent::default();
    for spent in machines.values_mut() {
        total.add(spent);
        spent.settle(price);
    }
    total.settle(price);
    let done = || episodes.iter().filter(|episode| episode.ms.is_some());
    let first = jobs.iter().filter_map(|job| job.started_ms).min();
    let last = jobs
        .iter()
        .filter(|job| job.state == JobState::Published && job.started_ms.is_some())
        .filter_map(|job| job.ended_ms)
        .max();
    let ms = first
        .zip(last)
        .map(|(first, last)| (last - first).max(0) as u64);
    let frames: u64 = done().map(|episode| episode.frames).sum();
    let mut failures: Vec<_> = failures.into_values().collect();
    failures.sort_by_key(|failure| std::cmp::Reverse(failure.times));
    let mut machines: Vec<_> = machines
        .into_iter()
        .map(|(host, spent)| Machine {
            host,
            share: spent.frames as f64 / total.frames.max(1) as f64,
            spent,
        })
        .collect();
    machines.sort_by_key(|machine| std::cmp::Reverse(machine.spent.frames));
    let sizes = || {
        episodes
            .iter()
            .filter_map(|e| Some((e.before_bytes, e.after_bytes?)))
    };
    Ok(Report {
        title: title.to_owned(),
        published: sizes().count(),
        before_bytes: sizes().map(|(before, _)| before).sum(),
        after_bytes: sizes().map(|(_, after)| after).sum(),
        ms,
        frames_per_second: ms
            .filter(|ms| *ms > 0)
            .map(|ms| frames as f64 * 1000.0 / ms as f64),
        total,
        episodes,
        machines,
        failures,
    })
}

fn name(job: &JobRow) -> String {
    let file = job.spec.output.file_name().unwrap_or_default();
    file.to_string_lossy().into_owned()
}

fn span(job: &JobRow) -> Option<u64> {
    Some((job.ended_ms? - job.started_ms?).max(0) as u64)
}

fn time(ms: u64) -> String {
    x_time::format_short(Duration::from_secs(ms.div_ceil(1000)))
}

fn sizes(before: u64, after: u64) -> String {
    format!(
        "{} → {} ({:.0}%)",
        fmt::size(before),
        fmt::size(after),
        after as f64 * 100.0 / before.max(1) as f64
    )
}

/// The parts of a report, the same as text and as a page.
struct Table {
    heading: &'static str,
    /// The first column is text, the others are numbers.
    columns: &'static [&'static str],
    rows: Vec<Vec<String>>,
}

impl Report {
    fn summary(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "{} of {} published",
            self.published,
            fmt::counted(self.episodes.len() as u64, "episode", "episodes"),
        )];
        if self.published > 0 {
            lines.push(sizes(self.before_bytes, self.after_bytes));
        }
        if let (Some(ms), Some(speed)) = (self.ms, self.frames_per_second) {
            lines.push(format!("{}, {speed:.1} frames a second", time(ms)));
        }
        lines.push(format!("energy: {}", self.total.energy()));
        lines
    }

    fn tables(&self) -> Vec<Table> {
        let episodes = self.episodes.iter().map(|episode| {
            vec![
                episode.name.clone(),
                episode.after_bytes.map_or_else(
                    || episode.state.to_string(),
                    |after| sizes(episode.before_bytes, after),
                ),
                episode.ms.map_or("—".into(), time),
                format!("{:.1}", episode.spent.speed()),
                episode.spent.energy(),
            ]
        });
        let machines = self.machines.iter().map(|machine| {
            vec![
                machine.host.clone(),
                format!("{:.0}%", machine.share * 100.0),
                machine.spent.chunks.to_string(),
                format!("{:.1}", machine.spent.speed()),
                machine.spent.energy(),
            ]
        });
        let everyone = Machine {
            host: "all".into(),
            share: 1.0,
            spent: self.total.clone(),
        };
        let times = self.machines.iter().chain([&everyone]).map(|machine| {
            let spent = &machine.spent;
            vec![
                machine.host.clone(),
                time(spent.copy_ms),
                time(spent.index_ms),
                time(spent.encode_ms),
                time(spent.join_ms),
                time(spent.idle_ms),
            ]
        });
        let failures = self.failures.iter().map(|failure| {
            vec![
                format!("{} on {}", failure.kind.as_str(), failure.host),
                failure.times.to_string(),
                failure.message.lines().next().unwrap_or("").to_owned(),
            ]
        });
        vec![
            Table {
                heading: "Episodes",
                columns: &["episode", "size", "time", "fps per slot", "energy"],
                rows: episodes.collect(),
            },
            Table {
                heading: "Machines",
                columns: &["machine", "share", "chunks", "fps per slot", "energy"],
                rows: machines.collect(),
            },
            Table {
                heading: "Where the time went, added up over all slots",
                columns: &[
                    "machine", "copying", "indexing", "encoding", "joining", "idle",
                ],
                rows: times.collect(),
            },
            Table {
                heading: "Retries",
                columns: &["what", "times", "reason"],
                rows: failures.collect(),
            },
        ]
    }

    fn text(&self) -> String {
        let mut out = format!("{}\n", self.title);
        for line in self.summary() {
            let _ = writeln!(out, "  {line}");
        }
        self.tables().iter().for_each(|table| out += &lines(table));
        out
    }

    fn html(&self) -> String {
        let mut page = String::from(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width\">\n",
        );
        let title = escape(&self.title);
        let _ = write!(
            page,
            "<title>{title}</title>\n<style>\n\
             :root {{ color-scheme: light dark }}\n\
             body {{ font: 16px/1.5 system-ui, sans-serif; max-width: 70rem; margin: 2rem auto; \
             padding: 0 1rem }}\n\
             div {{ overflow-x: auto }}\n\
             table {{ border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums }}\n\
             th, td {{ text-align: left; padding: .3rem 1rem .3rem 0; \
             border-bottom: 1px solid #8884 }}\n\
             </style></head><body>\n<h1>{title}</h1>\n"
        );
        for line in self.summary() {
            let _ = writeln!(page, "<p>{}</p>", escape(&line));
        }
        for table in self.tables().iter().filter(|table| !table.rows.is_empty()) {
            let _ = write!(page, "<h2>{}</h2>\n<div><table><tr>", table.heading);
            for column in table.columns {
                let _ = write!(page, "<th>{column}</th>");
            }
            page.push_str("</tr>\n");
            for row in &table.rows {
                page.push_str("<tr>");
                for cell in row {
                    let _ = write!(page, "<td>{}</td>", escape(cell));
                }
                page.push_str("</tr>\n");
            }
            page.push_str("</table></div>\n");
        }
        page.push_str("</body></html>\n");
        page
    }
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The table as text, or nothing without rows.
fn lines(table: &Table) -> String {
    let mut out = String::new();
    if table.rows.is_empty() {
        return out;
    }
    let width = |text: &str| x_term::text::width(text);
    let mut widths: Vec<_> = table.columns.iter().map(|column| width(column)).collect();
    for row in &table.rows {
        for (widest, cell) in widths.iter_mut().zip(row) {
            *widest = (*widest).max(width(cell));
        }
    }
    let _ = writeln!(out, "\n{}", table.heading);
    let mut line = |cells: &mut dyn Iterator<Item = &str>| {
        let mut text = String::from(" ");
        for (cell, widest) in cells.zip(&widths) {
            let _ = write!(text, " {cell}{}", " ".repeat(widest - width(cell) + 1));
        }
        let _ = writeln!(out, "{}", text.trim_end());
    };
    line(&mut table.columns.iter().copied());
    for row in &table.rows {
        line(&mut row.iter().map(String::as_str));
    }
    out
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The Monday of the week, in days since 1970 (which began on a Thursday). Weeks are UTC.
fn week(at_ms: i64) -> i64 {
    let day = at_ms.div_euclid(DAY_MS);
    day - (day + 3).rem_euclid(7)
}

fn date(day: i64) -> String {
    let text = xdis_store::format_utc_ms(day * DAY_MS);
    text.chars().take(10).collect()
}

#[derive(Debug, Serialize)]
struct Week {
    host: String,
    week: String,
    /// Only pictures of one height compare.
    height: u32,
    chunks: usize,
    /// The middle chunk's frames a second.
    speed: f64,
    settings: Vec<String>,
    changes: Vec<String>,
}

fn describe(video: &Video) -> String {
    let mut text = format!("crf {} preset {} lp {}", video.crf, video.preset, video.lp);
    if let Some(more) = &video.svt_av1_params {
        let _ = write!(text, " {more}");
    }
    text
}

fn weeks(encoded: &[Encoded], changes: &[HostChange]) -> Vec<Week> {
    let mut groups = BTreeMap::<(&str, u32, i64), Vec<&Encoded>>::new();
    for chunk in encoded {
        groups
            .entry((&chunk.host, chunk.height, week(chunk.ended_ms)))
            .or_default()
            .push(chunk);
    }
    let mut weeks = Vec::new();
    let mut before: Option<(&str, u32, i64, Vec<String>)> = None;
    for ((host, height, monday), chunks) in groups {
        let mut speeds: Vec<f64> = chunks
            .iter()
            .map(|chunk| chunk.frames as f64 * 1000.0 / chunk.ms as f64)
            .collect();
        speeds.sort_by(f64::total_cmp);
        let mut settings: Vec<_> = chunks.iter().map(|chunk| describe(&chunk.video)).collect();
        settings.sort();
        settings.dedup();
        let earlier = before
            .take()
            .filter(|(h, tall, ..)| (*h, *tall) == (host, height));
        // After a quiet week, a change in it belongs to this one.
        let since = earlier.as_ref().map_or(monday, |(_, _, last, _)| last + 7);
        let mut marks: Vec<String> = changes
            .iter()
            .filter(|change| change.host == host)
            .filter(|change| (since..=monday).contains(&week(change.at_ms)))
            .filter_map(|change| {
                let was = change.before.as_ref()?;
                Some(format!("{} {was} → {}", change.what, change.value))
            })
            .collect();
        if let Some((_, _, _, was)) = &earlier
            && *was != settings
        {
            marks.push(format!("settings now {}", settings.join("; ")));
        }
        before = Some((host, height, monday, settings.clone()));
        weeks.push(Week {
            host: host.to_owned(),
            week: date(monday),
            height,
            chunks: chunks.len(),
            speed: speeds[speeds.len() / 2],
            settings,
            changes: marks,
        });
    }
    weeks
}

fn speeds(store: &Store, args: &Args) -> Result<i32> {
    let since = (week(xdis_store::now_ms()) - 7 * i64::from(args.weeks - 1)) * DAY_MS;
    let weeks = weeks(&store.encoded_since(since)?, &store.host_changes()?);
    if args.json {
        println!("{}", serde_json::json!({ "weeks": weeks }));
    } else if weeks.is_empty() {
        eprintln!("xdis2: nothing was encoded in that time");
    } else {
        print!(
            "{}",
            lines(&Table {
                heading: "Frames a second of one slot, the middle chunk of each week",
                columns: &["machine", "picture", "week of", "fps", "chunks", "changed"],
                rows: weeks
                    .into_iter()
                    .map(|week| {
                        vec![
                            week.host,
                            format!("{}p", week.height),
                            week.week,
                            format!("{:.1}", week.speed),
                            week.chunks.to_string(),
                            week.changes.join(", "),
                        ]
                    })
                    .collect(),
            })
        );
    }
    Ok(exit::OK)
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    let store = env.store()?;
    let Some(title) = &args.title else {
        return speeds(&store, args);
    };
    let report = collect(&store, title, args.price)?;
    if args.json {
        println!("{}", serde_json::to_string(&report)?);
    } else if args.html {
        print!("{}", report.html());
    } else {
        print!("{}", report.text());
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_begin_on_monday() {
        // 2026-12-23 is a Wednesday.
        let wednesday = 1_798_000_000_000 / DAY_MS;
        assert_eq!(date(wednesday), "2026-12-23");
        assert_eq!(date(week(wednesday * DAY_MS)), "2026-12-21");
        assert_eq!(date(week((wednesday - 2) * DAY_MS)), "2026-12-21");
        assert_eq!(date(week((wednesday - 3) * DAY_MS)), "2026-12-14");
    }

    #[test]
    fn a_slower_week_shows_what_changed() {
        let chunk = |weeks: i64, ms, crf| Encoded {
            host: "north".into(),
            ended_ms: weeks * 7 * DAY_MS,
            ms,
            frames: 100,
            height: 1080,
            video: Video {
                crf,
                ..Video::default()
            },
        };
        let change = |weeks: i64, before: Option<&str>| HostChange {
            host: "north".into(),
            what: "FFmpeg".into(),
            at_ms: weeks * 7 * DAY_MS,
            value: "8.1".into(),
            before: before.map(str::to_owned),
        };
        let encoded = [
            chunk(1, 1000, 20),
            chunk(3, 2000, 20),
            chunk(3, 2000, 20),
            chunk(4, 2000, 28),
        ];
        let found = weeks(&encoded, &[change(1, None), change(2, Some("8.0"))]);
        assert_eq!(found.len(), 3);
        assert!(found[0].changes.is_empty());
        assert_eq!((found[1].speed, found[1].chunks), (50.0, 2));
        assert_eq!(found[1].changes, ["FFmpeg 8.0 → 8.1"]);
        assert!(found[2].changes[0].starts_with("settings now crf 28"));
    }

    #[test]
    fn the_guide_shows_a_report() {
        const HOUR: u64 = 3_600_000;
        const GIB: u64 = 1 << 30;
        let spent = |frames: u64, chunks, hours: f64, kwh| {
            let encode_ms = (hours * HOUR as f64) as u64;
            Spent {
                frames,
                chunks,
                encode_ms,
                index_ms: encode_ms / 90,
                join_ms: encode_ms / 200,
                copy_ms: encode_ms / 40,
                idle_ms: encode_ms / 30,
                kwh: Some(kwh),
                work_ms: encode_ms,
                power_ms: encode_ms,
                ..Spent::default()
            }
        };
        let episode = |number: i64, before, after, kwh| Episode {
            job: number,
            name: format!("My Show - S01E0{number}.mkv"),
            state: JobState::Published,
            before_bytes: before * GIB / 10,
            after_bytes: Some(after * GIB / 10),
            ms: Some(HOUR * (50 + number as u64) / 60),
            frames: 64_800,
            spent: spent(64_800, 27, 2.2, kwh),
        };
        let mut episodes = vec![
            episode(1, 82, 21, 0.61),
            episode(2, 79, 19, 0.58),
            episode(3, 91, 26, 0.66),
        ];
        let mut machines: Vec<_> = [
            ("workstation1", 0.58, spent(112_800, 47, 3.7, 1.02)),
            ("main", 0.25, spent(48_600, 20, 1.7, 0.51)),
            ("workstation2", 0.17, spent(33_000, 14, 1.2, 0.32)),
        ]
        .into_iter()
        .map(|(host, share, spent)| Machine {
            host: host.into(),
            share,
            spent,
        })
        .collect();
        let mut total = Spent::default();
        machines
            .iter()
            .for_each(|machine| total.add(&machine.spent));
        let all = machines.iter_mut().map(|machine| &mut machine.spent);
        let all = all.chain(episodes.iter_mut().map(|episode| &mut episode.spent));
        all.chain([&mut total])
            .for_each(|spent| spent.settle(Some(0.32)));
        let report = Report {
            title: "My Show, season 1".into(),
            published: 3,
            before_bytes: 252 * GIB / 10,
            after_bytes: 66 * GIB / 10,
            ms: Some(HOUR * 2),
            frames_per_second: Some(194_400.0 / 7200.0),
            total,
            episodes,
            machines,
            failures: vec![Failures {
                host: "workstation2".into(),
                kind: TaskKind::Encode,
                class: "transient",
                message: "the machine went offline".into(),
                times: 1,
            }],
        };
        crate::pages::assert_shown("docs/guides/library.md", "report", &report.text());

        // The page itself, as a picture that pages on GitHub can show.
        let page = report.html();
        let (_, rest) = page.split_once("<style>").unwrap();
        let (style, rest) = rest.split_once("</style>").unwrap();
        let (_, body) = rest.split_once("<body>").unwrap();
        let (body, _) = body.split_once("</body>").unwrap();
        let picture = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1120\" role=\"img\" \
             aria-label=\"The page of xdis2 report\">\n\
             <rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n\
             <foreignObject width=\"1000\" height=\"1120\">\n\
             <body xmlns=\"http://www.w3.org/1999/xhtml\">\n<style>{}</style>{body}</body>\n\
             </foreignObject>\n</svg>\n",
            style.replace("light dark", "light"),
        );
        crate::pages::assert_file("assets/report.svg", &picture);
    }

    #[test]
    fn a_page_shows_names_as_text() {
        assert_eq!(escape("<b> & \"c\""), "&lt;b&gt; &amp; &quot;c&quot;");
    }
}
