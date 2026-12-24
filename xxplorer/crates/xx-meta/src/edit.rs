//! Reading the details people can change, and changing them (V10). The caller gives a private
//! copy of the file: these write to it in place.

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, ensure};
use jiff::civil::DateTime;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{FileType, TaggedFile};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{Tag, items::Timestamp};
use xx_core::cloud;

use crate::{Format, clean, taken};

/// Photos above this are left alone: they are changed in memory.
const PHOTO_LIMIT: u64 = 512 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Details {
    Song(Song),
    /// When it was taken, as the camera's clock said.
    Photo(Option<DateTime>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track: Option<u32>,
    pub year: Option<u16>,
}

/// What to change; the rest stays as it is. An empty text or `Some(None)` removes the tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Song(SongChange),
    Taken(DateTime),
    /// Turn a JPEG a quarter, by the mark that says which way is up.
    Turn {
        right: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SongChange {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<Option<u32>>,
    pub year: Option<Option<u16>>,
}

impl Change {
    /// Whether it makes a difference to a file that says this.
    pub fn alters(&self, details: &Details) -> bool {
        match (self, details) {
            (Self::Song(change), Details::Song(song)) => {
                let mut changed = song.clone();
                update(&mut changed, change);
                changed != *song
            }
            (Self::Taken(date), Details::Photo(taken)) => *taken != Some(*date),
            _ => true,
        }
    }
}

/// Whether [`Change::Turn`] is for a file of this name.
pub fn turns(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default();
    ["jpg", "jpeg", "jpe"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

/// What can be changed in `path`. `None` for files that have no such details, or that can't be
/// read. Blocking.
pub fn details(path: &Path, format: Format) -> Option<Details> {
    let _local = cloud::no_downloads();
    if cloud::online_only(path) {
        return None;
    }
    let mut file = File::open(path).ok()?;
    match format {
        Format::Audio => Some(Details::Song(song(&open(&mut file, false).ok()?))),
        Format::Image => {
            let mut start = [0; 12];
            file.read_exact(&mut start).ok()?;
            if !taken::supported(&start) || file.metadata().ok()?.len() > PHOTO_LIMIT {
                return None;
            }
            Some(Details::Photo(date_taken(&mut file)))
        }
        _ => None,
    }
}

/// Make `change` in `file`, and check that it is there. Blocking.
pub fn apply(file: &mut File, change: &Change) -> anyhow::Result<()> {
    match change {
        Change::Song(change) => change_song(file, change),
        Change::Taken(date) => {
            ensure!(
                (1..=9999).contains(&date.year()),
                "The year must be 1 to 9999"
            );
            let date_text = date.strftime("%Y:%m:%d %H:%M:%S").to_string();
            rewrite(file, |photo| taken::set(photo, &date_text))?;
            ensure!(
                date_taken(file) == Some(*date),
                "The photo's date couldn't be changed"
            );
            Ok(())
        }
        Change::Turn { right } => {
            let now = taken::turned(orientation(file).unwrap_or(1), *right);
            rewrite(file, |photo| taken::turn(photo, now as u16))?;
            ensure!(
                orientation(file) == Some(now),
                "The photo couldn't be turned"
            );
            Ok(())
        }
    }
}

fn rewrite(
    file: &mut File,
    change: impl FnOnce(&[u8]) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<()> {
    ensure!(
        file.metadata()?.len() <= PHOTO_LIMIT,
        "The photo is too large"
    );
    let mut photo = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut photo)?;
    let photo = change(&photo)?;
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(&photo)?;
    Ok(())
}

fn orientation(file: &mut File) -> Option<u32> {
    file.rewind().ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut std::io::BufReader::new(file))
        .ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    field.value.get_uint(0)
}

fn date_taken(file: &mut File) -> Option<DateTime> {
    file.rewind().ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut std::io::BufReader::new(file))
        .ok()?;
    let field = exif.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)?;
    let exif::Value::Ascii(parts) = &field.value else {
        return None;
    };
    let text = std::str::from_utf8(parts.first()?).ok()?;
    DateTime::strptime("%Y:%m:%d %H:%M:%S", text.trim_end()).ok()
}

fn open(file: &mut File, covers: bool) -> anyhow::Result<TaggedFile> {
    let mut start = [0; 3];
    file.rewind()?;
    file.read_exact(&mut start)?;
    file.rewind()?;
    let probe = Probe::new(std::io::BufReader::new(file))
        .options(ParseOptions::new().read_cover_art(covers))
        .guess_file_type()?;
    // These two are also what is guessed for a file that merely has something like their sound
    // in it, such as FLAC in Ogg. An MP3 tag would break that.
    ensure!(
        !matches!(probe.file_type(), Some(FileType::Mpeg | FileType::Aac))
            || &start == b"ID3"
            || start[0] == 0xff && start[1] & 0xe0 == 0xe0,
        "Not a kind of song whose tags can be changed"
    );
    Ok(probe.read()?)
}

fn song(file: &TaggedFile) -> Song {
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Song::default();
    };
    let text = |text| clean(text).map(String::from).unwrap_or_default();
    Song {
        title: text(tag.title()),
        artist: text(tag.artist()),
        album: text(tag.album()),
        track: tag.track().filter(|track| *track > 0),
        year: tag.date().map(|date| date.year).filter(|year| *year > 0),
    }
}

fn change_song(file: &mut File, change: &SongChange) -> anyhow::Result<()> {
    let mut start = [0; 4];
    file.rewind()?;
    file.read_exact(&mut start)?;
    let mut tagged = open(file, true).context("Its tags can't be read")?;
    let before = tagged.properties().duration();
    let mut want = song(&tagged);

    // A file with only an old kind of tag gets the usual one as well.
    let usual = tagged.primary_tag_type();
    if tagged.primary_tag().is_none() {
        let mut tag = tagged
            .first_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(usual));
        tag.re_map(usual);
        tagged.insert_tag(tag);
    }
    // Every tag it has, as apps differ in which they read.
    let kinds: Vec<_> = tagged.tags().iter().map(Tag::tag_type).collect();
    let mut options = WriteOptions::default();
    // Older players only read the version it had.
    if matches!(&start, b"ID3\x02" | b"ID3\x03") {
        options.use_id3v23(true);
    }
    for kind in kinds {
        let Some(tag) = tagged.tag_mut(kind) else {
            continue;
        };
        set(tag, change);
        file.rewind()?;
        tag.save_to(file, options)
            .context("Its tags can't be written")?;
    }

    update(&mut want, change);
    let after = open(file, false).context("The changed file can't be read")?;
    ensure!(
        song(&after) == want,
        "This kind of file can't hold those details"
    );
    ensure!(
        after.properties().duration().abs_diff(before).as_secs() < 1,
        "The changed file doesn't play as long as before"
    );
    Ok(())
}

fn update(song: &mut Song, change: &SongChange) {
    let text = |old: &mut String, new: &Option<String>| {
        if let Some(new) = new {
            *old = new.trim().to_owned();
        }
    };
    text(&mut song.title, &change.title);
    text(&mut song.artist, &change.artist);
    text(&mut song.album, &change.album);
    song.track = change.track.unwrap_or(song.track);
    song.year = change.year.unwrap_or(song.year);
}

fn set(tag: &mut Tag, change: &SongChange) {
    let some = |text: &String| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    if let Some(title) = &change.title {
        match some(title) {
            Some(title) => tag.set_title(title),
            None => tag.remove_title(),
        }
    }
    if let Some(artist) = &change.artist {
        match some(artist) {
            Some(artist) => tag.set_artist(artist),
            None => tag.remove_artist(),
        }
    }
    if let Some(album) = &change.album {
        match some(album) {
            Some(album) => tag.set_album(album),
            None => tag.remove_album(),
        }
    }
    match change.track {
        Some(Some(track)) => tag.set_track(track),
        Some(None) => tag.remove_track(),
        None => {}
    }
    match change.year {
        Some(Some(year)) => tag.set_date(Timestamp {
            year,
            ..Timestamp::default()
        }),
        Some(None) => tag.remove_date(),
        None => {}
    }
}

#[cfg(test)]
mod tests;
