//! OpenDocument (`meta.xml`) and Office Open XML (`docProps/core.xml`, `docProps/app.xml`):
//! title, authors and pages (slides for presentations).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::{Media, clean};

/// Metadata parts are a few kB; anything far bigger isn't one.
const PART_LIMIT: u64 = 1 << 20;

pub(crate) fn read(path: &Path) -> Option<Media> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let mut part = |name: &str| -> Option<String> {
        let entry = zip.by_name(name).ok()?;
        let mut text = String::new();
        entry.take(PART_LIMIT).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(meta) = part("meta.xml") {
        return Some(odf(&meta));
    }
    let mut media = part("docProps/core.xml")
        .map(|core| ooxml_core(&core))
        .unwrap_or_default();
    if let Some(app) = part("docProps/app.xml") {
        media.pages = ooxml_pages(&app);
    }
    Some(media)
}

/// Each element's text, by local name, first occurrence; and the attributes of every start
/// or empty element, by local names.
fn fields(xml: &str, mut on_attr: impl FnMut(&str, &str, &str)) -> Vec<(String, String)> {
    let mut reader = Reader::from_str(xml);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut current: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_string();
                for a in e.attributes().flatten() {
                    let key = a.key.local_name().as_ref().to_string();
                    on_attr(&name, &key, &a.value);
                }
                current = Some(name);
            }
            Ok(Event::Empty(e)) => {
                let name = e.local_name().as_ref().to_string();
                for a in e.attributes().flatten() {
                    let key = a.key.local_name().as_ref().to_string();
                    on_attr(&name, &key, &a.value);
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(name) = &current {
                    let text = t.xml10_content();
                    let text: &str = text.as_ref();
                    match out.iter_mut().find(|(n, _)| n == name) {
                        // Text split around an entity arrives in pieces.
                        Some((_, v)) => v.push_str(text),
                        None => out.push((name.clone(), text.to_string())),
                    }
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Some(name) = &current {
                    let entity: &str = r.as_ref();
                    let numeric =
                        entity
                            .strip_prefix('#')
                            .and_then(|n| match n.strip_prefix('x') {
                                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                                None => n.parse().ok(),
                            });
                    let resolved = match (entity, numeric.and_then(char::from_u32)) {
                        (_, Some(c)) => c.to_string(),
                        ("amp", _) => "&".into(),
                        ("lt", _) => "<".into(),
                        ("gt", _) => ">".into(),
                        ("quot", _) => "\"".into(),
                        ("apos", _) => "'".into(),
                        _ => String::new(),
                    };
                    let resolved = resolved.as_str();
                    match out.iter_mut().find(|(n, _)| n == name) {
                        Some((_, v)) => v.push_str(resolved),
                        None => out.push((name.clone(), resolved.to_string())),
                    }
                }
            }
            Ok(Event::End(_)) => current = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn get<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn odf(meta: &str) -> Media {
    let mut pages = None;
    let f = fields(meta, |element, key, value| {
        if element == "document-statistic" && key == "page-count" {
            pages = value.parse::<u32>().ok().filter(|p| *p > 0);
        }
    });
    Media {
        title: clean(get(&f, "title")),
        // The person who wrote it; the last editor only when the creator isn't recorded.
        authors: clean(get(&f, "initial-creator")).or_else(|| clean(get(&f, "creator"))),
        pages,
        ..Media::default()
    }
}

pub(crate) fn ooxml_core(core: &str) -> Media {
    let f = fields(core, |_, _, _| {});
    Media {
        title: clean(get(&f, "title")),
        authors: clean(get(&f, "creator")),
        ..Media::default()
    }
}

/// Pages (Word) or slides (PowerPoint), as last saved by the editor.
pub(crate) fn ooxml_pages(app: &str) -> Option<u32> {
    let f = fields(app, |_, _, _| {});
    get(&f, "Pages")
        .or_else(|| get(&f, "Slides"))
        .and_then(|p| p.trim().parse::<u32>().ok())
        .filter(|p| *p > 0)
}
