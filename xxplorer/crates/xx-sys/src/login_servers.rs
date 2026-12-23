//! Servers that connect again at login (MAC-N7, share backlog N15), without a window for each.
//!
//! The chosen addresses are a list in xxplorer's settings folder (`login-servers`, one address a
//! line; never a password, which stays in the Keychain or the Secret Service). At login
//! `xxplorer --connect-saved` runs, from a LaunchAgent on a Mac and from an XDG autostart entry
//! on Linux: [`run_at_login`] mounts each listed server quietly (a remembered password or guest
//! access, as after a wake) and tries again while the network comes up. On Linux one
//! notification names any that failed; on a Mac (or without a notification service) they are
//! left in `login-failures` for the next window to mention once.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::network::{Protocol, Server};

/// The LaunchAgent's label, and its file's name.
pub const AGENT_LABEL: &str = "dev.xxplorer.Xxplorer.connect-at-login";
/// The argument that runs [`run_at_login`] instead of opening a window.
pub const ARGUMENT: &str = "--connect-saved";

/// Only shares the system mounts can connect at login: SFTP and xs mounts live in xxplorer's own
/// process, which isn't running then.
pub fn can_connect_at_login(server: &Server) -> bool {
    matches!(
        server.protocol(),
        Protocol::Smb | Protocol::Nfs | Protocol::Afp | Protocol::WebDav
    )
}

/// The list of servers, in `folder` (xxplorer's settings folder).
pub struct LoginServers {
    file: PathBuf,
}

impl LoginServers {
    pub fn in_folder(folder: &Path) -> Self {
        Self {
            file: folder.join("login-servers"),
        }
    }

    /// The addresses, as saved; lines that no longer parse are left out.
    pub fn list(&self) -> Vec<Server> {
        std::fs::read_to_string(&self.file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| Server::parse(line).ok())
            .collect()
    }

    pub fn contains(&self, server: &Server) -> bool {
        self.list().iter().any(|saved| same_share(saved, server))
    }

    /// Add `server` (`on`) or take it off. The file is replaced whole, so a reader never sees
    /// half of it.
    pub fn set(&self, server: &Server, on: bool) -> io::Result<()> {
        let mut servers: Vec<_> = self
            .list()
            .into_iter()
            .filter(|saved| !same_share(saved, server))
            .collect();
        if on {
            servers.push(server.clone());
        }
        let text: String = servers.iter().map(|s| format!("{}\n", s.uri())).collect();
        if let Some(folder) = self.file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let partial = self.file.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(&partial, &self.file)
    }
}

/// The same share: protocol, host (any case), port and share or folder; the user may differ, as
/// a mount table doesn't always say who signed in.
pub fn same_share(a: &Server, b: &Server) -> bool {
    a.protocol() == b.protocol()
        && a.host().eq_ignore_ascii_case(&b.host())
        && a.url().port() == b.url().port()
        && a.share() == b.share()
}

/// The autostart entry's file name, in `~/.config/autostart` (Linux).
pub const AUTOSTART_FILE: &str = "dev.xxplorer.Xxplorer-connect-at-login.desktop";

/// The XDG autostart entry that runs `program --connect-saved` at each login (Plasma and GNOME
/// read `~/.config/autostart`), with no window and no menu entry.
pub fn autostart_entry(program: &Path) -> String {
    let program = program.to_string_lossy();
    // The Desktop Entry spec's Exec quoting, under its string escapes: a path of plain
    // characters as it is, any other in double quotes with `"`, `` ` ``, `$` and `\` escaped.
    let plain = program
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._+-,@".contains(c));
    let program = if plain {
        program.into_owned()
    } else {
        let mut quoted = String::from("\"");
        for c in program.chars() {
            match c {
                '"' | '`' | '$' => {
                    quoted.push_str("\\\\");
                    quoted.push(c);
                }
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                '\n' | '\r' => {}
                c => quoted.push(c),
            }
        }
        quoted.push('"');
        quoted
    };
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=xxplorer: connect to servers\n\
         Comment=Connects the servers chosen in xxplorer to connect at login\n\
         Exec={program} {ARGUMENT}\n\
         Terminal=false\n\
         NoDisplay=true\n\
         X-GNOME-Autostart-enabled=true\n\
         X-KDE-autostart-phase=2\n"
    )
}

/// Keep the autostart entry in `autostart` (`~/.config/autostart`) while any server is listed,
/// running `program` (this app, wherever it is now), and remove it when none is. True when the
/// folder changed.
pub fn update_autostart(autostart: &Path, program: &Path, wanted: bool) -> io::Result<bool> {
    let entry = wanted.then(|| autostart_entry(program));
    replace_file(&autostart.join(AUTOSTART_FILE), entry.as_deref())
}

/// Put `text` in `file` whole (or remove it for `None`); true when that changed anything.
fn replace_file(file: &Path, text: Option<&str>) -> io::Result<bool> {
    let Some(text) = text else {
        return match std::fs::remove_file(file) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
    };
    if std::fs::read_to_string(file).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = file.with_extension("partial");
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, file)?;
    Ok(true)
}

/// The LaunchAgent that runs `program --connect-saved` once at each login, in the background.
pub fn agent_plist(program: &Path) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let program = escape(&program.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{AGENT_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		<string>{ARGUMENT}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Background</string>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
</dict>
</plist>
"#
    )
}

/// Keep the agent in `agents` (`~/Library/LaunchAgents`) when any server is listed, running
/// `program` (this app, wherever it is now), and remove it when none is. True when the folder
/// changed.
pub fn update_agent(agents: &Path, program: &Path, wanted: bool) -> io::Result<bool> {
    let plist = wanted.then(|| agent_plist(program));
    replace_file(
        &agents.join(format!("{AGENT_LABEL}.plist")),
        plist.as_deref(),
    )
}

/// Connect each of `servers` that isn't `mounted` yet with `attempt`, side by side, trying a
/// failed one again every `pause` until `patience` has passed since the start (at login the
/// network can take a while). The ones still failing, with why.
pub fn reconnect(
    servers: &[Server],
    mounted: impl Fn(&Server) -> bool + Sync,
    attempt: impl Fn(&Server) -> anyhow::Result<()> + Sync,
    patience: Duration,
    pause: Duration,
) -> Vec<(Server, String)> {
    let start = Instant::now();
    std::thread::scope(|scope| {
        let tries: Vec<_> = servers
            .iter()
            .filter(|server| !mounted(server))
            .map(|server| {
                let attempt = &attempt;
                scope.spawn(move || {
                    loop {
                        match attempt(server) {
                            Ok(()) => return None,
                            Err(error) if start.elapsed() + pause >= patience => {
                                return Some((server.clone(), format!("{error:#}")));
                            }
                            Err(_) => std::thread::sleep(pause),
                        }
                    }
                })
            })
            .collect();
        tries
            .into_iter()
            .filter_map(|try_| try_.join().ok().flatten())
            .collect()
    })
}

/// What failed at login, for the next window to say once: one line each.
pub fn record_failures(folder: &Path, failures: &[(Server, String)]) -> io::Result<()> {
    let file = folder.join("login-failures");
    if failures.is_empty() {
        return match std::fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let text: String = failures
        .iter()
        .map(|(server, why)| format!("{} · {}\n", server.label(), why.replace('\n', " ")))
        .collect();
    std::fs::create_dir_all(folder)?;
    std::fs::write(file, text)
}

/// What failed at the last login, once: the record is gone afterwards.
pub fn take_failures(folder: &Path) -> Vec<String> {
    let file = folder.join("login-failures");
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Vec::new();
    };
    let _ = std::fs::remove_file(&file);
    text.lines().map(str::to_owned).collect()
}

/// `xxplorer --connect-saved`, from the LaunchAgent at login: connect the listed servers with
/// no window, then end. Up to a minute for the network.
#[cfg(target_os = "macos")]
pub fn run_at_login(folder: &Path) {
    let store = crate::network::macos::keychain::Store::default();
    run_at_login_in(
        folder,
        &store,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
}

#[cfg(target_os = "macos")]
fn run_at_login_in(
    folder: &Path,
    store: &crate::network::macos::keychain::Store,
    patience: Duration,
    pause: Duration,
) -> Vec<(Server, String)> {
    let servers: Vec<_> = LoginServers::in_folder(folder)
        .list()
        .into_iter()
        .filter(can_connect_at_login)
        .collect();
    let failures = reconnect(
        &servers,
        mounted_now,
        |server| crate::network::macos::remount_in(store, server).map(drop),
        patience,
        pause,
    );
    for (server, why) in &failures {
        tracing::warn!("{} did not connect at login: {why}", server.label());
    }
    if let Err(error) = record_failures(folder, &failures) {
        tracing::warn!("couldn't note what failed at login: {error}");
    }
    failures
}

/// `xxplorer --connect-saved`, from the autostart entry at login: connect the listed servers
/// with no window, then end. Up to a minute for the network; one notification for any that
/// failed, or without a notification service a note for the next window.
#[cfg(target_os = "linux")]
pub fn run_at_login(folder: &Path) {
    let failures = run_at_login_in(
        folder,
        crate::network::remount,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
    let told = failures.is_empty()
        || crate::session_bus().is_some_and(|conn| {
            crate::notifications::notify(&conn, &failure_notice(&failures)).is_ok()
        });
    let kept: &[(Server, String)] = if told { &[] } else { &failures };
    if let Err(error) = record_failures(folder, kept) {
        tracing::warn!("couldn't note what failed at login: {error}");
    }
}

#[cfg(target_os = "linux")]
fn run_at_login_in(
    folder: &Path,
    attempt: impl Fn(&Server) -> anyhow::Result<()> + Sync,
    patience: Duration,
    pause: Duration,
) -> Vec<(Server, String)> {
    let servers: Vec<_> = LoginServers::in_folder(folder)
        .list()
        .into_iter()
        .filter(can_connect_at_login)
        .collect();
    let failures = reconnect(&servers, mounted_now, attempt, patience, pause);
    for (server, why) in &failures {
        tracing::warn!("{} did not connect at login: {why}", server.label());
    }
    failures
}

/// One notification for everything that didn't connect at login.
pub fn failure_notice(failures: &[(Server, String)]) -> crate::notifications::Notice {
    let summary = match failures {
        [(server, _)] => format!("{} didn't connect at login", server.label()),
        _ => format!("{} servers didn't connect at login", failures.len()),
    };
    let body: Vec<String> = failures
        .iter()
        .map(|(server, why)| format!("{} · {}", server.label(), why.replace('\n', " ")))
        .collect();
    crate::notifications::Notice::new(summary, body.join("\n")).icon("network-server")
}

/// Whether `server`'s share is mounted already: through GVfs (in `$XDG_RUNTIME_DIR/gvfs`) or
/// by the kernel (`cifs`, `nfs`).
#[cfg(target_os = "linux")]
fn mounted_now(server: &Server) -> bool {
    let same = |address: Option<String>| {
        address
            .and_then(|address| Server::parse(&address).ok())
            .is_some_and(|mounted| same_share(&mounted, server))
    };
    let gvfs = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|runtime| PathBuf::from(runtime).join("gvfs"))
        .and_then(|gvfs| std::fs::read_dir(gvfs).ok())
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            same(crate::mounts::gvfs_address(
                &entry.file_name().to_string_lossy(),
            ))
        });
    if gvfs {
        return true;
    }
    let Ok(table) = std::fs::read("/proc/self/mountinfo") else {
        return false;
    };
    let lines = crate::share_info::parse_lines(&table);
    lines.iter().any(|line| {
        same(
            crate::share_info::of(&line.mount_point, &lines, &|_| None)
                .and_then(|info| info.address),
        )
    })
}

/// Whether the system has `server`'s share mounted already (by hand, or by Finder).
#[cfg(target_os = "macos")]
fn mounted_now(server: &Server) -> bool {
    crate::mounts::current_volumes().iter().any(|volume| {
        crate::mounts::share_address(&volume.fs_type, &volume.source)
            .and_then(|address| Server::parse(&address).ok())
            .is_some_and(|mounted| same_share(&mounted, server))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn server(address: &str) -> Server {
        Server::parse(address).unwrap()
    }

    #[test]
    fn the_list_keeps_each_share_once_and_no_password() {
        let dir = tempfile::tempdir().unwrap();
        let list = LoginServers::in_folder(&dir.path().join("xxplorer"));
        assert!(list.list().is_empty(), "no file yet");
        let media = Server::parse_typed("smb://me:secret@nas/media")
            .unwrap()
            .server;
        list.set(&media, true).unwrap();
        list.set(&server("nfs://nas/srv/tv"), true).unwrap();
        // The same share again, by another name for the host and without the user.
        list.set(&server("smb://NAS/media"), true).unwrap();
        let saved: Vec<_> = list.list().iter().map(|s| s.uri().to_owned()).collect();
        assert_eq!(saved, ["nfs://nas/srv/tv", "smb://NAS/media"]);
        assert!(list.contains(&server("smb://other@nas/media")));
        assert!(!list.contains(&server("smb://nas/other")));
        let text = std::fs::read_to_string(dir.path().join("xxplorer/login-servers")).unwrap();
        assert!(!text.contains("secret"));
        list.set(&server("smb://nas/media"), false).unwrap();
        list.set(&server("nfs://nas/srv/tv"), false).unwrap();
        assert!(list.list().is_empty());
        // Nothing half-written is left beside it.
        let names: Vec<_> = std::fs::read_dir(dir.path().join("xxplorer"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["login-servers"]);
    }

    #[test]
    fn only_system_mounts_connect_at_login() {
        assert!(can_connect_at_login(&server("smb://nas/media")));
        assert!(can_connect_at_login(&server("nfs://nas/srv")));
        assert!(!can_connect_at_login(&server("sftp://host/folder")));
    }

    /// N15: the autostart entry runs this app with `--connect-saved`, whatever its path holds,
    /// and follows the list.
    #[test]
    fn the_autostart_entry_follows_the_list_and_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let autostart = dir.path().join("autostart");
        let file = autostart.join(AUTOSTART_FILE);
        let plain = Path::new("/usr/bin/xxplorer");
        assert!(update_autostart(&autostart, plain, true).unwrap());
        let entry = std::fs::read_to_string(&file).unwrap();
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=/usr/bin/xxplorer --connect-saved\n"));
        assert!(entry.contains("\nNoDisplay=true\n"));
        assert!(
            !update_autostart(&autostart, plain, true).unwrap(),
            "unchanged"
        );
        let odd = Path::new("/home/me/My Apps/x\"y$z\\%/xxplorer");
        assert!(update_autostart(&autostart, odd, true).unwrap());
        let entry = std::fs::read_to_string(&file).unwrap();
        assert!(
            entry.contains(r#"Exec="/home/me/My Apps/x\\"y\\$z\\\\%%/xxplorer" --connect-saved"#),
            "{entry}"
        );
        if let Ok(out) = std::env::var("XX_AUTOSTART_SAMPLE") {
            std::fs::copy(&file, out).unwrap();
        }
        assert!(update_autostart(&autostart, odd, false).unwrap());
        assert!(!file.exists());
        assert!(
            !update_autostart(&autostart, odd, false).unwrap(),
            "already gone"
        );
    }

    #[test]
    fn one_notice_names_every_failure() {
        let one = failure_notice(&[(server("smb://nas/media"), "needs a password".into())]);
        assert!(
            one.summary.contains("didn't connect at login"),
            "{}",
            one.summary
        );
        assert!(one.body.contains("needs a password"));
        let two = failure_notice(&[
            (server("smb://nas/media"), "a\nb".into()),
            (server("nfs://nas/srv/tv"), "no route".into()),
        ]);
        assert_eq!(two.summary, "2 servers didn't connect at login");
        assert_eq!(two.body.lines().count(), 2, "one line each: {}", two.body);
    }

    #[test]
    fn the_agent_follows_the_list_and_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("LaunchAgents");
        let file = agents.join(format!("{AGENT_LABEL}.plist"));
        let app = Path::new("/Applications/X & Y/XXplorer.app/Contents/MacOS/xxplorer");
        assert!(update_agent(&agents, app, true).unwrap());
        let plist = std::fs::read_to_string(&file).unwrap();
        #[cfg(target_os = "macos")]
        {
            let lint = std::process::Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&file)
                .output()
                .unwrap();
            assert!(lint.status.success(), "{lint:?}");
        }
        assert!(plist.contains("<string>/Applications/X &amp; Y/XXplorer.app/"));
        assert!(plist.contains("<string>--connect-saved</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(!update_agent(&agents, app, true).unwrap(), "unchanged");
        // The app moved: the agent follows it.
        let moved = Path::new("/Users/me/Applications/XXplorer.app/Contents/MacOS/xxplorer");
        assert!(update_agent(&agents, moved, true).unwrap());
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("/Users/me/")
        );
        assert!(update_agent(&agents, moved, false).unwrap());
        assert!(!file.exists());
        assert!(
            !update_agent(&agents, moved, false).unwrap(),
            "already gone"
        );
    }

    #[test]
    fn a_slow_network_is_waited_for_and_a_dead_server_is_reported() {
        let servers = [
            server("smb://nas/media"),
            server("smb://slow/media"),
            server("smb://dead/media"),
            server("smb://mounted/media"),
        ];
        let tries = Mutex::new(Vec::new());
        let failures = reconnect(
            &servers,
            |server| server.host() == "mounted",
            |server| {
                let mut tries = tries.lock().unwrap();
                tries.push(server.host());
                let attempts = tries.iter().filter(|h| **h == server.host()).count();
                match server.host().as_str() {
                    "slow" if attempts < 3 => anyhow::bail!("No route to host"),
                    "dead" => anyhow::bail!("Connection refused"),
                    _ => Ok(()),
                }
            },
            // Enough for a few tries on a machine too busy to keep to the pauses.
            Duration::from_secs(2),
            Duration::from_millis(20),
        );
        let failed: Vec<_> = failures
            .iter()
            .map(|(s, why)| (s.host(), why.clone()))
            .collect();
        assert_eq!(
            failed,
            [("dead".to_owned(), "Connection refused".to_owned())]
        );
        let tries = tries.into_inner().unwrap();
        assert_eq!(tries.iter().filter(|h| *h == "nas").count(), 1);
        assert_eq!(tries.iter().filter(|h| *h == "slow").count(), 3);
        assert!(
            tries.iter().filter(|h| *h == "dead").count() > 3,
            "kept trying"
        );
        assert!(!tries.contains(&"mounted".to_owned()), "already mounted");
    }

    #[test]
    fn failures_are_told_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(take_failures(dir.path()).is_empty());
        let failures = [(server("smb://nas/media"), "No route\nto host".to_owned())];
        record_failures(dir.path(), &failures).unwrap();
        assert_eq!(take_failures(dir.path()), ["nas/media · No route to host"]);
        assert!(take_failures(dir.path()).is_empty(), "once");
        record_failures(dir.path(), &failures).unwrap();
        record_failures(dir.path(), &[]).unwrap();
        assert!(
            take_failures(dir.path()).is_empty(),
            "a later login that worked clears it"
        );
    }

    /// XXPLORER_DAV_ADDRESS=http://user@127.0.0.1:port/ XXPLORER_DAV_PASSWORD=…: a listed
    /// WebDAV folder connects at login with the Keychain's password and no window; a server
    /// that isn't there is reported.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a WebDAV server with a login"]
    fn listed_servers_connect_at_login() {
        use security_framework::os::macos::keychain::CreateOptions;
        let address = std::env::var("XXPLORER_DAV_ADDRESS").unwrap();
        let password = std::env::var("XXPLORER_DAV_PASSWORD").unwrap();
        let dav = server(&address);
        let dir = tempfile::tempdir().unwrap();
        let mut file = CreateOptions::new()
            .password("test")
            .create(dir.path().join("test.keychain"))
            .unwrap();
        file.unlock(Some("test")).unwrap();
        let store = crate::network::macos::keychain::Store::file(file);
        let user = dav.user().unwrap();
        store
            .save("http", &dav.host(), dav.url().port(), &user, "", &password)
            .unwrap();
        let folder = dir.path().join("settings");
        let list = LoginServers::in_folder(&folder);
        list.set(&dav, true).unwrap();
        list.set(&server("http://127.0.0.1:9/nobody"), true)
            .unwrap();
        assert!(!mounted_now(&dav));
        let failures = run_at_login_in(
            &folder,
            &store,
            Duration::from_secs(4),
            Duration::from_secs(1),
        );
        let failed: Vec<_> = failures.iter().map(|(s, _)| s.label()).collect();
        assert_eq!(failed, ["127.0.0.1/nobody"]);
        assert!(mounted_now(&dav), "the listed folder is mounted");
        // Run again (another login, the folder still mounted): left alone.
        let again = run_at_login_in(
            &folder,
            &store,
            Duration::from_secs(2),
            Duration::from_secs(1),
        );
        assert_eq!(again.len(), 1);
        let volume = crate::mounts::current_volumes()
            .into_iter()
            .find(|v| {
                crate::mounts::share_address(&v.fs_type, &v.source)
                    .and_then(|a| Server::parse(&a).ok())
                    .is_some_and(|m| same_share(&m, &dav))
            })
            .unwrap();
        crate::mounts::unmount_as_user(&volume.mount_point.unwrap()).unwrap();
        assert_eq!(take_failures(&folder).len(), 1, "noted for the next window");
    }
}
