//! What Windows knows about file types (WIN-S04): what installed apps registered for an
//! extension. Asked once per extension; a new app's types show up the next time xxplorer starts.

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};

use xx_winapi::shell_new::{Perceived, association};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemType {
    /// None where Windows can't say what is in such a file: its contents have to.
    pub mime: Option<String>,
    /// Explorer's word for it.
    pub name: Option<String>,
    pub parents: Vec<String>,
}

#[derive(Default)]
pub struct System {
    /// By extension in lower case.
    types: Mutex<HashMap<String, Arc<SystemType>>>,
}

impl System {
    pub fn by_name(&self, name: &str) -> Option<Arc<SystemType>> {
        let extension = super::mime::extension(name)?.to_lowercase();
        let known = self.types.lock().unwrap().get(&extension).cloned();
        Some(known.unwrap_or_else(|| {
            let found = Arc::new(for_extension(&extension));
            let mut types = self.types.lock().unwrap();
            types.entry(extension).or_insert(found).clone()
        }))
    }

    pub fn by_mime(&self, mime: &str) -> Option<Arc<SystemType>> {
        let types = self.types.lock().unwrap();
        types
            .values()
            .find(|found| found.mime.as_deref() == Some(mime))
            .cloned()
    }
}

fn for_extension(extension: &str) -> SystemType {
    let found = association(&OsString::from(format!(".{extension}")));
    let media = match found.perceived {
        Some(Perceived::Text) => Some("text"),
        Some(Perceived::Image) => Some("image"),
        Some(Perceived::Audio) => Some("audio"),
        Some(Perceived::Video) => Some("video"),
        None => None,
    };
    let mime = (found.content_type)
        .map(|mime| mime.to_lowercase())
        .filter(|mime| {
            mime != super::mime::OCTET_STREAM
                && mime.split_once('/').is_some_and(|(media, rest)| {
                    !media.is_empty() && !rest.is_empty() && !rest.contains(['/', ' '])
                })
        })
        .or_else(|| Some(format!("{}/x-win.{extension}", media?)));
    SystemType {
        parents: (media == Some("text") && mime.as_deref() != Some("text/plain"))
            .then(|| "text/plain".into())
            .into_iter()
            .collect(),
        mime,
        // What Windows says about a type nobody registered.
        name: found.friendly_name.filter(|name| {
            !(name.to_lowercase().strip_suffix(" file")).is_some_and(|start| start == extension)
        }),
    }
}
