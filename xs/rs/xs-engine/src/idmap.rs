//! Name mapping and ownership overrides: `IdMaps` in remote.cpp and `Ownership`
//! in ownership.cpp. The wire records themselves live in `xs_wire::idmap`.

use std::collections::{HashMap, HashSet};

use xs_wire::idmap::{self, Entry as WireEntry};
use xs_wire::Frame;

use crate::ffi;
use crate::protocol::{feature, Attrs, Options};
use crate::scan::SourceEntry;

/// Sender state: each (kind, id) is described once per transfer.
#[derive(Default)]
pub struct Sender {
    sent: HashSet<(u8, u32)>,
}

impl Sender {
    fn record(&mut self, kind: u8, id: u32, wanted: bool, out: &mut Vec<WireEntry>) {
        if !wanted || !self.sent.insert((kind, id)) {
            return;
        }
        let name = if kind == idmap::USER { ffi::user_name(id) } else { ffi::group_name(id) };
        if let Some(name) = name {
            out.push(WireEntry { kind, id, name });
        }
    }

    /// The `F_IDMAP` frame for a directory and its entries, if any id is new.
    pub fn describe(&mut self, opts: &Options, features: u64, attrs: &Attrs, entries: &[SourceEntry]) -> Option<Frame> {
        if opts.numeric_ids
            || (!opts.owner && !opts.group && !opts.ownership.requested())
            || features & feature::IDMAP == 0
        {
            return None;
        }
        let users = opts.owner || opts.ownership.user_set;
        let groups = opts.group || opts.ownership.group_set;
        let mut records = Vec::new();
        self.record(idmap::USER, attrs.uid, users, &mut records);
        self.record(idmap::GROUP, attrs.gid, groups, &mut records);
        for entry in entries {
            self.record(idmap::USER, entry.meta.attrs.uid, users, &mut records);
            self.record(idmap::GROUP, entry.meta.attrs.gid, groups, &mut records);
        }
        if records.is_empty() {
            None
        } else {
            Some(idmap::encode(&records))
        }
    }
}

/// What a `--usermap` or `--groupmap` rule matches: an id, a range of them, a name, or a
/// name by wildcard. An id the sender had no name for has the empty name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum From {
    Id(u32),
    Range(u32, u32),
    Name(Vec<u8>),
    Wild(Vec<u8>),
}

/// One rule, resolved on the receiver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    from: From,
    to: u32,
}

impl Rule {
    fn matches(&self, id: u32, name: &[u8]) -> bool {
        match &self.from {
            From::Id(from) => *from == id,
            From::Range(first, last) => (*first..=*last).contains(&id),
            From::Name(from) => from == name,
            From::Wild(pattern) => crate::filter::wildcard(pattern, name),
        }
    }
}

/// The id a list of rules gives `id`, called `name` by the sender: the first that matches.
pub fn mapped(rules: &[Rule], id: u32, name: &[u8]) -> Option<u32> {
    rules.iter().find(|rule| rule.matches(id, name)).map(|rule| rule.to)
}

/// A map's rules as (what it matches, the receiver's name), in rsync's syntax and with its
/// errors, which it finds from the last rule to the first.
fn rules_of<'m>(option: &str, map: &'m [u8]) -> Result<Vec<(From, &'m [u8])>, String> {
    let mut rules = Vec::new();
    for item in map.split(|&byte| byte == b',').rev() {
        let shown = |text: &[u8]| String::from_utf8_lossy(text).into_owned();
        let Some(colon) = item.iter().position(|&byte| byte == b':') else {
            return Err(format!("No colon found in --{option}: {}", shown(item)));
        };
        let (from, to) = (&item[..colon], &item[colon + 1..]);
        if to.is_empty() {
            return Err(format!("No name found after colon --{option}: {}", shown(item)));
        }
        let from = if from.first().is_some_and(u8::is_ascii_digit) {
            let id = |text: &[u8]| {
                std::str::from_utf8(text).ok().filter(|text| !text.contains('+')).and_then(|text| text.parse::<u32>().ok())
            };
            let parsed = match from.iter().position(|&byte| byte == b'-') {
                Some(dash) => id(&from[..dash]).zip(id(&from[dash + 1..])).map(|(first, last)| From::Range(first, last)),
                None => id(from).map(From::Id),
            };
            parsed.ok_or_else(|| format!("Invalid number in --{option}: {}", shown(from)))?
        } else if from.iter().any(|byte| b"*[?".contains(byte)) {
            From::Wild(from.to_vec())
        } else {
            From::Name(from.to_vec())
        };
        rules.push((from, to));
    }
    Ok(rules)
}

/// Whether a map can be read at all: checked where it is given, before anything starts.
pub fn check_map(option: &str, map: &[u8]) -> Result<(), String> {
    rules_of(option, map).map(drop)
}

/// The rules of a map, first to last. A name `lookup` does not know is reported, and its
/// rule left out.
pub fn parse_map(option: &str, map: &[u8], lookup: fn(&[u8]) -> Option<u32>) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for (from, to) in rules_of(option, map)? {
        match resolve(to, lookup)? {
            Some(to) => rules.push(Rule { from, to }),
            None => eprintln!("xs-rs: Unknown --{option} name on receiver: {}", String::from_utf8_lossy(to)),
        }
    }
    rules.reverse();
    Ok(rules)
}

/// A name or a numeric id on this side; an id above a `u32` is a syntax error.
fn resolve(name: &[u8], lookup: fn(&[u8]) -> Option<u32>) -> Result<Option<u32>, String> {
    if !name.is_empty() && name.iter().all(u8::is_ascii_digit) {
        let text = String::from_utf8_lossy(name);
        text.parse().map(Some).map_err(|_| format!("Invalid ID number: {text}"))
    } else {
        Ok(lookup(name))
    }
}

/// Receiver state: remote id to local id, as `IdMaps::learn` and `map`, and the names the
/// sender gave them, for `--usermap` and `--groupmap`.
#[derive(Default)]
pub struct Receiver {
    uid: HashMap<u32, u32>,
    gid: HashMap<u32, u32>,
    names: HashMap<(u8, u32), Vec<u8>>,
}

impl Receiver {
    pub fn learn(&mut self, payload: &[u8]) {
        for entry in idmap::decode(payload) {
            self.names.insert((entry.kind, entry.id), entry.name.clone());
            match entry.kind {
                idmap::USER => {
                    if let Some(id) = ffi::user_id(&entry.name) {
                        self.uid.insert(entry.id, id);
                    }
                }
                idmap::GROUP => {
                    if let Some(id) = ffi::group_id(&entry.name) {
                        self.gid.insert(entry.id, id);
                    }
                }
                _ => {}
            }
        }
    }

    /// The first rule that matches, else the id this side has for the name (`-o`/`-g`
    /// without `--numeric-ids`), else the sender's id.
    pub fn apply(&self, attrs: &mut Attrs, opts: &Options) {
        let name = |kind, id| self.names.get(&(kind, id)).map_or(&b""[..], Vec::as_slice);
        let own = |ids: &HashMap<u32, u32>, id: u32| if opts.maps_names() { ids.get(&id).copied() } else { None };
        let (uid, gid) = (attrs.uid, attrs.gid);
        attrs.uid =
            mapped(&opts.ownership.user_rules, uid, name(idmap::USER, uid)).or_else(|| own(&self.uid, uid)).unwrap_or(uid);
        attrs.gid =
            mapped(&opts.ownership.group_rules, gid, name(idmap::GROUP, gid)).or_else(|| own(&self.gid, gid)).unwrap_or(gid);
    }
}

/// The ids this run sets, as rsync decides them: an owner as root, a group as root or one
/// of this process's own.
pub fn targets(opts: &Options, attrs: &Attrs) -> (Option<u32>, Option<u32>) {
    let uid = (opts.owner && opts.acts_as_root()).then_some(attrs.uid);
    let gid = (opts.group && opts.may_set_gid(attrs.gid)).then_some(attrs.gid);
    (uid, gid)
}

/// Apply `targets` to an open file before it is published.
pub fn chown_file(file: &std::fs::File, path: &std::path::Path, opts: &Options, attrs: &Attrs) {
    let (uid, gid) = targets(opts, attrs);
    crate::attributes::chown_open(file, path, uid, gid);
}

/// Apply `targets` to a path; symlinks are changed without following them.
pub fn chown_path(path: &std::path::Path, opts: &Options, attrs: &Attrs, nofollow: bool) {
    let (uid, gid) = targets(opts, attrs);
    crate::attributes::chown(path, uid, gid, nofollow);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Ownership;

    #[test]
    fn numeric_names_resolve_without_libc() {
        let mut ownership =
            Ownership { user: b"1234".to_vec(), group: b"5678".to_vec(), user_set: true, group_set: true, ..Default::default() };
        ownership.init().unwrap();
        assert_eq!(mapped(&ownership.user_rules, 1, b"root"), Some(1234));
        assert_eq!(mapped(&ownership.group_rules, 2, b""), Some(5678));
    }

    #[test]
    fn a_missing_map_leaves_the_source_id_alone() {
        assert_eq!(mapped(&Ownership::default().user_rules, 42, b"x"), None);
    }

    #[test]
    fn a_numeric_id_above_a_u32_is_a_syntax_error() {
        let mut ownership = Ownership { user: b"4294967296".to_vec(), user_set: true, ..Default::default() };
        assert!(ownership.init().is_err());
    }

    #[test]
    fn the_first_rule_that_matches_decides() {
        let rules = parse_map("usermap", b"7:70,10-20:15,alice:1,b*:2,:3,*:4", |_| None).unwrap();
        for (id, name, to) in
            [(7, "x", 70), (10, "alice", 15), (20, "", 15), (21, "alice", 1), (21, "bob", 2), (21, "", 3), (21, "carol", 4)]
        {
            assert_eq!(mapped(&rules, id, name.as_bytes()), Some(to), "{id} {name:?}");
        }
        // A name this side lacks leaves its rule out.
        assert_eq!(parse_map("usermap", b"1:nobody-here,1:5", |_| None).unwrap().len(), 1);
    }

    #[test]
    fn a_malformed_map_gets_rsyncs_words() {
        for (map, error) in [
            (&b"foo"[..], "No colon found in --usermap: foo"),
            (b"*:", "No name found after colon --usermap: *:"),
            (b"1-:2", "Invalid number in --usermap: 1-"),
            (b"1-2-3:2", "Invalid number in --usermap: 1-2-3"),
            (b"bad,1x:2", "Invalid number in --usermap: 1x"),
        ] {
            assert_eq!(check_map("usermap", map).unwrap_err(), error);
        }
    }
}
