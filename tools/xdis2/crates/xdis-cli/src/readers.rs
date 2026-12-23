//! Whether this machine can read the picture subtitles of a title, said before it starts
//! (backlog.md G20.4).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use xdis_core::{Spec, SubAction, Tools};
use xdis_pipeline::tools::{ResolvedTools, expand};

/// What `ocr.py --check` says of a language.
#[derive(Debug, Deserialize)]
struct Reader {
    language: String,
    /// The name of its Tesseract model.
    code: String,
    /// None without Tesseract.
    tesseract: Option<bool>,
    /// The neural reader can read this language, and its model is here.
    neural: Option<bool>,
}

/// One line for each language that has no reader, or only one of the two that it could have.
pub(crate) fn warnings<'a>(
    tools: &Tools,
    specs: impl IntoIterator<Item = &'a Spec>,
) -> Vec<String> {
    // Each language's tracks, with the number of files that have them.
    let mut tracks = BTreeMap::<String, BTreeMap<u32, usize>>::new();
    for spec in specs {
        for track in &spec.decision.subtitles {
            if let SubAction::Ocr { language } = &track.action {
                let files = tracks.entry(language.clone()).or_default();
                *files.entry(track.ordinal).or_default() += 1;
            }
        }
    }
    if tracks.is_empty() {
        return Vec::new();
    }
    let readers = match check(tools, tracks.keys()) {
        Ok(readers) => readers,
        Err(error) => {
            return vec![format!("the subtitle reader does not work here: {error:#}")];
        }
    };
    let folder = tools.tessdata.as_deref().map(expand);
    let found = |program: &str| installed(program);
    readers
        .iter()
        .filter_map(|reader| {
            let which = named(&tracks[&reader.language]);
            warning(reader, &which, folder.as_deref(), &found)
        })
        .collect()
}

fn check<'a>(tools: &Tools, languages: impl Iterator<Item = &'a String>) -> Result<Vec<Reader>> {
    let tools = ResolvedTools::resolve(tools);
    let mut command = Command::new(&tools.ocr_python);
    if let Some(folder) = &tools.tessdata {
        command.env("TESSDATA_PREFIX", folder);
    }
    let mut child = command
        .args(["-", "--check"])
        .args(languages)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("start {}", tools.ocr_python.display()))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    // It may end before it has read everything, and then its error says more.
    let _ = std::io::Write::write_all(&mut stdin, xdis_pipeline::OCR_PY.as_bytes());
    drop(stdin);
    let out = child.wait_with_output()?;
    let error = String::from_utf8_lossy(&out.stderr);
    ensure!(
        out.status.success(),
        "{}",
        error.lines().last().unwrap_or("it failed")
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// `track 2 of 12 files`, by the most files first.
fn named(tracks: &BTreeMap<u32, usize>) -> String {
    let mut words: Vec<_> = tracks
        .iter()
        .map(|(track, files)| {
            let plural = if *files == 1 { "" } else { "s" };
            format!("subtitle track {} of {files} file{plural}", track + 1)
        })
        .collect();
    let more = words.len().saturating_sub(3);
    words.truncate(3);
    if more > 0 {
        words.push(format!("{more} more"));
    }
    words.join(", ")
}

fn warning(
    reader: &Reader,
    tracks: &str,
    folder: Option<&Path>,
    found: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let language = &reader.language;
    match reader.tesseract {
        Some(true) if reader.neural == Some(false) => Some(format!(
            "{language}: only Tesseract reads {tracks}, without the second reader that finds its \
             mistakes; to get that: scripts/install-ocr.sh"
        )),
        Some(true) => None,
        Some(false) => Some(format!(
            "{language}: no model reads {tracks}, so these files would fail; {}",
            install(&reader.code, folder, found)
        )),
        None => Some(format!(
            "{language}: {tracks} cannot be read, so these files would fail: Tesseract is not \
             installed here; {}",
            install(&reader.code, folder, found)
        )),
    }
}

/// The command that gets a model.
fn install(code: &str, folder: Option<&Path>, found: &dyn Fn(&str) -> bool) -> String {
    if let Some(folder) = folder {
        let to =
            x_hosts::ssh::sh_quote(&folder.join(format!("{code}.traineddata")).to_string_lossy());
        return format!(
            "to get it: curl -fLo {to} \
             https://github.com/tesseract-ocr/tessdata_best/raw/main/{code}.traineddata"
        );
    }
    let command = if found("pacman") {
        format!("sudo pacman -S tesseract-data-{code}")
    } else if found("apt") {
        format!("sudo apt install tesseract-ocr-{}", code.replace('_', "-"))
    } else if found("dnf") {
        format!("sudo dnf install tesseract-langpack-{code}")
    } else if found("brew") {
        "brew install tesseract tesseract-lang".to_owned()
    } else {
        return format!("install Tesseract's model {code}");
    };
    format!("to get it: {command}")
}

fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|folder| folder.join(program).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(tesseract: Option<bool>, neural: Option<bool>) -> Reader {
        Reader {
            language: "chi".into(),
            code: "chi_sim".into(),
            tesseract,
            neural,
        }
    }

    #[test]
    fn a_missing_model_comes_with_its_command() {
        let apt = |program: &str| program == "apt";
        let say = |reader: &Reader, folder| warning(reader, "track 1", folder, &apt);
        assert_eq!(say(&reader(Some(true), None), None), None);
        assert_eq!(say(&reader(Some(true), Some(true)), None), None);
        let one = say(&reader(Some(true), Some(false)), None).unwrap();
        assert!(one.contains("install-ocr.sh"), "{one}");
        let none = say(&reader(Some(false), None), None).unwrap();
        assert!(
            none.ends_with("apt install tesseract-ocr-chi-sim"),
            "{none}"
        );
        let folder = Some(Path::new("/a b"));
        let own = say(&reader(Some(false), None), folder).unwrap();
        assert!(own.contains("'/a b/chi_sim.traineddata' https"), "{own}");
        let program = say(&reader(None, None), None).unwrap();
        assert!(program.contains("not installed here"), "{program}");
    }

    #[test]
    fn tracks_are_counted() {
        let tracks = BTreeMap::from([(0, 12), (3, 1)]);
        assert_eq!(
            named(&tracks),
            "subtitle track 1 of 12 files, subtitle track 4 of 1 file"
        );
    }
}
