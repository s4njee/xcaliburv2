//! Changes to hosts.toml by xdis2 itself. Other tools and the owner share the file, so everything
//! that is not xdis2's stays as it is: comments, order, other tools' settings.

use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value, value};
use x_hosts::{Host, Hosts};
use xdis_pipeline::files;

/// The role of the machines that encode.
const ROLE: &str = "xdis";

/// Adds a machine (without `ssh`, this one), or the role and settings to an entry that other tools have made already.
pub fn add(path: &Path, name: &str, ssh: Option<&str>, settings: &[(&str, Value)]) -> Result<()> {
    let before = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    let after = with_host(before.as_deref().unwrap_or_default(), name, ssh, settings)?;
    replace(path, before.as_deref(), &after)
}

/// Takes the machine's role and xdis2's settings out of its entry. The entry stays for the other
/// tools.
pub fn remove(path: &Path, name: &str) -> Result<()> {
    let before =
        std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    replace(path, Some(&before), &without_host(&before, name)?)
}

fn replace(path: &Path, before: Option<&str>, after: &str) -> Result<()> {
    Hosts::parse(after, &path.display().to_string()).context("the changed hosts.toml")?;
    // A link to a file kept elsewhere stays a link.
    let file = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    ensure!(
        std::fs::read_to_string(&file).ok().as_deref() == before,
        "{} was changed meanwhile; try again",
        path.display()
    );
    let folder = file.parent().context("hosts.toml has no folder")?;
    std::fs::create_dir_all(folder)?;
    let mode = std::fs::metadata(&file).ok().map(|meta| meta.permissions());
    files::write_atomic(&file, after.as_bytes())
        .with_context(|| format!("write {}", file.display()))?;
    if let Some(mode) = mode {
        std::fs::set_permissions(&file, mode)?;
    }
    Ok(())
}

fn hosts(doc: &mut DocumentMut) -> Result<&mut ArrayOfTables> {
    doc.entry("host")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .context("the hosts must be [[host]] tables")
}

fn find<'a>(hosts: &'a mut ArrayOfTables, name: &str) -> Option<&'a mut Table> {
    hosts
        .iter_mut()
        .find(|host| host.get("name").and_then(Item::as_str) == Some(name))
}

fn with_host(
    text: &str,
    name: &str,
    ssh: Option<&str>,
    settings: &[(&str, Value)],
) -> Result<String> {
    let mut doc: DocumentMut = text.parse()?;
    let list = hosts(&mut doc)?;
    if find(list, name).is_none() {
        let mut host = Table::new();
        host.insert("name", value(name));
        if let Some(ssh) = ssh {
            host.insert("ssh", value(ssh));
        }
        list.push(host);
    }
    let host = find(list, name).expect("just added");
    let roles = host
        .entry("roles")
        .or_insert_with(|| value(Array::new()))
        .as_array_mut()
        .with_context(|| format!("{name}: roles must be a list"))?;
    if !roles.iter().any(|role| role.as_str() == Some(ROLE)) {
        roles.push(ROLE);
    }
    if !settings.is_empty() {
        let options = host
            .entry(ROLE)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_like_mut()
            .with_context(|| format!("{name}: [host.{ROLE}] must be a table"))?;
        for (key, setting) in settings {
            options.insert(key, value(setting.clone()));
        }
    }
    Ok(doc.to_string())
}

fn without_host(text: &str, name: &str) -> Result<String> {
    let mut doc: DocumentMut = text.parse()?;
    let Some(host) = find(hosts(&mut doc)?, name) else {
        bail!("{name} is not in hosts.toml");
    };
    if let Some(roles) = host.get_mut("roles").and_then(Item::as_array_mut) {
        roles.retain(|role| role.as_str() != Some(ROLE));
    }
    host.remove(ROLE);
    Ok(doc.to_string())
}

/// The line of a mistake, for the messages of x-hosts and xdis2 that only name the entry.
pub(crate) fn locate(text: &str, message: &str) -> String {
    let line_of_entry = |index: usize| {
        text.lines()
            .enumerate()
            .filter(|(_, line)| line.trim_start().starts_with("[[host]]"))
            .nth(index)
            .map(|(line, _)| line + 1)
    };
    let index = message
        .split_once("host[")
        .and_then(|(_, rest)| rest.split_once(']'))
        .and_then(|(index, _)| index.parse().ok())
        .or_else(|| {
            // xdis2's own messages begin with, or name, the machine.
            let hosts = Hosts::parse(text, "hosts.toml").ok()?;
            hosts.iter().position(|host| {
                message.starts_with(&format!("{}: ", host.name))
                    || message.contains(&format!("[host.xdis] for {}", host.name))
            })
        });
    match index.and_then(line_of_entry) {
        Some(line) => format!("the [[host]] on line {line}: {message}"),
        None => message.to_owned(),
    }
}

/// The keys of `[host.xdis]`, `[[host.xdis.schedule]]` and `[host.xdis.busy]`.
pub fn keys() -> [Vec<&'static str>; 3] {
    [
        xdis_core::keys::keys::<crate::host::Options>(),
        xdis_core::keys::keys::<crate::schedule::Entry>(),
        xdis_core::keys::keys::<crate::busy::Entry>(),
    ]
}

/// The keys of a machine's `[host.xdis]` that mean nothing, each with the one that was probably
/// meant. Other programs may keep keys there, so these are no reason to refuse the file.
pub(crate) fn unknown_keys(host: &Host) -> Vec<(String, Option<&'static str>)> {
    static KNOWN: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
        let [mut known, ..] = keys();
        // For `monitor --on`, which reads it on another computer.
        known.push("monitor");
        known
    });
    host.tool(ROLE)
        .into_iter()
        .flat_map(|table| table.keys())
        .filter(|key| !KNOWN.contains(&key.as_str()))
        .map(|key| {
            let nearest = KNOWN
                .iter()
                .map(|known| (distance(key, known), *known))
                .min()
                .filter(|(distance, _)| *distance <= 2.min(key.len() / 2));
            (key.clone(), nearest.map(|(_, known)| known))
        })
        .collect()
}

/// How many letters must be added, removed or changed to make one word of the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut before = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let changed = before + usize::from(x != *y);
            before = row[j + 1];
            row[j + 1] = changed.min(before + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// Whether the coordinator would accept `text` as hosts.toml, machine by machine. A key of
/// `[host.xdis]` that means nothing is an error here.
pub fn check(text: &str) -> Result<()> {
    let folder = tempfile::tempdir()?;
    let defaults = crate::host::Defaults {
        ssh: folder.path().into(),
        scratch: "/scratch".into(),
        slots: 2,
        floor: 2048,
    };
    for host in x_hosts::Hosts::parse(text, "hosts.toml")?.iter() {
        if let Some((key, _)) = unknown_keys(host).first() {
            bail!("{key} means nothing");
        }
        crate::host::target(host.clone(), &defaults)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_misspelled_key_is_found() {
        let hosts = Hosts::parse(
            "[[host]]\nname = \"main\"\n[host.xdis]\nslots = 2\nslot = 3\nmin_free_mb = 1\n\
             monitor = [\"xdis2\"]\nxs_rs_path = \"xs-rs\"\ncolour = 1\n",
            "hosts.toml",
        )
        .unwrap();
        let mut found = unknown_keys(hosts.iter().next().unwrap());
        found.sort();
        assert_eq!(
            found,
            [
                ("colour".to_owned(), None),
                ("min_free_mb".to_owned(), Some("min_free_mib")),
                ("slot".to_owned(), Some("slots")),
            ]
        );
    }

    const FILE: &str = r#"# My machines.
[[host]]
name = "here"
roles = ["xdis"]

# The big one, in the cellar.
[[host]]
name = "north"
ssh = "me@north"   # not north.lan
roles = ["xs", "xdis"]
[host.xdis]
slots = 4 # was 6
[host.xs]
fast = true
"#;

    #[test]
    fn only_xdis_settings_change() {
        let removed = without_host(FILE, "north").unwrap();
        assert_eq!(
            removed,
            FILE.replace(r#"["xs", "xdis"]"#, r#"["xs"]"#)
                .replace("[host.xdis]\nslots = 4 # was 6\n", "")
        );
        let hosts = Hosts::parse(&removed, "test").unwrap();
        assert!(!hosts.get("north").unwrap().has_role("xdis"));
        assert!(without_host(FILE, "south").is_err());

        // Back in, on the entry that is there; and a new machine at the end.
        let settings = [("slots", Value::from(2)), ("scratch", "/fast".into())];
        let added = with_host(&removed, "north", Some("other"), &settings).unwrap();
        let hosts = Hosts::parse(&added, "test").unwrap();
        let north = hosts.get("north").unwrap();
        assert_eq!(north.ssh.as_deref(), Some("me@north"));
        assert!(north.has_role("xs") && north.has_role("xdis"));
        assert_eq!(north.tool("xdis").unwrap()["slots"].as_integer(), Some(2));
        assert!(north.tool("xs").is_some());
        assert!(
            added.contains("# The big one, in the cellar.") && added.contains("# not north.lan")
        );
        let added = with_host(&added, "south", Some("south.lan"), &settings).unwrap();
        assert!(added.starts_with("# My machines.\n[[host]]\nname = \"here\""));
        let hosts = Hosts::parse(&added, "test").unwrap();
        assert_eq!(hosts.len(), 3);
        assert_eq!(
            hosts.get("south").unwrap().ssh.as_deref(),
            Some("south.lan")
        );
        // A file that does not exist yet.
        let new = with_host("", "south", Some("south.lan"), &settings).unwrap();
        assert_eq!(Hosts::parse(&new, "test").unwrap().len(), 1);
    }

    #[test]
    fn a_link_stays_a_link_and_the_mode_stays() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real.toml"), dir.path().join("hosts.toml"));
        std::fs::write(&real, FILE).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        remove(&link, "north").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!std::fs::read_to_string(&real).unwrap().contains("slots"));
        assert!(replace(&link, Some("something else"), FILE).is_err());
    }

    #[test]
    fn a_mistake_names_its_line() {
        assert_eq!(
            locate(FILE, "north: xdis slots must be between 0 and 32"),
            "the [[host]] on line 7: north: xdis slots must be between 0 and 32"
        );
        assert_eq!(
            locate(FILE, "hosts.toml: host[0].name: required"),
            "the [[host]] on line 2: hosts.toml: host[0].name: required"
        );
        assert_eq!(locate(FILE, "something else"), "something else");
    }
}
