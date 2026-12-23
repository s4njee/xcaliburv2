//! XDO-02.3: every event `--progress=json` writes has only fields the xs table of the suite's
//! `docs/events.md` lists for its type, and every listed field shows up, so the page and the
//! code change together. (The `transport` object's own fields are the transport module's.)

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use support::{fakessh, xs_rs};

/// The fields every event starts with: the suite's, not the tool's.
const ENVELOPE: [&str; 5] = ["type", "tool", "version", "ts", "job"];

/// The documented fields of each event: in the xs table, a row's backquoted words outside
/// parentheses, other than options; an event's name there (`progress` in `done`'s row)
/// stands for that event's fields.
fn documented() -> BTreeMap<String, BTreeSet<String>> {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/events.md")).unwrap();
    let section = text.split("\n### xs\n").nth(1).expect("no xs section in docs/events.md");
    let section = section.split("\n### ").next().unwrap();
    let mut rows: Vec<(String, Vec<String>)> = Vec::new();
    for line in section.lines() {
        let Some(rest) = line.strip_prefix("| `") else { continue };
        let Some((event, cells)) = rest.split_once("` |") else { continue };
        let (mut depth, mut words, mut word, mut quoted) = (0, Vec::new(), String::new(), false);
        for c in cells.chars() {
            match c {
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth -= 1,
                '`' if quoted => {
                    quoted = false;
                    if depth == 0 && !word.starts_with('-') {
                        words.push(std::mem::take(&mut word));
                    }
                    word.clear();
                }
                '`' => quoted = true,
                _ if quoted => word.push(c),
                _ => {}
            }
        }
        rows.push((event.to_string(), words));
    }
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (event, words) in &rows {
        for word in words {
            match rows.iter().find(|(other, _)| other == word && other != event) {
                Some((_, fields)) => out.entry(event.clone()).or_default().extend(fields.iter().cloned()),
                None => {
                    out.entry(event.clone()).or_default().insert(word.clone());
                }
            }
        }
    }
    out
}

/// The top-level keys of one JSON object, in order (nested objects and arrays are skipped).
fn keys(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let (mut depth, mut i, mut out, mut expect_key) = (0, 0, Vec::new(), false);
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                expect_key = depth == 1;
            }
            b'}' | b']' => depth -= 1,
            b'[' => depth += 1,
            b',' if depth == 1 => expect_key = true,
            b'"' => {
                let start = i + 1;
                i += 1;
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                if depth == 1 && expect_key {
                    out.push(line[start..i].to_string());
                    expect_key = false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

#[test]
fn every_event_has_only_documented_fields_and_every_field_shows_up() {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-json-schema-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/a"), b"a").unwrap();
    fs::write(root.join("src/sub/b"), b"b").unwrap();
    fs::write(root.join("src/secret"), b"s").unwrap();
    fs::set_permissions(root.join("src/secret"), fs::Permissions::from_mode(0o000)).unwrap();
    let src = format!("{}/", root.join("src").display());
    let remote_src = format!("fake:{src}");
    let rsh = fakessh().display().to_string();
    let rsync_path = format!("--rsync-path={}", xs_rs().display());
    let at = |dest: &str| format!("{}/", root.join(dest).display());
    let remote = |dest: &str| format!("fake:{}", at(dest));
    // Push, pull and local copies with a failure, a dry run, and a connection that never opens.
    let runs: Vec<Vec<String>> = vec![
        vec!["-e".into(), rsh.clone(), rsync_path.clone(), src.clone(), remote("pushed")],
        vec!["-e".into(), rsh.clone(), rsync_path.clone(), remote_src.clone(), at("pulled")],
        vec![src.clone(), at("copied")],
        vec!["-n".into(), "-e".into(), rsh.clone(), rsync_path.clone(), src.clone(), remote("dry")],
        vec!["-e".into(), "/bin/false".into(), src.clone(), remote("never")],
    ];
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for args in &runs {
        let output = Command::new(xs_rs())
            .args(["-ai", "--progress=json", "--no-fallback"])
            .args(args)
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env_remove("XSYNC_PROGRESS")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines().filter(|line| line.starts_with('{')) {
            let fields = keys(line);
            assert_eq!(fields[..5], ENVELOPE, "{line}");
            let kind = line.split('"').nth(3).unwrap().to_string();
            seen.entry(kind).or_default().extend(fields.into_iter().skip(5));
        }
    }
    let _ = Command::new("chmod").arg("-R").arg("u+rwX").arg(&root).status();
    let _ = fs::remove_dir_all(&root);
    let documented = documented();
    for (kind, fields) in &seen {
        let listed = documented.get(kind).unwrap_or_else(|| panic!("`{kind}` events are not in docs/events.md's xs table"));
        let extra: Vec<_> = fields.difference(listed).collect();
        assert!(extra.is_empty(), "`{kind}` has fields docs/events.md does not list: {extra:?}");
    }
    // Only over xsh, or between two remote hosts: not run here.
    let elsewhere = [("start", "transport"), ("connection", "transport"), ("connection", "role"), ("done", "transports")];
    for (kind, listed) in &documented {
        for field in listed {
            let shown = seen.get(kind).is_some_and(|fields| fields.contains(field));
            assert!(shown || elsewhere.contains(&(kind.as_str(), field.as_str())), "`{kind}`'s `{field}` never showed up");
        }
    }
}

#[test]
fn the_documented_fields_are_read_as_intended() {
    let documented = documented();
    let fields = |kind: &str| documented[kind].iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(fields("error"), ["code", "errno", "exit_code", "message", "path", "path_bytes_hex", "side"]);
    assert!(fields("done").contains(&"wire_bytes") && fields("done").contains(&"exit_code"));
    assert!(!fields("item").contains(&"-i") && !fields("start").contains(&"push"));
}

#[test]
fn keys_are_read_at_the_top_level_only() {
    assert_eq!(keys(r#"{"type":"x","a":"b,\"c\":1","t":{"k":1},"z":null}"#), ["type", "a", "t", "z"]);
    assert_eq!(keys(r#"{"type":"x","l":["m","n"],"o":[{"p":1}],"q":0}"#), ["type", "l", "o", "q"]);
}
