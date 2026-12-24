//! What the readers made of a track of pictures, line by line, with the lines that are doubtful
//! (backlog.md G20.3). `ocr.py` writes it, and it stays beside the ledger.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xdis_core::Spec;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reading {
    pub language: String,
    /// Two: a neural one and Tesseract.
    pub readers: u32,
    /// What looked the words up, if there was anything for the language.
    pub dictionary: Option<String>,
    pub cues: Vec<Cue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cue {
    /// In milliseconds.
    pub start: i64,
    pub end: i64,
    pub text: String,
    /// What the other reader saw, when that is something else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    /// Words that are in no dictionary.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,
    /// The picture of a doubtful line: a PNG in Base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

impl Cue {
    pub fn doubtful(&self) -> bool {
        self.other.is_some() || !self.words.is_empty() || self.text.is_empty()
    }
}

/// The folder for readings beside the ledger.
pub fn folder(ledger: &Path) -> PathBuf {
    ledger.parent().unwrap_or(Path::new(".")).join("subtitles")
}

/// The last reading of one track, whichever job made it.
pub fn file(ledger: &Path, spec: &Spec, track: u32) -> PathBuf {
    folder(ledger).join(format!("{}-{track}.json", spec.reading_key()))
}

/// Keeps the reading that a task left at `made`. A reader without one left nothing.
pub fn keep(made: &Path, ledger: &Path, spec: &Spec, track: u32) -> io::Result<()> {
    let text = match std::fs::read(made) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let to = file(ledger, spec, track);
    std::fs::create_dir_all(folder(ledger))?;
    crate::files::write_atomic(&to, &text)
}

pub fn load(ledger: &Path, spec: &Spec, track: u32) -> io::Result<Option<Reading>> {
    match std::fs::read(file(ledger, spec, track)) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
