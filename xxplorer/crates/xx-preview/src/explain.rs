//! `.desktop` files and systemd units in plain words: what a launcher runs and where it shows,
//! what a service starts, when, as whom and how it's sandboxed. Unknown keys are left out; the
//! source is one click away in Quick Look.

use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explanation {
    /// The name or description.
    pub title: String,
    pub lines: Vec<String>,
}

/// `[Group]` and `Key=Value` lines in order (systemd allows repeats; `\` continues a line).
/// Localised desktop keys (`Name[de]`) are skipped.
fn ini(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut group = String::new();
    let mut pending = String::new();
    for raw in text.lines() {
        let line = if pending.is_empty() {
            raw.trim().to_owned()
        } else {
            format!("{} {}", std::mem::take(&mut pending), raw.trim())
        };
        if let Some(cont) = line.strip_suffix('\\') {
            pending = cont.trim_end().to_owned();
            continue;
        }
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(g) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = g.to_owned();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if !k.contains('[') {
                out.push((group.clone(), k.to_owned(), v.trim().to_owned()));
            }
        }
    }
    out
}

struct Ini(Vec<(String, String, String)>);

impl Ini {
    fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(g, k, _)| g == group && k == key)
            .map(|(_, _, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }

    fn all(&self, group: &str, key: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(g, k, v)| g == group && k == key && !v.is_empty())
            .map(|(_, _, v)| v.as_str())
            .collect()
    }

    fn yes(&self, group: &str, key: &str) -> bool {
        self.get(group, key)
            .is_some_and(|v| matches!(v, "true" | "yes" | "1" | "on"))
    }

    /// Space- or `;`-separated values of every `key` line.
    fn words(&self, group: &str, key: &str) -> Vec<String> {
        self.all(group, key)
            .iter()
            .flat_map(|v| v.split([' ', ';']))
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// "a, b and c".
fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `items`, at most `n` of them, then "and N more".
fn some(items: &[String], n: usize) -> String {
    if items.len() <= n {
        return list(items);
    }
    let mut shown = items[..n].to_vec();
    shown.push(format!("{} more", items.len() - n));
    list(&shown)
}

/// What a desktop entry's `Exec` passes, from its field codes.
fn exec_args(exec: &str) -> Option<&'static str> {
    let has = |c: &str| exec.split_whitespace().any(|w| w == c);
    if has("%U") {
        Some("links or files")
    } else if has("%F") {
        Some("files")
    } else if has("%u") {
        Some("a link or file")
    } else if has("%f") {
        Some("a file")
    } else {
        None
    }
}

/// A `.desktop` file at `path` (its folder says whether it's an autostart entry).
pub fn desktop(text: &str, path: &Path) -> Explanation {
    let ini = Ini(ini(text));
    let g = "Desktop Entry";
    let name = ini.get(g, "Name").unwrap_or("Unnamed").to_owned();
    let mut lines = Vec::new();
    let autostart = path
        .parent()
        .is_some_and(|p| p.file_name().is_some_and(|n| n == "autostart"));
    match ini.get(g, "Type").unwrap_or("Application") {
        "Link" => lines.push(format!(
            "A link to {}.",
            ini.get(g, "URL").unwrap_or("nowhere")
        )),
        "Directory" => lines.push(format!("A folder in the applications menu: {name}.")),
        _ => {
            let mut what = String::from("Launches ");
            what.push_str(&name);
            if let Some(generic) = ini.get(g, "GenericName") {
                what.push_str(&format!(" ({generic})"));
            }
            if autostart {
                what.push_str(" when you log in");
            }
            what.push('.');
            lines.push(what);
            if let Some(comment) = ini.get(g, "Comment") {
                lines.push(format!("“{comment}”"));
            }
            if ini.yes(g, "DBusActivatable") {
                lines.push("Started over D-Bus rather than by a command.".into());
            }
            if let Some(exec) = ini.get(g, "Exec") {
                let mut s = format!("Runs `{exec}`");
                if let Some(args) = exec_args(exec) {
                    s.push_str(&format!(", passing {args}"));
                }
                s.push('.');
                lines.push(s);
            }
            if ini.yes(g, "Terminal") {
                lines.push("Runs in a terminal window.".into());
            }
            if let Some(dir) = ini.get(g, "Path") {
                lines.push(format!("Starts in {dir}."));
            }
            if let Some(t) = ini.get(g, "TryExec") {
                lines.push(format!("Shown only if {t} is installed."));
            }
            let mimes = ini.words(g, "MimeType");
            if !mimes.is_empty() {
                lines.push(format!(
                    "Offered for {} file type{}: {}.",
                    mimes.len(),
                    if mimes.len() == 1 { "" } else { "s" },
                    some(&mimes, 4)
                ));
            }
            let actions: Vec<String> = ini
                .words(g, "Actions")
                .iter()
                .map(|a| {
                    ini.get(&format!("Desktop Action {a}"), "Name")
                        .unwrap_or(a)
                        .to_owned()
                })
                .collect();
            if !actions.is_empty() {
                lines.push(format!("Extra actions: {}.", list(&actions)));
            }
        }
    }
    let categories: Vec<String> = ini
        .words(g, "Categories")
        .into_iter()
        .filter(|c| !c.starts_with("X-") && c != "Qt" && c != "KDE" && c != "GNOME" && c != "GTK")
        .collect();
    if !categories.is_empty() {
        lines.push(format!("Listed under {}.", list(&categories)));
    }
    let only = ini.words(g, "OnlyShowIn");
    if !only.is_empty() {
        lines.push(format!("Only shown in {}.", list(&only)));
    }
    let not = ini.words(g, "NotShowIn");
    if !not.is_empty() {
        lines.push(format!("Not shown in {}.", list(&not)));
    }
    if ini.yes(g, "NoDisplay") {
        lines.push("Hidden from the applications menu.".into());
    }
    if ini.yes(g, "Hidden") {
        lines.push("Marked deleted (Hidden=true): treated as if it weren't installed.".into());
    }
    if autostart && ini.get(g, "X-GNOME-Autostart-enabled") == Some("false") {
        lines.push("Autostart is turned off.".into());
    }
    Explanation { title: name, lines }
}

/// "5min" → "5 minutes"; anything else as written.
fn span(v: &str) -> String {
    let units = [
        ("min", "minute"),
        ("s", "second"),
        ("h", "hour"),
        ("d", "day"),
        ("w", "week"),
    ];
    for (suffix, word) in units {
        if let Some(n) = v.strip_suffix(suffix)
            && let Ok(n) = n.trim().parse::<u64>()
        {
            return format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        }
    }
    if let Ok(n) = v.parse::<u64>() {
        return format!("{n} second{}", if n == 1 { "" } else { "s" });
    }
    v.to_owned()
}

/// A systemd unit file at `path` (its extension is the unit type; its folder says whether it's a
/// user unit).
pub fn unit(text: &str, path: &Path) -> Explanation {
    let ini = Ini(ini(text));
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (stem, kind) = file.rsplit_once('.').unwrap_or((&file, "service"));
    let user = path.to_string_lossy().contains("/systemd/user");
    let mut lines = Vec::new();
    let scope = if user {
        "in your session"
    } else {
        "for the whole system"
    };
    lines.push(match kind {
        "service" => format!("A service {scope}."),
        "timer" => format!("A timer {scope}: it starts another unit on a schedule."),
        "socket" => format!("A socket {scope}: it starts a service when something connects."),
        "mount" | "automount" => format!("A mount point {scope}."),
        "path" => format!("A path watch {scope}: it starts a unit when files change."),
        "target" => format!("A target {scope}: a group of units started together."),
        "slice" => format!("A slice {scope}: a resource group for other units."),
        other => format!("A .{other} unit {scope}."),
    });
    let u = "Unit";
    let deps = |key: &str| ini.words(u, key);
    let needs = [deps("Requires"), deps("BindsTo")].concat();
    if !needs.is_empty() {
        lines.push(format!("Needs {}.", some(&needs, 5)));
    }
    let wants = deps("Wants");
    if !wants.is_empty() {
        lines.push(format!("Also starts {}.", some(&wants, 5)));
    }
    let after = deps("After");
    if !after.is_empty() {
        lines.push(format!("Starts after {}.", some(&after, 5)));
    }
    let conflicts = deps("Conflicts");
    if !conflicts.is_empty() {
        lines.push(format!("Stops {} when it starts.", some(&conflicts, 5)));
    }
    for (_, k, v) in ini
        .0
        .iter()
        .filter(|(g, k, _)| g == u && k.starts_with("Condition"))
    {
        let (neg, v) = v
            .strip_prefix('!')
            .map_or((false, v.as_str()), |v| (true, v));
        lines.push(match k.as_str() {
            "ConditionPathExists" if neg => format!("Only runs if {v} doesn't exist."),
            "ConditionPathExists" => format!("Only runs if {v} exists."),
            "ConditionPathIsDirectory" => format!("Only runs if {v} is a folder."),
            "ConditionUser" => format!("Only runs for user {v}."),
            _ => format!(
                "Only runs when {}{} is {v}.",
                if neg { "not " } else { "" },
                &k[9..]
            ),
        });
    }
    let s = "Service";
    if kind == "service" {
        if let Some(t) = ini.get(s, "Type") {
            let what = match t {
                "oneshot" => "Runs once and exits",
                "forking" => "Forks into the background",
                "notify" | "notify-reload" => "Tells systemd when it's ready",
                "dbus" => "Counts as ready once it takes its D-Bus name",
                "idle" => "Waits until other jobs are done, then runs",
                _ => "Keeps running",
            };
            let mut line = what.to_owned();
            if t == "dbus"
                && let Some(name) = ini.get(s, "BusName")
            {
                line.push_str(&format!(" ({name})"));
            }
            line.push('.');
            lines.push(line);
        }
        for (key, verb) in [
            ("ExecStartPre", "First runs"),
            ("ExecStart", "Runs"),
            ("ExecStartPost", "Then runs"),
            ("ExecReload", "Reloads with"),
            ("ExecStop", "Stops with"),
        ] {
            for cmd in ini.all(s, key) {
                let cmd = cmd.trim_start_matches(['-', '@', '+', '!', ':']);
                lines.push(format!("{verb} `{cmd}`."));
            }
        }
        if ini.yes(s, "DynamicUser") {
            lines.push("Runs as a temporary user made for it.".into());
        } else if let Some(user) = ini.get(s, "User") {
            let group = ini
                .get(s, "Group")
                .map(|g| format!(", group {g}"))
                .unwrap_or_default();
            lines.push(format!("Runs as user {user}{group}."));
        }
        if let Some(dir) = ini.get(s, "WorkingDirectory") {
            lines.push(format!("Starts in {dir}."));
        }
        let env = ini.words(s, "Environment").len();
        if env > 0 {
            lines.push(format!(
                "Sets {env} environment variable{}.",
                if env == 1 { "" } else { "s" }
            ));
        }
        for f in ini.all(s, "EnvironmentFile") {
            lines.push(format!(
                "Reads its environment from {}.",
                f.trim_start_matches('-')
            ));
        }
        let restart = ini.get(s, "Restart").unwrap_or("no");
        let after = ini
            .get(s, "RestartSec")
            .map(|t| format!(" after {}", span(t)))
            .unwrap_or_default();
        match restart {
            "always" => lines.push(format!("Restarted whenever it stops{after}.")),
            "on-failure" | "on-abnormal" | "on-abort" | "on-watchdog" => {
                lines.push(format!("Restarted if it fails{after}."))
            }
            "on-success" => lines.push(format!("Restarted when it exits cleanly{after}.")),
            _ => {}
        }
        if ini.yes(s, "RemainAfterExit") {
            lines.push("Counts as active after it exits.".into());
        }
        let sandbox: Vec<String> = ini
            .0
            .iter()
            .filter(|(g, k, v)| {
                g == s
                    && (k.starts_with("Protect")
                        || k.starts_with("Private")
                        || k.starts_with("Restrict")
                        || k == "NoNewPrivileges")
                    && !matches!(v.as_str(), "no" | "false" | "0" | "off" | "")
            })
            .map(|(_, k, _)| k.clone())
            .collect();
        if !sandbox.is_empty() {
            lines.push(format!("Sandboxed with {}.", some(&sandbox, 6)));
        }
    }
    let target_unit = |section: &str| {
        ini.get(section, "Unit")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{stem}.service"))
    };
    if kind == "timer" {
        let t = "Timer";
        let unit = target_unit(t);
        for cal in ini.all(t, "OnCalendar") {
            lines.push(format!("Starts {unit} on the schedule “{cal}”."));
        }
        for (key, when) in [
            ("OnBootSec", "after boot"),
            ("OnStartupSec", "after systemd starts"),
            ("OnActiveSec", "after the timer starts"),
            ("OnUnitActiveSec", "after it last started"),
            ("OnUnitInactiveSec", "after it last finished"),
        ] {
            for v in ini.all(t, key) {
                lines.push(format!("Starts {unit} {} {when}.", span(v)));
            }
        }
        if ini.yes(t, "Persistent") {
            lines.push("Catches up on a run missed while the computer was off.".into());
        }
    }
    if kind == "socket" {
        let k = "Socket";
        for key in [
            "ListenStream",
            "ListenDatagram",
            "ListenSequentialPacket",
            "ListenFIFO",
        ] {
            for v in ini.all(k, key) {
                lines.push(format!("Listens on {v}."));
            }
        }
        if ini.yes(k, "Accept") {
            lines.push("Starts one service for each connection.".into());
        } else {
            lines.push(format!(
                "Starts {} when something connects.",
                target_unit("Socket").replace(".socket", ".service")
            ));
        }
    }
    if kind == "mount" {
        let m = "Mount";
        if let (Some(what), Some(at)) = (ini.get(m, "What"), ini.get(m, "Where")) {
            let fs = ini
                .get(m, "Type")
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            lines.push(format!("Mounts {what} on {at}{fs}."));
        }
    }
    if kind == "path" {
        let p = "Path";
        let unit = target_unit(p);
        for (key, when) in [
            ("PathChanged", "changes"),
            ("PathModified", "is written to"),
            ("PathExists", "exists"),
            ("DirectoryNotEmpty", "has files in it"),
        ] {
            for v in ini.all(p, key) {
                lines.push(format!("Starts {unit} when {v} {when}."));
            }
        }
    }
    let i = "Install";
    let wanted = [ini.words(i, "WantedBy"), ini.words(i, "RequiredBy")].concat();
    if !wanted.is_empty() {
        lines.push(format!("When enabled, starts with {}.", list(&wanted)));
    } else if ini.0.iter().all(|(g, _, _)| g != i) {
        lines.push("Can't be enabled on its own: something else starts it.".into());
    }
    let alias = ini.words(i, "Alias");
    if !alias.is_empty() {
        lines.push(format!("Also known as {}.", list(&alias)));
    }
    Explanation {
        title: ini.get(u, "Description").unwrap_or(&file).to_owned(),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_launcher() {
        let text = "[Desktop Entry]\nName=Firefox\nName[de]=Feuerfuchs\nGenericName=Web Browser\n\
            Comment=Browse the Web\nExec=/usr/lib/firefox/firefox %u\nTerminal=false\n\
            MimeType=text/html;text/xml;application/xhtml+xml;x-scheme-handler/http;x-scheme-handler/https;\n\
            Categories=Network;WebBrowser;X-Foo;\nActions=new-window;private;\n\
            [Desktop Action new-window]\nName=New Window\n[Desktop Action private]\nName=New Private Window\n";
        let e = desktop(text, Path::new("/usr/share/applications/firefox.desktop"));
        assert_eq!(e.title, "Firefox");
        assert_eq!(
            e.lines,
            [
                "Launches Firefox (Web Browser).",
                "“Browse the Web”",
                "Runs `/usr/lib/firefox/firefox %u`, passing a link or file.",
                "Offered for 5 file types: text/html, text/xml, application/xhtml+xml, x-scheme-handler/http and 1 more.",
                "Extra actions: New Window and New Private Window.",
                "Listed under Network and WebBrowser.",
            ]
        );
    }

    #[test]
    fn desktop_autostart_and_links() {
        let e = desktop(
            "[Desktop Entry]\nName=Syncthing\nExec=syncthing serve\nTerminal=true\nNoDisplay=true\n\
             X-GNOME-Autostart-enabled=false\nOnlyShowIn=KDE;\n",
            Path::new("/home/u/.config/autostart/syncthing.desktop"),
        );
        assert_eq!(
            e.lines,
            [
                "Launches Syncthing when you log in.",
                "Runs `syncthing serve`.",
                "Runs in a terminal window.",
                "Only shown in KDE.",
                "Hidden from the applications menu.",
                "Autostart is turned off.",
            ]
        );
        let e = desktop(
            "[Desktop Entry]\nType=Link\nName=Docs\nURL=https://example.org\n",
            Path::new("/x/docs.desktop"),
        );
        assert_eq!(e.lines, ["A link to https://example.org."]);
    }

    #[test]
    fn service_unit() {
        let text = "[Unit]\nDescription=OpenSSH Daemon\nWants=sshdgenkeys.service\n\
            After=sshdgenkeys.service network.target\nConditionPathExists=!/etc/ssh/sshd_not_to_be_run\n\
            [Service]\nType=notify\nExecStart=/usr/bin/sshd -D\nExecReload=/bin/kill -HUP $MAINPID\n\
            Restart=always\nRestartSec=5s\nUser=root\nProtectSystem=strict\nPrivateTmp=yes\nProtectHome=no\n\
            Environment=A=1 B=2\nExecStart=-/usr/bin/second \\\n  --flag\n\
            [Install]\nWantedBy=multi-user.target\n";
        let e = unit(text, Path::new("/usr/lib/systemd/system/sshd.service"));
        assert_eq!(e.title, "OpenSSH Daemon");
        assert_eq!(
            e.lines,
            [
                "A service for the whole system.",
                "Also starts sshdgenkeys.service.",
                "Starts after sshdgenkeys.service and network.target.",
                "Only runs if /etc/ssh/sshd_not_to_be_run doesn't exist.",
                "Tells systemd when it's ready.",
                "Runs `/usr/bin/sshd -D`.",
                "Runs `/usr/bin/second --flag`.",
                "Reloads with `/bin/kill -HUP $MAINPID`.",
                "Runs as user root.",
                "Sets 2 environment variables.",
                "Restarted whenever it stops after 5 seconds.",
                "Sandboxed with ProtectSystem and PrivateTmp.",
                "When enabled, starts with multi-user.target.",
            ]
        );
    }

    #[test]
    fn timer_socket_and_static_units() {
        let e = unit(
            "[Unit]\nDescription=Daily backup\n[Timer]\nOnCalendar=daily\nOnBootSec=15min\nPersistent=true\n\
             [Install]\nWantedBy=timers.target\n",
            Path::new("/home/u/.config/systemd/user/backup.timer"),
        );
        assert_eq!(
            e.lines,
            [
                "A timer in your session: it starts another unit on a schedule.",
                "Starts backup.service on the schedule “daily”.",
                "Starts backup.service 15 minutes after boot.",
                "Catches up on a run missed while the computer was off.",
                "When enabled, starts with timers.target.",
            ]
        );
        let e = unit(
            "[Socket]\nListenStream=/run/x.sock\nAccept=yes\n",
            Path::new("/etc/systemd/system/x.socket"),
        );
        assert_eq!(e.title, "x.socket");
        assert_eq!(
            e.lines,
            [
                "A socket for the whole system: it starts a service when something connects.",
                "Listens on /run/x.sock.",
                "Starts one service for each connection.",
                "Can't be enabled on its own: something else starts it.",
            ]
        );
    }
}
