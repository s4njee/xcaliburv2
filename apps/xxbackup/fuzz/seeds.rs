//! Writes the starting inputs: the pieces of a real repository, and what a real client and server
//! say to each other.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use xb_format::SigningKey;
use xb_store::serve::Connection;
use xb_store::{Backend, ServeStore, Store};

#[path = "fuzz_targets/common.rs"]
mod common;

/// Keeps what goes through.
struct Tee<T>(T, Arc<Mutex<Vec<u8>>>);

impl<T: Read> Read for Tee<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buffer)?;
        self.1.lock().unwrap().extend(&buffer[..n]);
        Ok(n)
    }
}

impl<T: Write> Write for Tee<T> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let n = self.0.write(buffer)?;
        self.1.lock().unwrap().extend(&buffer[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn main() {
    let corpus = PathBuf::from(std::env::args_os().nth(1).expect("the corpus directory"));
    let save = |target: &str, name: &str, bytes: &[u8]| {
        let dir = corpus.join(target);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), bytes).unwrap();
    };
    let objects = &common::BASE.objects;
    let snapshot = &common::BASE.snapshot;
    let id = snapshot.snapshot_id.as_str();
    let repo_id = &snapshot.repo_id;

    save(
        "records",
        "config",
        &[b"\0", &*objects["config.json"]].concat(),
    );
    let commit = &objects[&format!("snapshots/{id}/snapshot.json")];
    save("records", "commit", &[b"\x01", &**commit].concat());
    let ledger = format!(
        r#"\x02{{"format":1,"repo_id":"{repo_id}","prune_id":"00000000000000000000000000000001","marked_at":"2026-01-01T00:00:00Z","delete_after":"2026-01-02T00:00:00Z","objects":[{{"path":"snapshots/{id}/snapshot.json","b3":"{}"}}]}}"#,
        "0".repeat(64)
    );
    save(
        "records",
        "ledger",
        ledger.replace("\\x02", "\x02").as_bytes(),
    );
    let memory = Arc::new(common::Memory(Mutex::new(objects.clone())));
    let lease = xb_core::lock::Lease::acquire(
        Arc::clone(&memory) as Arc<dyn Backend>,
        repo_id,
        "host",
        xb_core::lock::Mode::Shared,
        std::time::Duration::ZERO,
        &mut || Ok(()),
    )
    .unwrap();
    let key = memory.list("locks/").unwrap().remove(0);
    let lock = memory.0.lock().unwrap()[&key].clone();
    save("records", "lock", &[b"\x03", &*lock].concat());
    drop(lease);

    let manifest = &objects[&format!("snapshots/{id}/manifest.jsonl.zst")];
    let manifest = zstd::decode_all(&**manifest).unwrap();
    let start = manifest.iter().position(|&byte| byte == b'\n').unwrap() + 1;
    save("manifest", "all", &manifest[start..]);
    save("restore", "all", &manifest[start..]);
    for (n, line) in manifest[start..].split(|&byte| byte == b'\n').enumerate() {
        save("restore", &format!("line{n}"), line);
    }

    // Ways out of the target.
    let line = |path: &str| {
        let text = str::from_utf8(&manifest[start..]).unwrap();
        let start = format!(r#"{{"path":"{path}","#);
        let found = text.lines().find(|line| line.starts_with(&start));
        found.unwrap().to_owned()
    };
    let named = |line: &str, old: &str, new: &str| {
        line.replacen(
            &format!(r#""path":"{old}""#),
            &format!(r#""path":"{new}""#),
            1,
        )
    };
    let (file, link) = (line("a"), line("dir/link"));
    for (n, path) in ["../beside/file", "../new", "/../new", "dir/../../new"]
        .iter()
        .enumerate()
    {
        save(
            "restore",
            &format!("up{n}"),
            named(&file, "a", path).as_bytes(),
        );
    }
    let out = named(&link, "dir/link", "out").replace("../a", "../beside");
    assert!(out.contains("../beside"));
    let through = named(&file, "a", "out/file");
    save("restore", "through", format!("{out}\n{through}").as_bytes());
    let hard = through.replace(r#""type":"file""#, r#""type":"hardlink""#);
    save(
        "restore",
        "hard",
        format!("{out}\n{hard}\n{file}").as_bytes(),
    );

    // A part of small files only. The base has one that is larger than the longest input.
    let small = {
        let source = common::work().join("base");
        fs::remove_file(source.join("large")).unwrap();
        let memory = Arc::new(common::Memory::default());
        let repo = xb_core::repository::Repository::init(
            Arc::clone(&memory) as Arc<dyn Backend>,
            common::config(),
        )
        .unwrap();
        let mut index = xb_core::dedup::MemoryIndex::default();
        xb_core::backup::backup(
            &repo,
            &common::spec(&source),
            &xb_core::scan::InterimScanner,
            None,
            &mut index,
            &mut xb_core::job::Silent,
            &mut || Ok(()),
        )
        .unwrap();
        memory.0.lock().unwrap().clone()
    };
    let find = |objects: &BTreeMap<String, Arc<[u8]>>, end: &str| {
        let mut found = objects.iter();
        found
            .find(|(key, _)| key.starts_with("parts/") && key.ends_with(end))
            .map(|(_, data)| data.clone())
            .unwrap()
    };
    let (tar, index) = (find(&small, ".tar"), find(&small, ".idx"));
    save("part", "small", &tar);
    save("tar", "part", &tar);
    let len = u16::try_from(index.len()).unwrap().to_le_bytes();
    save("index", "small", &[&len, &*index, &*tar].concat());

    let checkpoint = objects
        .iter()
        .find(|(key, _)| key.ends_with(".checkpoint.zst"))
        .map(|(_, data)| zstd::decode_all(&**data).unwrap());
    let checkpoint = checkpoint.unwrap_or_else(|| {
        format!(
            r#"{{"format":1,"repo_id":"{repo_id}","snapshot_id":"{id}","sequence":1,"time":"2026-01-01T00:00:00Z","entries":[{}],"parts":{}}}"#,
            manifest[start..]
                .split(|&byte| byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(String::from_utf8_lossy)
                .collect::<Vec<_>>()
                .join(","),
            serde_json::to_string(&snapshot.parts).unwrap()
        )
        .into_bytes()
    });
    save("checkpoint", "one", &checkpoint);

    // A conversation, from both sides.
    let (sent, answered) = (Arc::default(), Arc::default());
    let (to, from) = (Arc::clone(&sent), Arc::clone(&answered));
    let fence = common::Fence::new();
    std::env::set_current_dir(&fence.inside).unwrap();
    let store = ServeStore::with_connection("r", move || {
        let (client, server) = UnixStream::pair()?;
        std::thread::spawn(move || {
            let options = xb_core::ServeOptions::default();
            xb_core::serve(server.try_clone().unwrap(), server, &options)
        });
        Ok(Connection {
            input: Box::new(Tee(client.try_clone()?, Arc::clone(&from))),
            output: Box::new(Tee(client, Arc::clone(&to))),
            process: None,
        })
    });
    let _ = store.list("");
    let _ = store.put_once("config.json", &mut &b"{}"[..]);
    let _ = store.put_once("parts/aa/x.tar", &mut &b"data"[..]);
    let _ = store.stat("config.json");
    let _ = store.list_stats("");
    if let Ok(mut object) = store.open("config.json") {
        let _ = io::copy(&mut object, &mut io::sink());
    }
    let _ = store.snapshot_names();
    let _ = store.delete("parts/aa/x.tar");
    let _ = store.clean(std::time::SystemTime::now());
    save("client", "talk", &answered.lock().unwrap());
    for flags in [0, 1, 2, 4] {
        let talk = [&[flags][..], &sent.lock().unwrap()].concat();
        save("server", &format!("talk{flags}"), &talk);
    }

    for (n, text) in ["5%", "unlimited", "1/7", "2.5%", "host,paths", "1.5G"]
        .iter()
        .enumerate()
    {
        save("text", &format!("rule{n}"), text.as_bytes());
    }
    let _ = SigningKey::parse("");
    save(
        "text",
        "public",
        b"untrusted comment: minisign public key\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n",
    );
    let lines = [
        r#"{"id":1,"call":"hello","with":{"version":1,"client":"seed"}}"#,
        r#"{"id":2,"call":"put_repository","with":{"name":"nas","url":"/repo","password-file":"/p"}}"#,
        r#"{"id":3,"call":"start","with":{"request":{"op":"backup","repo":"nas","sources":["/home"],"options":{"tags":["a"]}}}}"#,
        r#"{"id":3,"call":"start","with":{"request":{"op":"replicate","repo":"nas","destination":"other"}}}"#,
        r#"{"id":3,"call":"start","with":{"request":{"op":"repair_snapshots","repo":"nas"}}}"#,
        r#"{"id":5,"call":"put_plan","with":{"name":"home","sources":["/home"],"schedule":{"every":"1h"},"destination":[{"repository":"nas"}]}}"#,
        r#"{"id":4,"call":"answer","with":{"job":1,"question":1,"answer":{"answer":"confirm","yes":true}}}"#,
        r#"{"line":"push","push":"log","data":{"job":1,"level":"warning","message":"m"}}"#,
        r#"{"line":"reply","id":4,"error":{"kind":"denied","message":"no"}}"#,
        "",
    ];
    save("ipc", "lines", lines.join("\n").as_bytes());
}
