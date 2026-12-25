//! Drives the reference client (backlog INT-1) through everything that a file manager does with
//! archives. Each story runs in process and through the worker, and must show the same.

#[path = "../examples/reference_client/client.rs"]
mod client;

use client::{Client, Preferences, Step};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use xc_core::browse::IndexCache;
use xc_core::job::Limits;

struct Desk {
    dir: PathBuf,
    shown: RefCell<Vec<Value>>,
}

impl Desk {
    fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
        let path = self.dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap()
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.dir.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Act out `story` twice. Its steps are JSON, with `$` for the story's folder, and give what the
/// client showed, with the folder as `$` again.
fn story(story: impl Fn(&Desk, &mut dyn FnMut(Value) -> Vec<Value>)) {
    let mut both = Vec::new();
    for worker in [None, Some(PathBuf::from(env!("CARGO_BIN_EXE_xc")))] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let folder = dir.to_str().unwrap().to_owned();
        let desk = Desk {
            dir,
            shown: RefCell::default(),
        };
        let preferences = Preferences {
            worker,
            temporary: desk.dir.join("temporary"),
            cache: Some(IndexCache::new(desk.dir.join("cache"))),
            limits: Limits {
                member_bytes: Some(10 << 20),
                ask: true,
                ..Limits::default()
            },
            ..Preferences::default()
        };
        let mut client = Client::new(preferences, |value: Value| {
            let text = value.to_string().replace(&folder, "$");
            desk.shown
                .borrow_mut()
                .push(serde_json::from_str(&text).unwrap());
        });
        let mut all = Vec::new();
        story(&desk, &mut |step| {
            let step = step.to_string().replace("$", &folder);
            client.step(serde_json::from_str::<Step>(&step).unwrap());
            let shown = std::mem::take(&mut *desk.shown.borrow_mut());
            all.extend(shown.iter().filter_map(steady));
            shown
        });
        both.push(all);
    }
    let worker = both.pop().unwrap();
    assert_eq!(both.pop().unwrap(), worker, "the worker differs");
}

/// What is the same each time: not the names of temporary folders, nor how far a cancelled job came.
fn steady(shown: &Value) -> Option<Value> {
    let mut shown = shown.clone();
    if shown["show"] == "opened" || shown["show"] == "phase" {
        return None;
    }
    if shown["status"] == "cancelled" {
        shown["percent"] = Value::Null;
        shown["entries"] = Value::Null;
    }
    Some(shown)
}

/// The one thing shown as `what`.
fn only<'a>(shown: &'a [Value], what: &str) -> &'a Value {
    let mut found = shown.iter().filter(|value| value["show"] == what);
    let one = found
        .next()
        .unwrap_or_else(|| panic!("no {what} in {shown:#?}"));
    assert!(found.next().is_none(), "more than one {what} in {shown:#?}");
    one
}

fn done(shown: &[Value]) -> &Value {
    let result = only(shown, "result");
    assert_eq!(result["status"], "succeeded", "{shown:#?}");
    result
}

fn trip(desk: &Desk) {
    desk.write("trip/notes.txt", "day one");
    desk.write("trip/photos/a.jpg", "a");
    desk.write("trip/photos/b.jpg", "bb");
}

#[test]
fn makes_an_archive_and_looks_into_it() {
    story(|desk, act| {
        trip(desk);
        let create = json!({"do": "create", "archive": "$/trip.tar.zst", "sources": ["$/trip"],
            "answers": [{"answer": "confirm", "yes": true}]});
        let shown = act(create.clone());
        assert_eq!(done(&shown)["percent"], 100);
        assert!(
            shown
                .iter()
                .any(|it| it["show"] == "phase" && it["text"] == "Finalizing archive")
        );
        // It is there now, so this asks.
        let shown = act(create);
        assert_eq!(only(&shown, "question")["id"], "action.replace_archive");
        done(&shown);

        let shown = act(json!({"do": "open", "archive": "$/trip.tar.zst"}));
        let archive = only(&shown, "archive");
        assert_eq!(archive["entries"], 5);
        assert_eq!(
            archive["menu"],
            json!({"extract": true, "test": true, "change": true})
        );
        assert!(archive["save_as"].as_array().unwrap().len() > 3);
        let shown = act(json!({"do": "list", "folder": "trip"}));
        let rows = &only(&shown, "folder")["rows"];
        assert_eq!(
            (&rows[0]["name"], &rows[0]["kind"]),
            (&json!("photos"), &json!("directory"))
        );
        assert_eq!(rows[1]["name"], "notes.txt");
        let shown = act(json!({"do": "preview", "file": "trip/notes.txt"}));
        assert_eq!(only(&shown, "preview")["text"], "day one");

        let shown = act(json!({"do": "open_with", "file": "trip/photos/b.jpg"}));
        let opened = only(&shown, "opened");
        assert_eq!(opened["bytes"], 2);
        let copy = opened["path"].as_str().unwrap();
        assert!(
            copy.starts_with("$/temporary/") && copy.ends_with("/b.jpg"),
            "{copy}"
        );
        assert!(!desk.dir.join(copy.trim_start_matches("$/")).exists());
        assert_eq!(archive["tested"], false);
        done(&act(json!({"do": "test"})));
        let shown = act(json!({"do": "open", "archive": "$/trip.tar.zst"}));
        assert_eq!(only(&shown, "archive")["tested"], true);
    });
}

#[test]
fn extracts_a_selection_and_answers_for_conflicts() {
    story(|desk, act| {
        trip(desk);
        done(&act(
            json!({"do": "create", "archive": "$/trip.tar", "sources": ["$/trip"]}),
        ));
        act(json!({"do": "open", "archive": "$/trip.tar"}));
        desk.write("out/trip/photos/a.jpg", "mine");
        desk.write("out/trip/photos/b.jpg", "mine");
        let photos = json!(["trip/photos"]);
        let shown = act(json!({"do": "review", "destination": "$/out", "selected": photos}));
        let review = only(&shown, "review");
        assert_eq!(review["fits"], true);
        assert!(review["conflicts"].as_array().unwrap().len() >= 2);

        // The first answer doesn't fit, so the question stays.
        let shown = act(json!({"do": "extract", "destination": "$/out",
            "selected": ["trip/photos/a.jpg"],
            "answers": [
                {"answer": "confirm", "yes": true},
                {"answer": "conflict", "resolution": {"resolution": "keep_both"}}]}));
        assert_eq!(only(&shown, "error")["code"], "invalid_request");
        assert_eq!(only(&shown, "question")["id"], "question.conflict");
        done(&shown);
        let shown = act(json!({"do": "extract", "destination": "$/out",
            "selected": ["trip/photos/b.jpg"],
            "answers": [{"answer": "conflict", "resolution": {"resolution": "backup"}}]}));
        done(&shown);
        assert_eq!(desk.names("out/trip"), ["photos"]);
        let names = ["a (1).jpg", "a.jpg", "b.jpg", "b.jpg~"];
        assert_eq!(desk.names("out/trip/photos"), names);
        assert_eq!(desk.read("out/trip/photos/a.jpg"), "mine");
        assert_eq!(desk.read("out/trip/photos/b.jpg"), "bb");

        // Closing the question's window cancels, and shows no error.
        let extract = json!({"do": "extract", "destination": "$/out", "selected": photos});
        let shown = act(extract);
        assert_eq!(only(&shown, "result")["status"], "cancelled");
        assert!(shown.iter().all(|it| it["show"] != "error"));
        let skip =
            json!({"answer": "conflict", "resolution": {"resolution": "skip"}, "scope": "job"});
        let shown = act(json!({"do": "retry", "answers": [skip]}));
        assert_eq!(done(&shown)["skipped"].as_array().unwrap().len(), 2);

        let flat = json!({"do": "extract", "destination": "$/flat", "without_folders": true});
        done(&act(flat));
        assert_eq!(desk.names("flat"), ["a.jpg", "b.jpg", "notes.txt"]);
    });
}

#[test]
fn changes_and_converts_an_archive() {
    story(|desk, act| {
        trip(desk);
        done(&act(
            json!({"do": "create", "archive": "$/trip.tar.gz", "sources": ["$/trip"], "level": 1}),
        ));
        act(json!({"do": "open", "archive": "$/trip.tar.gz"}));
        desk.write("new.txt", "new");
        let shown = act(json!({"do": "add", "sources": ["$/new.txt"], "folder": "trip"}));
        done(&shown);
        assert_eq!(only(&shown, "archive")["entries"], 6);
        done(&act(json!({"do": "remove", "selected": ["trip/photos"]})));
        done(&act(
            json!({"do": "rename", "from": "trip/new.txt", "to": "trip/old.txt"}),
        ));
        done(&act(json!({"do": "convert", "output": "$/trip.tar.xz"})));
        act(json!({"do": "open", "archive": "$/trip.tar.xz"}));
        let shown = act(json!({"do": "list", "folder": "trip"}));
        let rows = only(&shown, "folder")["rows"].as_array().unwrap();
        let names: Vec<_> = rows
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["notes.txt", "old.txt"]);
        // The first one is still there, so nothing replaces it.
        let shown = act(json!({"do": "convert", "output": "$/trip.tar.gz"}));
        assert_eq!(only(&shown, "error")["code"], "conflict");
    });
}

#[test]
fn cancelling_leaves_what_was_there() {
    story(|desk, act| {
        // Each job waits with a question, so it cannot be over before the cancel gets to it.
        // The engine's own tests cancel in the middle of the work.
        desk.write("big", vec![7; 1 << 20]);
        desk.write("big.tar.xz", "not to be replaced");
        let shown = act(
            json!({"do": "create", "archive": "$/big.tar.xz", "sources": ["$/big"],
            "cancel": true}),
        );
        assert_eq!(only(&shown, "result")["status"], "cancelled");
        assert_eq!(desk.names("."), ["big", "big.tar.xz"]);
        let kept = std::fs::read(desk.dir.join("big.tar.xz")).unwrap();
        assert_eq!(kept, b"not to be replaced");
        done(&act(
            json!({"do": "create", "archive": "$/big.tar", "sources": ["$/big"]}),
        ));
        act(json!({"do": "open", "archive": "$/big.tar"}));
        std::fs::create_dir(desk.dir.join("out")).unwrap();
        desk.write("out/big", "mine");
        let shown = act(json!({"do": "extract", "destination": "$/out", "cancel": true}));
        assert_eq!(only(&shown, "result")["status"], "cancelled");
        assert_eq!(std::fs::read(desk.dir.join("out/big")).unwrap(), b"mine");
        assert_eq!(desk.names("out"), ["big"]);
    });
}

#[cfg(feature = "libarchive")]
#[test]
fn asks_for_a_password_until_it_is_right() {
    const PASSWORD: &str = "fixture password";
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../xc-core/tests/fixtures/locked-data.7z");
    story(|desk, act| {
        fs::copy(&fixture, desk.dir.join("a.7z")).unwrap();
        act(json!({"do": "open", "archive": "$/a.7z"}));
        let password = |password| json!({"password": password});
        let shown = act(json!({"do": "extract", "destination": "$/out",
            "answers": [password("wrong"), password(PASSWORD)]}));
        done(&shown);
        assert_eq!(
            shown
                .iter()
                .filter(|it| it["id"] == "question.password")
                .count(),
            2
        );
        assert!(!format!("{shown:?}").contains(PASSWORD));
        // Given once for the window, it isn't asked for again.
        act(json!({"do": "open", "archive": "$/a.7z", "password": PASSWORD}));
        done(&act(json!({"do": "extract", "destination": "$/again"})));
        assert_eq!(desk.names("again"), desk.names("out"));
    });
}

#[test]
fn says_what_is_wrong_and_what_to_do() {
    story(|desk, act| {
        desk.write("notes.txt", "not an archive");
        let shown = act(json!({"do": "open", "archive": "$/notes.txt"}));
        assert_eq!(only(&shown, "error")["code"], "not_an_archive");

        // Damage in the second file.
        desk.write("one", vec![1; 2000]);
        desk.write("two", vec![2; 300_000]);
        done(&act(
            json!({"do": "create", "archive": "$/d.tar", "sources": ["$/one", "$/two"]}),
        ));
        act(json!({"do": "open", "archive": "$/d.tar"}));
        let bytes = fs::read(desk.dir.join("d.tar")).unwrap();
        desk.write("d.tar", &bytes[..100_000]);
        let shown = act(json!({"do": "test"}));
        let error = only(&shown, "error");
        assert_eq!(error["offer"], "salvage", "{error}");
        assert!(
            error["suggestion"]
                .as_str()
                .unwrap()
                .contains("extract what can be read")
        );
        let shown = act(json!({"do": "salvage", "destination": "$/saved"}));
        assert_eq!(only(&shown, "result")["status"], "partial", "{shown:#?}");
        assert_eq!(fs::read(desk.dir.join("saved/one")).unwrap(), vec![1; 2000]);
    });
}

#[test]
fn asks_before_a_large_file_and_a_setuid_program() {
    use std::os::unix::fs::PermissionsExt;
    story(|desk, act| {
        desk.write("zeros", vec![0; 11 << 20]);
        done(&act(
            json!({"do": "create", "archive": "$/zeros.tar.zst", "sources": ["$/zeros"]}),
        ));
        act(json!({"do": "open", "archive": "$/zeros.tar.zst"}));
        let extract = |yes| json!({"do": "extract", "destination": "$/out", "answers": [{"answer": "confirm", "yes": yes}]});
        let shown = act(extract(false));
        assert_eq!(only(&shown, "question")["id"], "action.exceed_limit");
        assert!(!desk.dir.join("out/zeros").exists());

        desk.write("tool", "#!/bin/sh");
        let set_id = fs::Permissions::from_mode(0o4755);
        fs::set_permissions(desk.dir.join("tool"), set_id).unwrap();
        done(&act(
            json!({"do": "create", "archive": "$/tool.tar", "sources": ["$/tool"]}),
        ));
        act(json!({"do": "open", "archive": "$/tool.tar"}));
        let shown = act(extract(false));
        assert_eq!(
            only(&shown, "question")["id"],
            "action.keep_special_permissions"
        );
        assert_eq!(
            done(&shown)["limitations"],
            json!(["limitation.not_restored"])
        );
        let mode = fs::metadata(desk.dir.join("out/tool"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7000, 0);
    });
}

/// The guide names every part of the client, and only parts that exist.
#[test]
fn the_guide_links_to_the_client() {
    let docs = include_str!("../../../docs/integration.md");
    let code = include_str!("../examples/reference_client/client.rs");
    let mut parts: Vec<_> = code
        .lines()
        .filter_map(|line| line.trim().strip_prefix("// region: "))
        .collect();
    let mut named: Vec<_> = docs
        .split("region `")
        .skip(1)
        .map(|part| part.split('`').next().unwrap())
        .collect();
    named.sort_unstable();
    named.dedup();
    parts.sort_unstable();
    assert_eq!(named, parts);
}
