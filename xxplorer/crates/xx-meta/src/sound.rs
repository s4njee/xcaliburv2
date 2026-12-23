//! Audio: length, bit rate and the primary tag's artist, album, track number and title.

use std::path::Path;

use lofty::config::ParseOptions;
use lofty::prelude::*;
use lofty::probe::Probe;

use crate::{Media, clean};

pub(crate) fn read(path: &Path) -> Option<Media> {
    let file = Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_cover_art(false))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let props = file.properties();
    let duration = props.duration().as_millis();
    let tag = file.primary_tag().or_else(|| file.first_tag());
    Some(Media {
        duration_ms: (duration > 0).then(|| u64::try_from(duration).unwrap_or(u64::MAX)),
        bitrate: props
            .audio_bitrate()
            .or(props.overall_bitrate())
            .filter(|b| *b > 0),
        artist: tag.and_then(|t| clean(t.artist())),
        album: tag.and_then(|t| clean(t.album())),
        track: tag.and_then(|t| t.track()).filter(|n| *n > 0),
        title: tag.and_then(|t| clean(t.title())),
        ..Media::default()
    })
}
