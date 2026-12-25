//! `xdis2 job doubts` and `xdis2 job correct`: subtitle lines that may be read wrongly, and the
//! right text for them (backlog.md G20.3).

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use x_term::exit;
use xdis_core::{Correction, SubAction};
use xdis_pipeline::cues::stamp;
use xdis_pipeline::readings::{self, Cue, Reading};
use xdis_store::{JobRow, Store};

use crate::cli::Env;
use crate::report::escape;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The job's number, as `xdis2 job list` shows it
    job: i64,
    /// A web page with the picture of each line, on standard output
    #[arg(long, conflicts_with = "json")]
    html: bool,
    /// One JSON object per line, with its picture
    #[arg(long)]
    json: bool,
}

#[derive(Debug, clap::Args)]
pub(crate) struct CorrectArgs {
    /// The job's number, as `xdis2 job list` shows it
    job: i64,
    /// When the subtitle starts, as `job doubts` says it, such as 0:12:03.5
    time: String,
    /// Its text, one argument for each row. An empty one removes the subtitle
    #[arg(required = true, value_name = "ROW")]
    rows: Vec<String>,
    /// The subtitle track, when more than one was read
    #[arg(long, value_name = "N")]
    track: Option<u32>,
}

/// One track as it was last read.
pub(crate) struct Track {
    pub ordinal: u32,
    pub reading: Reading,
    corrections: Vec<Correction>,
}

impl Track {
    fn correction(&self, cue: &Cue) -> Option<&Correction> {
        let mut made = self.corrections.iter();
        made.find(|right| right.start_ms == cue.start)
    }

    /// How many doubtful lines nobody has put right.
    pub fn open(&self) -> usize {
        let cues = self.reading.cues.iter();
        cues.filter(|cue| cue.doubtful() && self.correction(cue).is_none())
            .count()
    }
}

/// The tracks of a job that were read from pictures, those that have a list of lines.
pub(crate) fn tracks(store: &Store, ledger: &Path, job: &JobRow) -> Result<Vec<Track>> {
    let mut found = Vec::new();
    for track in &job.spec.decision.subtitles {
        if !matches!(track.action, SubAction::Ocr { .. }) {
            continue;
        }
        let reading = readings::load(ledger, &job.spec, track.ordinal)
            .with_context(|| format!("the lines of subtitle track {}", track.ordinal))?;
        if let Some(reading) = reading {
            found.push(Track {
                ordinal: track.ordinal,
                reading,
                corrections: store.corrections(&job.spec, track.ordinal)?,
            });
        }
    }
    Ok(found)
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    let store = env.store()?;
    let job = store.job(args.job)?;
    let tracks = tracks(&store, &env.database()?, &job)?;
    if tracks.is_empty() {
        eprintln!(
            "xdis2: job {} has no list of subtitle lines; it is made when the pictures are read",
            job.id
        );
        return Ok(exit::NO_INPUT);
    }
    if args.html {
        print!("{}", page(&job, &tracks));
        return Ok(exit::OK);
    }
    for track in &tracks {
        if !args.json {
            println!("{}", heading(track));
        }
        for cue in track.reading.cues.iter().filter(|cue| cue.doubtful()) {
            let right = track.correction(cue);
            if args.json {
                let line = serde_json::json!({"track": track.ordinal, "line": cue,
                    "correction": right.map(|right| &right.text)});
                println!("{line}");
                continue;
            }
            println!("  {}  {}", stamp(cue.start, '.'), row(&cue.text));
            for why in reasons(cue) {
                println!("                {why}");
            }
            if let Some(right) = right {
                println!("                corrected: {}", row(&right.text));
            }
        }
    }
    Ok(exit::OK)
}

fn heading(track: &Track) -> String {
    let reading = &track.reading;
    let mut text = format!(
        "Subtitle track {} ({}): {} of {} lines are doubtful",
        track.ordinal,
        reading.language,
        track.open(),
        reading.cues.len()
    );
    if reading.readers < 2 {
        text.push_str(". Only one reader was there, so nothing could be compared");
    }
    if reading.dictionary.is_none() {
        text.push_str(". No dictionary of the language was found on this machine");
    }
    text
}

fn row(text: &str) -> String {
    if text.is_empty() {
        "(no text)".into()
    } else {
        text.replace('\n', " / ")
    }
}

fn reasons(cue: &Cue) -> Vec<String> {
    let mut why = Vec::new();
    if let Some(other) = &cue.other {
        why.push(format!("the other reader: {}", row(other)));
    }
    if !cue.words.is_empty() {
        why.push(format!("in no dictionary: {}", cue.words.join(", ")));
    }
    why
}

fn page(job: &JobRow, tracks: &[Track]) -> String {
    let title = job.spec.output.file_stem().unwrap_or_default();
    let title = escape(&title.to_string_lossy());
    let mut page = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n<title>{title}</title>\n<style>\n\
         :root {{ color-scheme: light dark }}\n\
         body {{ font: 16px/1.5 system-ui, sans-serif; max-width: 60rem; margin: 2rem auto; \
         padding: 0 1rem }}\n\
         section {{ border-top: 1px solid #8884; padding: 1rem 0 }}\n\
         img {{ display: block; max-width: 100%; background: #fff; padding: .5rem }}\n\
         p {{ margin: .4rem 0; white-space: pre-line }}\n\
         </style></head><body>\n<h1>{title}</h1>\n"
    );
    for track in tracks {
        let _ = writeln!(page, "<h2>{}</h2>", escape(&heading(track)));
        for cue in track.reading.cues.iter().filter(|cue| cue.doubtful()) {
            let _ = writeln!(page, "<section><p>{}</p>", stamp(cue.start, '.'));
            if let Some(picture) = &cue.picture {
                let picture = escape(picture);
                let _ = writeln!(
                    page,
                    "<img alt=\"The subtitle as it is on the disc\" src=\"data:image/png;base64,{picture}\">"
                );
            }
            let _ = writeln!(page, "<p><strong>{}</strong></p>", escape(&cue.text));
            for why in reasons(cue) {
                let _ = writeln!(page, "<p>{}</p>", escape(&why));
            }
            if let Some(right) = track.correction(cue) {
                let _ = writeln!(page, "<p>Corrected: {}</p>", escape(&row(&right.text)));
            }
            page.push_str("</section>\n");
        }
    }
    page.push_str("</body></html>\n");
    page
}

/// Hours, minutes and seconds, as few of them as there are, in milliseconds.
fn time(text: &str) -> Option<i64> {
    let (clock, rest) = text.split_once(['.', ',']).unwrap_or((text, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if clock.split(':').count() > 3 || !clock.split(':').all(digits) || !digits(rest) {
        return None;
    }
    let mut seconds: i64 = 0;
    for part in clock.split(':') {
        seconds = seconds
            .checked_mul(60)?
            .checked_add(part.parse::<i32>().ok()?.into())?;
    }
    let ms: i64 = format!("{rest:0<3}")[..3].parse().ok()?;
    seconds.checked_mul(1000)?.checked_add(ms)
}

pub(crate) fn correct(env: &Env, args: &CorrectArgs) -> Result<i32> {
    let at = time(&args.time)
        .with_context(|| format!("{} is not a time such as 0:12:03.5", args.time))?;
    // A blank row would end the subtitle in SubRip.
    let rows: Vec<_> = args.rows.iter().map(|row| row.trim()).collect();
    ensure!(
        rows == [""]
            || rows
                .iter()
                .all(|row| !row.is_empty() && !row.contains(['\n', '\r'])),
        "give one argument for each row, and none of them empty"
    );
    let mut store = env.store()?;
    let job = store.job(args.job)?;
    let mut tracks = tracks(&store, &env.database()?, &job)?;
    if let Some(wanted) = args.track {
        tracks.retain(|track| track.ordinal == wanted);
    }
    let track = match tracks.as_slice() {
        [track] => track,
        [] => bail!(
            "job {} has no list of lines for that subtitle track",
            job.id
        ),
        several => bail!(
            "say which track with --track: {}",
            several
                .iter()
                .map(|track| format!("{} ({})", track.ordinal, track.reading.language))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let cues = track.reading.cues.iter();
    let cue = cues
        .min_by_key(|cue| (cue.start - at).abs())
        .filter(|cue| (cue.start - at).abs() < 1000)
        .with_context(|| format!("no subtitle of track {} starts then", track.ordinal))?;
    let right = Correction {
        start_ms: cue.start,
        end_ms: cue.end,
        text: rows.join("\n"),
    };
    store.correct(&job.spec, track.ordinal, &right)?;
    println!("{}  {}", stamp(cue.start, '.'), row(&cue.text));
    println!("          now {}", row(&right.text));
    if job.state == xdis_core::JobState::Published {
        eprintln!(
            "xdis2: `xdis2 redo subtitles {}` puts this and your other corrections into the file",
            job.id
        );
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_as_people_type_them() {
        assert_eq!(time("0:12:03.5"), Some(723_500));
        assert_eq!(time("12:03"), Some(723_000));
        assert_eq!(time("01:00:00,042"), Some(3_600_042));
        for bad in ["", "1:2:3:4", "x", "-1", "1:", "3.", "1.é"] {
            assert_eq!(time(bad), None, "{bad}");
        }
    }
}
