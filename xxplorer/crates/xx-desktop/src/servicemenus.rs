//! KDE service-menu discovery and selection rules. Programs run only when an action is chosen.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::apps::{DesktopEntry, list, unescape, which};
use crate::mime::MimeDb;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    TopLevel,
    Important,
    Normal,
}

pub struct ServiceMenu {
    /// The file's name, `openTerminalHere.desktop`.
    pub id: String,
    pub submenu: Option<String>,
    pub priority: Priority,
    pub actions: Vec<DesktopEntry>,
    mimes: Vec<String>,
    protocols: Vec<String>,
    minimum: usize,
    maximum: usize,
    exact: Option<usize>,
}

impl ServiceMenu {
    /// An action's name in its file (`[Desktop Action NAME]`): what Dolphin's
    /// `kservicemenurc` and xxplorer's `[menu] servicemenus_disabled` name it by.
    pub fn action_name<'a>(&self, action: &'a DesktopEntry) -> &'a str {
        (action.id.strip_prefix(self.id.as_str()))
            .and_then(|rest| rest.strip_prefix('-'))
            .unwrap_or(&action.id)
    }

    pub fn matches(&self, db: &MimeDb, mimes: &[String], scheme: &str) -> bool {
        let count = mimes.len();
        count >= self.minimum
            && count <= self.maximum
            && self.exact.is_none_or(|exact| count == exact)
            && (self.protocols.is_empty()
                || self.protocols.iter().any(|protocol| protocol == scheme))
            && mimes.iter().all(|mime| {
                db.ancestry(mime).iter().any(|actual| {
                    self.mimes.iter().any(|rule| match rule.as_str() {
                        "all/all" => true,
                        "all/allfiles" => mime != "inode/directory",
                        rule => {
                            rule == actual
                                || rule.strip_suffix("/*").is_some_and(|kind| {
                                    actual
                                        .split_once('/')
                                        .is_some_and(|(prefix, _)| prefix == kind)
                                })
                        }
                    })
                })
            })
    }
}

/// What Dolphin's Configure ▸ Context Menu turned off (S34): `[Show] NAME=false` in
/// `kservicemenurc`, for service menu actions and Dolphin's plugins alike.
pub fn hidden_in(kservicemenurc: &str) -> HashSet<String> {
    let rc = crate::kde::KdeGlobals::parse(kservicemenurc);
    (rc.entries("Show").into_iter())
        .filter(|(_, value)| matches!(value.trim(), "false" | "0"))
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// [`hidden_in`] the user's `kservicemenurc`; empty when there's none.
pub fn hidden_by_dolphin() -> HashSet<String> {
    let file = crate::xdg::config_home().join("kservicemenurc");
    std::fs::read_to_string(file)
        .map(|text| hidden_in(&text))
        .unwrap_or_default()
}

pub fn load() -> Vec<ServiceMenu> {
    let locale = std::env::var("LC_MESSAGES")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default();
    let dirs: Vec<_> = crate::xdg::data_search_path()
        .into_iter()
        .enumerate()
        .flat_map(|(index, base)| {
            ["kio/servicemenus", "kservices5/ServiceMenus"]
                .into_iter()
                .map(move |dir| (base.join(dir), index == 0))
        })
        .collect();
    load_from(&dirs, &locale)
}

fn load_from(dirs: &[(PathBuf, bool)], locale: &str) -> Vec<ServiceMenu> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (dir, user) in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort_unstable();
        for path in paths {
            let Some(id) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !id.ends_with(".desktop") || seen.contains(id) {
                continue;
            }
            let Ok(meta) = path.metadata() else { continue };
            if !meta.is_file() || (*user && meta.mode() & 0o111 == 0) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            seen.insert(id.to_owned());
            if let Some(menu) = parse(id, &path, &text, locale) {
                out.push(menu);
            }
        }
    }
    out.sort_by_key(|menu| menu.priority);
    out
}

fn parse(id: &str, path: &Path, text: &str, locale: &str) -> Option<ServiceMenu> {
    let mut groups = HashMap::<&str, HashMap<&str, String>>::new();
    let mut group = "";
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
    {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
        {
            group = name;
        } else if let Some((key, value)) = line.split_once('=') {
            groups
                .entry(group)
                .or_default()
                .entry(key.trim())
                .or_insert_with(|| unescape(value.trim()));
        }
    }
    let root = groups.get("Desktop Entry")?;
    let value = |key| root.get(key).map_or("", String::as_str);
    if value("Type") != "Service" || value("NoDisplay") == "true" || value("Hidden") == "true" {
        return None;
    }
    let mut mimes = list(value("MimeType"));
    let legacy = value("X-KDE-ServiceTypes");
    if mimes.is_empty()
        && legacy
            .split([',', ';'])
            .any(|part| part.trim() == "KonqPopupMenu/Plugin")
    {
        mimes.extend(
            legacy
                .split([',', ';'])
                .map(str::trim)
                .filter(|part| part.contains('/') && *part != "KonqPopupMenu/Plugin")
                .map(str::to_owned),
        );
    }
    if mimes.is_empty() || !root.get("TryExec").is_none_or(|program| which(program)) {
        return None;
    }
    let lang = locale.split(['.', '@']).next().unwrap_or("");
    let short = lang.split('_').next().unwrap_or("");
    let localized = |fields: &HashMap<&str, String>, key: &str| {
        [
            format!("{key}[{lang}]"),
            format!("{key}[{short}]"),
            key.to_owned(),
        ]
        .iter()
        .find_map(|key| fields.get(key.as_str()).filter(|s| !s.is_empty()).cloned())
    };
    let actions: Vec<_> = list(value("Actions"))
        .into_iter()
        .filter_map(|action| {
            let fields = groups.get(format!("Desktop Action {action}").as_str())?;
            let exec = fields.get("Exec").filter(|line| !line.is_empty())?;
            Some(DesktopEntry {
                id: format!("{id}-{action}"),
                path: path.to_path_buf(),
                name: localized(fields, "Name")?,
                exec: Some(exec.clone()),
                icon: fields.get("Icon").cloned(),
                terminal: value("Terminal") == "true",
                no_display: false,
                hidden: false,
                mime_types: Vec::new(),
                working_dir: None,
                try_exec: None,
            })
        })
        .collect();
    if actions.is_empty() {
        return None;
    }
    let count = |name: &str| {
        root.get(name)
            .map(|raw| raw.parse::<usize>().ok())
            .unwrap_or(Some(0))
    };
    Some(ServiceMenu {
        id: id.to_owned(),
        submenu: localized(root, "X-KDE-Submenu"),
        priority: match value("X-KDE-Priority") {
            "TopLevel" => Priority::TopLevel,
            "Important" => Priority::Important,
            _ => Priority::Normal,
        },
        actions,
        mimes,
        protocols: list(value("X-KDE-Protocols")),
        minimum: count("X-KDE-MinNumberOfUrls")?.max(1),
        maximum: if root.contains_key("X-KDE-MaxNumberOfUrls") {
            count("X-KDE-MaxNumberOfUrls")?
        } else {
            usize::MAX
        },
        exact: if root.contains_key("X-KDE-RequiredNumberOfUrls") {
            Some(count("X-KDE-RequiredNumberOfUrls")?)
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SERVICE: &str = "[Desktop Entry]\nType=Service\nMimeType=text/*;\nActions=inspect;\n\
        X-KDE-MinNumberOfUrls=2\nX-KDE-MaxNumberOfUrls=3\nX-KDE-Protocols=file;\nX-KDE-Submenu=Tools\n\
        [Desktop Action inspect]\nName=Inspect\nName[de]=Anzeigen\nExec=example %F\n";

    #[test]
    fn localized_actions_filter_every_selected_mime_count_and_scheme() {
        let menu = parse(
            "inspect.desktop",
            Path::new("/inspect.desktop"),
            SERVICE,
            "de_DE.UTF-8",
        )
        .unwrap();
        let db = MimeDb::load();
        let texts = ["text/plain".into(), "text/markdown".into()];
        assert_eq!(menu.submenu.as_deref(), Some("Tools"));
        assert_eq!(menu.actions[0].name, "Anzeigen");
        assert!(menu.matches(&db, &texts, "file"));
        assert!(!menu.matches(&db, &texts, "sftp"));
        assert!(!menu.matches(&db, &texts[..1], "file"));
        assert!(!menu.matches(&db, &["text/plain".into(), "image/png".into()], "file"));
        assert!(!menu.matches(&db, &[], "file"));
    }

    #[test]
    fn actions_go_by_their_names_and_dolphin_can_hide_them() {
        let menu = parse(
            "inspect.desktop",
            Path::new("/inspect.desktop"),
            SERVICE,
            "C",
        )
        .unwrap();
        assert_eq!(menu.id, "inspect.desktop");
        assert_eq!(menu.action_name(&menu.actions[0]), "inspect");
        let hidden = hidden_in(
            "[Show]\ninspect=false\nopenTerminalHere=true\ncompressfileitemaction=0\n\
             [Other]\nx=false\n",
        );
        let mut hidden: Vec<_> = hidden.into_iter().collect();
        hidden.sort();
        assert_eq!(hidden, ["compressfileitemaction", "inspect"]);
        assert!(hidden_in("").is_empty());
    }

    /// V16: our Set as Wallpaper stands aside for a service menu that does the same.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_service_menu_that_sets_the_wallpaper_is_recognised() {
        let menu = |text: &str| parse("w.desktop", Path::new("/w.desktop"), text, "C").unwrap();
        let plasma = "[Desktop Entry]\nType=Service\nMimeType=image/*;\nActions=set;\n\
            [Desktop Action set]\nName=Use as background\nExec=plasma-apply-wallpaperimage %f\n";
        let named = "[Desktop Entry]\nType=Service\nMimeType=image/*;\nActions=set;\n\
            [Desktop Action set]\nName=Set as Wallpaper\nExec=feh --bg-fill %f\n";
        assert!(crate::wallpaper::offered_by(&menu(plasma)));
        assert!(crate::wallpaper::offered_by(&menu(named)));
        assert!(!crate::wallpaper::offered_by(&menu(SERVICE)));
    }

    #[test]
    fn executable_user_files_shadow_system_files() {
        let f = tempfile::tempdir().unwrap();
        let user = f.path().join("user");
        let system = f.path().join("system");
        fs::create_dir(&user).unwrap();
        fs::create_dir(&system).unwrap();
        let local = user.join("fixture.desktop");
        fs::write(&local, SERVICE.replace("Inspect", "User version")).unwrap();
        fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(system.join("fixture.desktop"), SERVICE).unwrap();
        let dirs = [(user, true), (system, false)];
        assert_eq!(load_from(&dirs, "C")[0].actions[0].name, "Inspect");
        fs::set_permissions(&local, fs::Permissions::from_mode(0o700)).unwrap();
        let entries = load_from(&dirs, "C");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].actions[0].name, "User version");
    }
}
