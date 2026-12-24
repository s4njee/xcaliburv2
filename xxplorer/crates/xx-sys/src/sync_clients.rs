//! The Nextcloud and ownCloud desktop clients on Linux (V19), asked over the socket that their
//! Dolphin plugins use: lines of text, `COMMAND:argument`. The client says which folders it keeps
//! in step when a program connects, and answers in order, so a question is followed by
//! `VERSION:` and everything before the version is its answer. In between come lines about other
//! files, whenever their state changes.
//!
//! The client reads one line for each question, trims it, and takes several paths apart at
//! U+001E. A path that wouldn't survive that is never sent: it could ask about, or act on,
//! another file.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use xx_core::cloud::{CloudState, CloudStatus};

/// Their folders in `$XDG_RUNTIME_DIR`, which only the user can enter.
const CLIENTS: [&str; 2] = ["Nextcloud", "ownCloud"];
/// The client answers from its own database, in well under a millisecond, unless it hangs.
const PATIENCE: Duration = Duration::from_millis(1500);
/// What the user waits for with the menu's click, as in Dolphin.
const MENU_PATIENCE: Duration = Duration::from_millis(100);
/// Before trying a client again that hung or went away.
const PAUSE: Duration = Duration::from_secs(15);
/// More than any answer; a client that sends this much is not one.
const MOST: usize = 4 << 20;
const SEPARATOR: &str = "\u{1e}";

/// A row that the client wants in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// What to send for it.
    pub command: String,
    pub label: String,
    pub enabled: bool,
}

/// The rows of one client, under its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub title: String,
    pub actions: Vec<Action>,
}

struct Client {
    name: &'static str,
    socket: PathBuf,
    link: Mutex<Option<Link>>,
    /// Not before this.
    pause: Mutex<Option<Instant>>,
    /// The folders it keeps in step: empty while there is no link.
    roots: RwLock<Vec<PathBuf>>,
}

/// The clients of one runtime folder.
pub struct Clients(Vec<Client>);

/// Those of this session.
pub fn session() -> &'static Clients {
    static SESSION: LazyLock<Clients> = LazyLock::new(|| {
        let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let uid = rustix::process::getuid().as_raw();
        Clients::in_folder(&folder.unwrap_or_else(|| format!("/run/user/{uid}").into()))
    });
    &SESSION
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl Clients {
    pub fn in_folder(runtime: &Path) -> Self {
        let client = |name| Client {
            name,
            socket: runtime.join(name).join("socket"),
            link: Mutex::default(),
            pause: Mutex::default(),
            roots: RwLock::default(),
        };
        Self(CLIENTS.map(client).into())
    }

    /// Whether any may be running. Quick.
    pub fn any(&self) -> bool {
        self.0.iter().any(|client| client.socket.exists())
    }

    /// Connect to those that run, and hear about folders added since. Blocking.
    pub fn refresh(&self) {
        for client in &self.0 {
            client.ask(None);
        }
    }

    /// Whether a client keeps `path` in step, as far as known. Asks nobody.
    pub fn has(&self, path: &Path) -> bool {
        self.of(path).is_some()
    }

    /// The name of the client that has `path`.
    pub fn name_of(&self, path: &Path) -> Option<&'static str> {
        self.of(&real(path)).map(|client| client.name)
    }

    fn of(&self, path: &Path) -> Option<&Client> {
        self.0.iter().find(|client| client.has(path))
    }

    /// None: it isn't in a folder that a client keeps in step. Blocking.
    pub fn status(&self, path: &Path) -> Option<CloudStatus> {
        if self.0.iter().all(|client| client.roots().is_empty()) {
            return None;
        }
        let path = real(path);
        let client = self.of(&path)?;
        let text = sendable(&path)?;
        let answer = client.ask(Some(&format!("RETRIEVE_FILE_STATUS:{text}\n")))?;
        // The last one, should its state have changed just now.
        (answer.iter().rev()).find_map(|line| {
            let (state, about) = line.strip_prefix("STATUS:")?.split_once(':')?;
            (about == text).then(|| status_of(state))
        })?
    }

    /// What the client offers for `paths`, all of them in its folders. Waits for a moment only.
    pub fn menu(&self, paths: &[PathBuf]) -> Option<Menu> {
        let (client, text) = self.selection(paths)?;
        let ask = format!("GET_STRINGS:CONTEXT_MENU_TITLE\nGET_MENU_ITEMS:{text}\n");
        // A link of its own: the shared one may be busy with a folder's states.
        let answer = Link::open(&client.socket)
            .and_then(|mut link| link.ask(&ask, MENU_PATIENCE))
            .ok()?;
        let mut menu = Menu {
            title: client.name.to_owned(),
            actions: Vec::new(),
        };
        for line in &answer {
            if let Some(title) = line.strip_prefix("STRING:CONTEXT_MENU_TITLE:") {
                menu.title = title.to_owned();
            } else if let Some(item) = line.strip_prefix("MENU_ITEM:") {
                let mut parts = item.splitn(3, ':');
                let (Some(command), Some(flags), Some(label)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if is_command(command) {
                    menu.actions.push(Action {
                        command: command.to_owned(),
                        label: label.to_owned(),
                        enabled: !flags.contains('d'),
                    });
                }
            }
        }
        (!menu.actions.is_empty()).then_some(menu)
    }

    /// Have the client do `command`, one of its menu's, to `paths`. Blocking.
    pub fn run(&self, command: &str, paths: &[PathBuf]) -> std::io::Result<()> {
        let gone = || std::io::Error::other("the sync client doesn't have these files any more");
        if !is_command(command) {
            return Err(std::io::Error::from(ErrorKind::InvalidInput));
        }
        let (client, text) = self.selection(paths).ok_or_else(gone)?;
        // The answer comes once it has read the command: a link closed before might lose it.
        // Some commands open a window first.
        match Link::open(&client.socket)?.ask(&format!("{command}:{text}\n"), PATIENCE) {
            Err(error) if error.kind() != ErrorKind::TimedOut => Err(error),
            _ => Ok(()),
        }
    }

    fn selection(&self, paths: &[PathBuf]) -> Option<(&Client, String)> {
        if self.0.iter().all(|client| client.roots().is_empty()) {
            return None;
        }
        let paths: Vec<PathBuf> = paths.iter().map(|path| real(path)).collect();
        let client = self.of(paths.first()?)?;
        let texts: Option<Vec<&str>> = (paths.iter())
            .map(|path| sendable(path).filter(|_| client.has(path)))
            .collect();
        Some((client, texts?.join(SEPARATOR)))
    }
}

impl Client {
    fn roots(&self) -> Vec<PathBuf> {
        let roots = self.roots.read().unwrap_or_else(|error| error.into_inner());
        roots.clone()
    }

    fn has(&self, path: &Path) -> bool {
        self.roots().iter().any(|root| path.starts_with(root))
    }

    /// The answer to `question`, connecting if need be. None: the client isn't there, or hung.
    fn ask(&self, question: Option<&str>) -> Option<Vec<String>> {
        let mut link = lock(&self.link);
        if link.is_none() {
            let mut pause = lock(&self.pause);
            if pause.is_some_and(|until| Instant::now() < until) || !self.socket.exists() {
                return None;
            }
            match Link::open(&self.socket) {
                Ok(new) => *link = Some(new),
                Err(_) => *pause = Some(Instant::now() + PAUSE),
            }
        }
        let answer = link.as_mut()?.ask(question.unwrap_or_default(), PATIENCE);
        let mut roots = self
            .roots
            .write()
            .unwrap_or_else(|error| error.into_inner());
        match answer {
            Ok(lines) => {
                for line in &lines {
                    if let Some(root) = line.strip_prefix("REGISTER_PATH:") {
                        // "/" would claim every file; no client syncs that.
                        let root = PathBuf::from(root);
                        if root.is_absolute() && root.parent().is_some() && !roots.contains(&root) {
                            roots.push(root);
                        }
                    } else if let Some(root) = line.strip_prefix("UNREGISTER_PATH:") {
                        roots.retain(|known| known != Path::new(root));
                    }
                }
                Some(lines)
            }
            Err(error) => {
                tracing::debug!("{} stopped answering: {error}", self.name);
                *link = None;
                roots.clear();
                *lock(&self.pause) = Some(Instant::now() + PAUSE);
                None
            }
        }
    }
}

struct Link {
    stream: UnixStream,
    /// Read, but not yet a whole line.
    rest: Vec<u8>,
}

impl Link {
    fn open(socket: &Path) -> std::io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        stream.set_write_timeout(Some(PATIENCE))?;
        Ok(Self {
            stream,
            rest: Vec::new(),
        })
    }

    /// Everything the client says up to its answer to `question`.
    fn ask(&mut self, question: &str, patience: Duration) -> std::io::Result<Vec<String>> {
        let until = Instant::now() + patience;
        self.stream
            .write_all(format!("{question}VERSION:\n").as_bytes())?;
        let mut lines = Vec::new();
        let mut size = 0;
        loop {
            while let Some(end) = self.rest.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.rest.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).into_owned();
                if let Some(version) = line.strip_prefix("VERSION:") {
                    // "VERSION:3.16.0:1.1": the client's own, then the protocol's.
                    return match version.rsplit(':').next() {
                        Some(protocol) if protocol.starts_with("1.") => Ok(lines),
                        _ => Err(std::io::Error::other("it speaks another protocol")),
                    };
                }
                lines.push(line);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left))?;
            let mut chunk = [0; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    size += count;
                    if size > MOST {
                        return Err(std::io::Error::other("it doesn't stop talking"));
                    }
                    self.rest.extend_from_slice(&chunk[..count]);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    return Err(ErrorKind::TimedOut.into());
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// `path` without links on the way to it, as the client knows it. A link itself stays one.
fn real(path: &Path) -> PathBuf {
    let folder = path
        .parent()
        .and_then(|dir| std::fs::canonicalize(dir).ok());
    match (folder, path.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => path.to_owned(),
    }
}

/// `path` as the client will read it, or None if it would read another.
fn sendable(path: &Path) -> Option<&str> {
    let text = path.to_str()?;
    (text.starts_with('/') && text.trim_end() == text && !text.contains(char::is_control))
        .then_some(text)
}

/// As in `SHARE`. Nothing that could end the line or start another command.
fn is_command(text: &str) -> bool {
    !text.is_empty()
        && (text.bytes()).all(|b| b.is_ascii_uppercase() || b"_/0123456789".contains(&b))
}

fn status_of(text: &str) -> Option<CloudStatus> {
    let (state, shared) = match text.strip_suffix("+SWM") {
        Some(state) => (state, true),
        None => (text, false),
    };
    let state = match state {
        "OK" => CloudState::Downloaded,
        // Waiting or on its way, up or down: the client doesn't say.
        "SYNC" | "NEW" => CloudState::Syncing,
        "IGNORE" => CloudState::NotSynced,
        "ERROR" | "WARN" => CloudState::Problem,
        _ => return None,
    };
    Some(CloudStatus {
        shared,
        ..state.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    /// A client that knows `root`, and everything it was told.
    struct Fake {
        temp: tempfile::TempDir,
        root: PathBuf,
        heard: Arc<Mutex<Vec<String>>>,
        clients: Clients,
    }

    fn fake(answer: fn(&str, &str) -> Option<String>) -> Fake {
        // Unix sockets have short paths.
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap().join("Cloud");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(temp.path().join("Nextcloud")).unwrap();
        let listener = UnixListener::bind(temp.path().join("Nextcloud/socket")).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let (told, known) = (heard.clone(), root.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (told, known) = (told.clone(), known.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let _ = writeln!(out, "REGISTER_PATH:{}", known.display());
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let (command, argument) = line.split_once(':').unwrap();
                        if command == "VERSION" {
                            let _ = writeln!(out, "VERSION:3.16.0:1.1");
                            continue;
                        }
                        lock(&told).push(line.clone());
                        match answer(command, argument) {
                            Some(text) => drop(out.write_all(text.as_bytes())),
                            None => return,
                        }
                    }
                });
            }
        });
        let clients = Clients::in_folder(temp.path());
        Fake {
            temp,
            root,
            heard,
            clients,
        }
    }

    #[test]
    fn states_come_from_the_client() {
        let fake = fake(|_, path| {
            let state = match path.rsplit('/').next().unwrap() {
                "ok" => "OK",
                "shared: 1:2" => "OK+SWM",
                "busy" => "SYNC",
                "left out" => "IGNORE",
                "bad" => "ERROR+SWM",
                "new" => return Some(format!("STATUS:SYNC:{path}\nSTATUS:OK:{path}\n")),
                _ => "NOP",
            };
            // News about another file comes in between.
            Some(format!("STATUS:ERROR:{path}x\nSTATUS:{state}:{path}\n"))
        });
        let (clients, root) = (&fake.clients, &fake.root);
        assert!(clients.any());
        assert_eq!(clients.status(&root.join("ok")), None, "not connected yet");
        clients.refresh();
        assert!(clients.has(&root.join("a/b")) && !clients.has(fake.temp.path()));
        assert_eq!(clients.name_of(&root.join("ok")), Some("Nextcloud"));
        let is = |name: &str| clients.status(&root.join(name)).map(|status| status.text());
        assert_eq!(is("ok").as_deref(), Some("Downloaded"));
        assert_eq!(is("shared: 1:2").as_deref(), Some("Downloaded · Shared"));
        assert_eq!(is("busy").as_deref(), Some("Syncing"));
        assert_eq!(is("left out").as_deref(), Some("Not synced"));
        assert_eq!(is("bad").as_deref(), Some("Problem · Shared"));
        assert_eq!(is("new").as_deref(), Some("Downloaded"));
        assert_eq!(is("other"), None);
        // Through a link to the folder too.
        let link = fake.temp.path().join("link");
        std::os::unix::fs::symlink(root, &link).unwrap();
        assert!(clients.status(&link.join("busy")).is_some());

        let before = lock(&fake.heard).len();
        assert_eq!(is("ok\nDELETE_ITEM:x"), None);
        assert_eq!(is("ok "), None);
        assert_eq!(clients.status(&fake.temp.path().join("ok")), None);
        assert_eq!(lock(&fake.heard).len(), before, "none of these was sent");
    }

    #[test]
    fn the_menu_is_the_clients() {
        let fake = fake(|command, _| {
            Some(match command {
                "GET_STRINGS" => "GET_STRINGS:BEGIN\nSTRING:CONTEXT_MENU_TITLE:My: Cloud\n\
                     GET_STRINGS:END\n"
                    .into(),
                "GET_MENU_ITEMS" => "GET_MENU_ITEMS:BEGIN\nMENU_ITEM:SHARE::Share: options\n\
                     MENU_ITEM:COPY_PRIVATE_LINK:d:Copy link\nMENU_ITEM:bad one::x\n\
                     GET_MENU_ITEMS:END\n"
                    .into(),
                _ => String::new(),
            })
        });
        let (clients, root) = (&fake.clients, &fake.root);
        let two = [root.join("a"), root.join("b")];
        assert_eq!(clients.menu(&two), None, "not connected yet");
        clients.refresh();
        let menu = clients.menu(&two).unwrap();
        assert_eq!(menu.title, "My: Cloud");
        let rows: Vec<_> = (menu.actions.iter())
            .map(|a| (a.command.as_str(), a.label.as_str(), a.enabled))
            .collect();
        assert_eq!(
            rows,
            [
                ("SHARE", "Share: options", true),
                ("COPY_PRIVATE_LINK", "Copy link", false)
            ]
        );
        clients.run("SHARE", &two).unwrap();
        let sent = format!("SHARE:{}\u{1e}{}", two[0].display(), two[1].display());
        assert_eq!(lock(&fake.heard).last(), Some(&sent));

        let outside = [root.join("a"), fake.temp.path().join("b")];
        assert_eq!(clients.menu(&outside), None);
        assert!(clients.run("SHARE", &outside).is_err());
        assert!(clients.run("SHARE", &[root.join("a\u{1e}b")]).is_err());
        assert!(clients.run("SHARE:x\nDELETE_ITEM", &two).is_err());
        assert_eq!(lock(&fake.heard).last(), Some(&sent));
    }

    #[test]
    fn a_client_that_goes_away_is_forgotten() {
        let fake = fake(|_, _| None);
        fake.clients.refresh();
        let file = fake.root.join("a");
        assert!(fake.clients.has(&file));
        assert_eq!(fake.clients.status(&file), None);
        assert!(!fake.clients.has(&file));
        let started = Instant::now();
        fake.clients.refresh();
        assert!(!fake.clients.has(&file), "left alone for a while");
        assert!(started.elapsed() < PATIENCE);

        let nobody = tempfile::tempdir().unwrap();
        let clients = Clients::in_folder(nobody.path());
        clients.refresh();
        assert!(!clients.any() && clients.status(&file).is_none());
    }
}
