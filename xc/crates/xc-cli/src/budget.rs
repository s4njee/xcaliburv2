//! `xc create --budget`: the best compression that a length of time allows (CMP-3).

use crate::progress;
use std::io::Write;
use std::time::Duration;
use xc_core::archive::Format;
use xc_core::codec::{Choice, Filter};
use xc_core::entry::Source;
use xc_core::{Error, Result, tarball};

pub(crate) fn parse(text: &str) -> std::result::Result<Duration, String> {
    let budget = x_time::parse_duration(text).map_err(|error| error.to_string())?;
    if budget < Duration::from_secs(1) {
        return Err("a budget is at least 1s".into());
    }
    Ok(budget)
}

fn filter(format: Format) -> Result<Filter> {
    match format {
        Format::Tar(filter) if filter.levels().is_some() => Ok(filter),
        _ => Err(Error::invalid_request(
            "--budget chooses the level of a compressed tar, such as NAME.tar.zst or NAME.tar.xz",
        )),
    }
}

pub(crate) fn check(format: Format) -> Result<()> {
    filter(format).map(drop)
}

fn time(time: Duration) -> String {
    match time.as_secs() {
        0 => "less than a second".to_owned(),
        _ => format!("about {}", x_term::fmt::elapsed(time)),
    }
}

/// Choose the level, and say so.
pub(crate) fn level(sources: &[Source], format: Format, budget: Duration) -> Result<Option<u32>> {
    let filter = filter(format)?;
    let choice = tarball::fit(sources, filter, budget)?;
    let Choice { level, size, .. } = choice;
    let words = format!(
        "xc: level {}: about {} in {}",
        level.unwrap_or(0),
        progress::amount(size),
        time(choice.time)
    );
    if !choice.fits {
        progress::warning_line(format!("{words}. No level of this format is fast enough."));
    } else if !progress::quiet() {
        progress::warning_line(words);
    }
    Ok(level)
}

/// What every format could do in that time, for a dry run.
pub(crate) fn compare(out: &mut dyn Write, sources: &[Source], budget: Duration) -> Result<()> {
    writeln!(out, "Within {}:", x_term::fmt::elapsed(budget))?;
    for (filter, end) in [
        (Filter::Zstd, ".tar.zst"),
        (Filter::Xz, ".tar.xz"),
        (Filter::Bzip2, ".tar.bz2"),
        (Filter::Gzip, ".tar.gz"),
    ] {
        let choice = tarball::fit(sources, filter, budget)?;
        let late = if choice.fits { "" } else { ", too slow" };
        writeln!(
            out,
            "  {end:<8}  level {:>2}  about {:>9} in {}{late}",
            choice.level.unwrap_or(0),
            progress::amount(choice.size),
            time(choice.time)
        )?;
    }
    Ok(())
}
