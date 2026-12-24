//! What `xv server` does when a viewer asks for more than the stream (see
//! [`xv_viewer::requests`]): opens links (BL-307) and shares one folder (W3.2, BL-209).
//!
//! The folder is the server's Downloads unless `files_folder` in `[server]` names another. A
//! device with the `files` grant may list it, take from it and add to it, without anyone at the
//! server approving each file. Nothing outside it can be named, and nothing in it is replaced.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use streetlight_proto::control::{ChatAuthor, ChatReply};
use streetlight_proto::transfer::{Direction, Phase, valid_name};
use xv_server::core::chat::{LocalAction, LocalRequest};
use xv_server::desktop::{Service, Status};
use xv_viewer::requests::{Entry, MAX_BYTES, Message, Reply, Request};

const MAX_URL: usize = 1500;
/// A promised file has this long to start.
const PROMISE: Duration = Duration::from_secs(30);

/// Which devices may open links here. Kept apart from Streetlight's own permissions, which have no
/// such thing.
pub(crate) struct OpenGrants {
    file: PathBuf,
    devices: Mutex<BTreeSet<String>>,
}

impl OpenGrants {
    /// A file that cannot be read grants nothing.
    pub fn load(server_dir: &Path) -> Self {
        let file = server_dir.join("open.json");
        let devices = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "open.json is damaged; no device may open links");
                BTreeSet::new()
            }),
            Err(_) => BTreeSet::new(),
        };
        Self {
            file,
            devices: Mutex::new(devices),
        }
    }

    pub fn has(&self, fingerprint: &str) -> bool {
        self.devices.lock().unwrap().contains(fingerprint)
    }

    pub fn set(&self, fingerprint: &str, allow: bool) -> std::io::Result<()> {
        let mut devices = self.devices.lock().unwrap();
        let mut next = devices.clone();
        let changed = if allow {
            next.insert(fingerprint.into())
        } else {
            next.remove(fingerprint)
        };
        if changed {
            crate::config::write_private(&self.file, &serde_json::to_vec(&next)?)?;
            *devices = next;
        }
        Ok(())
    }
}

/// A file the viewer said it will send, and where it goes.
struct Promise {
    name: String,
    folder: PathBuf,
    save_as: String,
    since: Instant,
}

pub(crate) struct Desk {
    folder: PathBuf,
    /// Placeholder capture: tests must not open a browser.
    fake: bool,
    room: Option<String>,
    last: u64,
    promise: Option<Promise>,
    replies: VecDeque<String>,
}

/// The folder `[server] files_folder` names, or Downloads.
pub(crate) fn folder(configured: Option<&Path>) -> PathBuf {
    let dirs = directories::UserDirs::new();
    let home = dirs.as_ref().map(|d| d.home_dir().to_path_buf());
    match configured {
        Some(path) => match (path.strip_prefix("~"), home) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => path.to_path_buf(),
        },
        None => dirs
            .as_ref()
            .and_then(|d| d.download_dir().map(Path::to_path_buf))
            .or_else(|| home.map(|home| home.join("Downloads")))
            .unwrap_or_else(|| "Downloads".into()),
    }
}

impl Desk {
    pub fn new(folder: PathBuf, fake: bool) -> Self {
        Self {
            folder,
            fake,
            room: None,
            last: 0,
            promise: None,
            replies: VecDeque::new(),
        }
    }

    /// Does what the viewer asked since the last call. Returns the links it opened.
    pub fn tick(
        &mut self,
        service: &Service,
        grants: &OpenGrants,
        out: &impl Fn(String),
    ) -> Vec<String> {
        let mut opened = Vec::new();
        let before = service.status();
        if before.chat_room != self.room {
            self.room = before.chat_room.clone();
            self.last = 0;
            self.promise = None;
            self.replies.clear();
        }
        let Some(room) = self.room.clone() else {
            return opened;
        };
        self.keep_promise(service, &before);
        let say = |action| {
            service.local_chat(LocalRequest {
                room: room.clone(),
                action,
            })
        };
        while let Some(reply) = self.replies.front() {
            match say(LocalAction::Post(reply.clone())) {
                ChatReply::RateLimited => break,
                _ => self.replies.pop_front(),
            };
        }
        let ChatReply::Page(messages) = say(LocalAction::Since(self.last)) else {
            return opened;
        };
        if messages.is_empty() {
            return opened;
        }
        // A message does not say which viewer wrote it, so it counts only while there is one.
        let after = service.status();
        let alone = before.watchers.is_empty()
            && after.watchers.is_empty()
            && before.client_fingerprint == after.client_fingerprint;
        for message in messages {
            self.last = message.id;
            if message.author != ChatAuthor::Viewer {
                continue;
            }
            let Ok(request) = serde_json::from_str::<Message<Request>>(&message.text) else {
                continue;
            };
            let body = if alone {
                self.handle(request.body, service, &after, grants, out, &mut opened)
            } else {
                Err("others are watching this stream".into())
            };
            let reply = Message {
                xv: request.xv,
                body: body.unwrap_or_else(Reply::Refused),
            };
            match serde_json::to_string(&reply) {
                Ok(text) if text.len() <= MAX_BYTES => self.replies.push_back(text),
                _ => tracing::warn!("an answer to a viewer was too long to send"),
            }
        }
        opened
    }

    fn handle(
        &mut self,
        request: Request,
        service: &Service,
        status: &Status,
        grants: &OpenGrants,
        out: &impl Fn(String),
        opened: &mut Vec<String>,
    ) -> Result<Reply, String> {
        let device = status
            .client_fingerprint
            .as_ref()
            .and_then(|fp| status.devices.iter().find(|d| d.fingerprint == *fp))
            .ok_or("only a paired device can ask for this")?;
        let files = |direction: Direction| {
            if direction.allowed(device.permissions) {
                Ok(())
            } else {
                Err("this device does not have the files permission".to_string())
            }
        };
        match request {
            Request::Open { url } => {
                if !grants.has(&device.fingerprint) {
                    return Err(
                        "this device may not open links; on the server, run `xv server allow \
                         DEVICE open`"
                            .into(),
                    );
                }
                check_url(&url)?;
                if !self.fake {
                    open_in_browser(&url).map_err(|e| format!("no browser started: {e}"))?;
                }
                out(format!("\"{}\" opened {url}", device.name));
                opened.push(url);
                Ok(Reply::Done(String::new()))
            }
            Request::List { path, from } => {
                files(Direction::ToViewer)?;
                list(&self.inside(&path)?, from)
            }
            Request::Get { path } => {
                files(Direction::ToViewer)?;
                let path = self.inside(&path)?;
                if path == self.root()? {
                    return Err("name a file or folder in the shared folder".into());
                }
                let room = status
                    .files_room
                    .as_ref()
                    .and_then(|id| service.session_files(id))
                    .ok_or("this session has no file transfer")?;
                room.offer_path(&path)
                    .map_err(|why| format!("{why:?}"))
                    .map(|_| Reply::Done(String::new()))
            }
            Request::Put { path, name, number } => {
                files(Direction::ToHost)?;
                let (folder, save_as) = self.place(&path, &name, number)?;
                let shown = folder.join(&save_as).display().to_string();
                self.promise = Some(Promise {
                    name,
                    folder,
                    save_as,
                    since: Instant::now(),
                });
                Ok(Reply::Done(shown))
            }
        }
    }

    /// Accepts the offer that was promised, into the place it was promised for.
    fn keep_promise(&mut self, service: &Service, status: &Status) {
        let Some(promise) = &self.promise else { return };
        if promise.since.elapsed() >= PROMISE {
            self.promise = None;
            return;
        }
        let Some(room) = status
            .files_room
            .as_ref()
            .and_then(|id| service.session_files(id))
        else {
            return;
        };
        let Some(offer) = room
            .status(Direction::ToHost)
            .filter(|t| t.phase == Phase::Pending && t.manifest.name == promise.name)
        else {
            return;
        };
        let Some(id) = offer.id.parse().ok() else {
            return;
        };
        if let Err(why) = room.approve_in_directory(id, &promise.folder, Some(&promise.save_as)) {
            tracing::warn!(?why, "a file could not be saved in the shared folder");
            room.exchange(streetlight_proto::transfer::Action::Cancel {
                direction: Direction::ToHost,
                id,
            });
        }
        self.promise = None;
    }

    fn root(&self) -> Result<PathBuf, String> {
        self.folder.canonicalize().map_err(|_| {
            format!(
                "the server's shared folder {} is not there",
                self.folder.display()
            )
        })
    }

    /// The real path of something that exists in the shared folder.
    fn inside(&self, path: &str) -> Result<PathBuf, String> {
        let root = self.root()?;
        let home = || directories::UserDirs::new().map(|d| d.home_dir().to_path_buf());
        let full = match path.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => home()
                .ok_or("the server has no home folder")?
                .join(rest.trim_start_matches(['/', '\\'])),
            _ => root.join(path),
        };
        // The same answer for both, so that asking tells nothing about the rest of the disk.
        full.canonicalize()
            .ok()
            .filter(|real| real.starts_with(&root))
            .ok_or_else(|| format!("nothing by that name in {}", self.folder.display()))
    }

    /// Where a new file goes: in the folder `path` names, or by that name if there is none.
    fn place(&self, path: &str, name: &str, number: bool) -> Result<(PathBuf, String), String> {
        let trimmed = path.trim_end_matches(['/', '\\']);
        let (folder, save_as) = match self.inside(path) {
            Ok(folder) if folder.is_dir() => (folder, name),
            _ if trimmed != path => return Err(format!("there is no folder {path}")),
            _ => match path.rsplit_once(['/', '\\']) {
                Some((parent, last)) => {
                    let parent = if parent.is_empty() { "/" } else { parent };
                    (self.inside(parent)?, last)
                }
                None => (self.root()?, path),
            },
        };
        if !valid_name(save_as) {
            return Err("that name cannot be used for a file here".into());
        }
        let taken = |name: &str| folder.join(name).symlink_metadata().is_ok();
        if !taken(save_as) {
            return Ok((folder.clone(), save_as.into()));
        }
        if !number {
            return Err(format!(
                "{} is there already",
                folder.join(save_as).display()
            ));
        }
        let (stem, extension) = match save_as.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
            _ => (save_as, String::new()),
        };
        (2..1000)
            .map(|n| format!("{stem} ({n}){extension}"))
            .find(|name| valid_name(name) && !taken(name))
            .map(|name| (folder.clone(), name))
            .ok_or_else(|| "there are too many files by that name".into())
    }
}

/// One page of a folder, by name. What could not be sent, such as an odd name, is left out.
fn list(folder: &Path, from: usize) -> Result<Reply, String> {
    let read = std::fs::read_dir(folder).map_err(|e| format!("cannot list that: {e}"))?;
    let mut all: Vec<Entry> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            (valid_name(&name) && !meta.is_symlink()).then(|| Entry {
                name,
                folder: meta.is_dir(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs()),
            })
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    let total = all.len();
    let mut room = MAX_BYTES - 150;
    let entries: Vec<Entry> = all
        .into_iter()
        .skip(from)
        .take_while(|entry| {
            let size = serde_json::to_string(entry).map_or(usize::MAX, |t| t.len() + 1);
            let fits = size <= room;
            room = room.saturating_sub(size);
            fits
        })
        .collect();
    let end = from.saturating_add(entries.len());
    Ok(Reply::Entries {
        next: (end < total && !entries.is_empty()).then_some(end),
        entries,
    })
}

/// Only plain web addresses: nothing that names a file, another program or a shell's syntax.
pub(crate) fn check_url(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("only http and https links can be opened")?;
    if url.len() > MAX_URL {
        return Err("that link is too long".into());
    }
    if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
        return Err("that link has no host".into());
    }
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b);
    if !url.bytes().all(allowed) {
        return Err("that link has characters a web address cannot hold; encode them".into());
    }
    Ok(())
}

fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = Command::new("xdg-open");
    let mut child = command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_open() {
        for good in [
            "https://example.com",
            "HTTP://192.168.1.2:8080/a?b=c&d=%20#e",
        ] {
            assert_eq!(check_url(good), Ok(()), "{good}");
        }
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "--help",
            "https://",
            "https:///x",
            "https://a b",
            "https://a\n",
            "https://a\"b",
            "https://a`b`",
            "https://é.com",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        assert!(check_url(&format!("https://a/{}", "b".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn nothing_outside_the_folder_can_be_named() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir_all(shared.join("sub")).unwrap();
        std::fs::write(shared.join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("secret"), "s").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path(), shared.join("out")).unwrap();
        let desk = Desk::new(shared.clone(), true);
        let root = shared.canonicalize().unwrap();
        assert_eq!(desk.inside("").unwrap(), root);
        assert_eq!(desk.inside("sub/../a.txt").unwrap(), root.join("a.txt"));
        assert_eq!(desk.inside(root.to_str().unwrap()).unwrap(), root);
        let secret = dir.path().join("secret");
        for bad in ["../secret", "..", "out/secret", "out", "/", "~", "missing"] {
            assert!(desk.inside(bad).is_err(), "{bad}");
        }
        assert!(desk.inside(secret.to_str().unwrap()).is_err());

        let at = |path: &str, number| desk.place(path, "a.txt", number);
        assert_eq!(at("sub", false), Ok((root.join("sub"), "a.txt".into())));
        assert_eq!(at("sub/b", false), Ok((root.join("sub"), "b".into())));
        assert_eq!(at("c", false), Ok((root.clone(), "c".into())));
        assert!(at("", false).unwrap_err().contains("already"));
        assert_eq!(at("", true), Ok((root.clone(), "a (2).txt".into())));
        for bad in ["../x", "out/x", "none/x", "none/", "/x"] {
            assert!(at(bad, true).is_err(), "{bad}: {:?}", at(bad, true));
        }
    }

    #[test]
    fn a_large_folder_comes_in_pages_that_fit() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..200 {
            std::fs::write(dir.path().join(format!("a long file name {n:03}")), "x").unwrap();
        }
        let (mut names, mut from) = (Vec::new(), 0);
        loop {
            let reply = list(dir.path(), from).unwrap();
            let text = serde_json::to_string(&Message {
                xv: u64::MAX,
                body: reply.clone(),
            })
            .unwrap();
            assert!(text.len() <= MAX_BYTES, "{}", text.len());
            let Reply::Entries { entries, next } = reply else {
                panic!()
            };
            names.extend(entries.into_iter().map(|e| e.name));
            match next {
                Some(next) => from = next,
                None => break,
            }
        }
        assert_eq!(names.len(), 200);
        assert!(names.is_sorted());
    }

    #[test]
    fn grants_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let grants = OpenGrants::load(dir.path());
        assert!(!grants.has("aa"));
        grants.set("aa", true).unwrap();
        assert!(OpenGrants::load(dir.path()).has("aa"));
        grants.set("aa", false).unwrap();
        assert!(!OpenGrants::load(dir.path()).has("aa"));
    }
}
