//! A server and its clients on loopback.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, FileExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::{Endpoint, EndpointAddr, SecretKey};
use xs_access::server::{serve, Config};
use xs_access::{Client, Code, Kind, ALPN};

struct Lab {
    dir: tempfile::TempDir,
    server: Endpoint,
    client: Endpoint,
    said: Arc<Mutex<Vec<String>>>,
}

async fn endpoint(alpn: &[u8]) -> Endpoint {
    let builder = xs_helper::endpoint_builder(SecretKey::generate(), vec![alpn.to_vec()], true);
    builder.bind_addr("127.0.0.1:0").unwrap().bind().await.unwrap()
}

impl Lab {
    /// A server of `tv` and `secret`, and a client that gets only `tv`.
    async fn new() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["tv/show/season 1", "secret"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        fs::write(dir.path().join("tv/show/season 1/e1.mkv"), content(3_000_000)).unwrap();
        fs::write(dir.path().join("tv/note"), "hello").unwrap();
        fs::write(dir.path().join("secret/key"), "secret").unwrap();
        let (server, client) = (endpoint(ALPN).await, endpoint(b"client").await);
        let said = Arc::new(Mutex::new(Vec::new()));
        let lab = Lab { dir, server, client, said };
        lab.serve(&lab.server);
        lab
    }

    fn serve(&self, server: &Endpoint) {
        let config = format!(
            "[roots]\ntv = {{ path = \"{0}/tv\", kind = \"shows\" }}\nsecret = {{ path = \"{0}/secret\" }}\n[clients]\n{1} = {{ name = \"tablet\", roots = [\"tv\"] }}\n",
            self.dir.path().display(), self.client.id()
        );
        let (serving, config, say) = (server.clone(), Arc::new(Config::parse(&config).unwrap()), self.said.clone());
        tokio::spawn(async move { serve(&serving, config, move |text| say.lock().unwrap().push(text)).await });
    }

    fn tv(&self, path: &str) -> PathBuf {
        self.dir.path().join("tv").join(path)
    }

    fn address(&self) -> EndpointAddr {
        self.server.bound_sockets().into_iter().fold(EndpointAddr::from(self.server.id()), EndpointAddr::with_ip_addr)
    }

    async fn connect(&self) -> Client {
        Client::connect(&self.client, self.address()).await.unwrap()
    }
}

fn content(length: u32) -> Vec<u8> {
    (0..length).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_listed_and_read() {
    let lab = Lab::new().await;
    let client = lab.connect().await;
    let roots = client.roots().await.unwrap();
    assert_eq!(roots.iter().map(|root| (root.name.as_str(), root.kind.as_str())).collect::<Vec<_>>(), [("tv", "shows")]);
    assert_eq!(client.stat("tv", "").await.unwrap().kind, Kind::Folder);
    let path = "show/season 1/e1.mkv";
    let entry = client.stat("tv", path).await.unwrap();
    assert_eq!((entry.kind, entry.size, entry.linked), (Kind::File, 3_000_000, false));

    let file = client.open("tv", path).await.unwrap();
    assert_eq!(file.entry(), &entry);
    let whole = content(3_000_000);
    // Several reads at once, over the borders of the frames and past the end.
    let (a, b, c, d) = tokio::join!(file.read_at(0, 2_500_000), file.read_at(1_048_570, 20), file.read_at(2_999_990, 100), file.read_at(5_000_000, 10));
    assert!(a.unwrap() == whole[..2_500_000] && b.unwrap() == whole[1_048_570..1_048_590]);
    assert!(c.unwrap() == whole[2_999_990..] && d.unwrap().is_empty());
    // Another file under its name is not the one that is open.
    fs::rename(lab.tv("note"), lab.tv(path)).unwrap();
    assert_eq!(file.read_at(0, 4).await.unwrap(), whole[..4]);
    assert_ne!(client.stat("tv", path).await.unwrap().identity, entry.identity);
    file.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_tree_comes_in_one_listing() {
    let lab = Lab::new().await;
    let mut wanted = BTreeMap::from([("note".to_string(), Kind::File), ("show".into(), Kind::Folder), ("show/season 1".into(), Kind::Folder), ("show/season 1/e1.mkv".into(), Kind::File)]);
    for folder in 0..40 {
        fs::create_dir(lab.tv(&format!("f{folder}"))).unwrap();
        wanted.insert(format!("f{folder}"), Kind::Folder);
        // More than one batch in the first.
        for file in 0..if folder == 0 { 600 } else { 20 } {
            fs::write(lab.tv(&format!("f{folder}/{file}")), "").unwrap();
            wanted.insert(format!("f{folder}/{file}"), Kind::File);
        }
    }
    let client = lab.connect().await;
    let mut listing = client.list("tv", "", true).await.unwrap();
    let found = listing.all().await.unwrap();
    let count = found.len();
    let found: BTreeMap<_, _> = found.into_iter().map(|entry| (String::from_utf8(entry.path).unwrap(), entry.kind)).collect();
    assert!(count == found.len() && listing.unreadable.is_empty());
    assert_eq!(found, wanted);
    // One folder, whose paths start there.
    let below = client.list("tv", "show", false).await.unwrap().all().await.unwrap();
    assert_eq!(below.iter().map(|entry| &entry.path[..]).collect::<Vec<_>>(), [b"season 1"]);
    assert_eq!(client.list("tv", "note", true).await.unwrap().all().await.unwrap_err().code, Code::WrongKind);

    // A folder that cannot be read is named, and the rest is there. Root may read everything.
    fs::set_permissions(lab.tv("f1"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(lab.tv("f1")).is_err() {
        let mut listing = client.list("tv", "", true).await.unwrap();
        assert_eq!(listing.all().await.unwrap().len(), count - 20);
        assert!(listing.unreadable.len() == 1 && listing.unreadable[0].0 == b"f1" && listing.unreadable[0].1.code == Code::Denied);
    }
    fs::set_permissions(lab.tv("f1"), fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_leads_out_of_a_root() {
    let lab = Lab::new().await;
    let secret = lab.dir.path().join("secret");
    symlink(&secret, lab.tv("absolute")).unwrap();
    symlink("../secret/key", lab.tv("relative")).unwrap();
    symlink("../../tv/../secret", lab.tv("show/winding")).unwrap();
    symlink("loop", lab.tv("loop")).unwrap();
    // These stay inside.
    symlink("show/season 1", lab.tv("season")).unwrap();
    symlink("../note", lab.tv("show/note")).unwrap();
    let client = lab.connect().await;
    for path in ["../secret/key", "show/../../secret/key", "/etc/passwd", "absolute/key", "relative", "show/winding/key", "absolute"] {
        for code in [client.stat("tv", path).await.unwrap_err(), client.open("tv", path).await.unwrap_err(), client.list("tv", path, true).await.unwrap().all().await.unwrap_err()] {
            assert!(code.code == Code::Outside && code.is_refusal(), "{path}: {code:?}");
        }
    }
    // Neither do names that do not exist, a root for others, and what is no file.
    for (root, path, code) in [("tv", "gone", Code::NotFound), ("tv", "note/x", Code::NotFound), ("tv", "loop", Code::NotFound), ("tv", "show", Code::WrongKind), ("tv", "", Code::WrongKind), ("tv", "a\0b", Code::BadRequest), ("secret", "key", Code::NoRoot), ("none", "", Code::NoRoot)] {
        assert_eq!(client.open(root, path).await.unwrap_err().code, code, "{root} {path:?}");
    }
    assert_eq!(client.open("tv", "season/e1.mkv").await.unwrap().read_at(0, 9).await.unwrap(), content(9));
    assert_eq!(client.open("tv", "show/note").await.unwrap().read_at(0, 9).await.unwrap(), b"hello");

    let found = client.list("tv", "", true).await.unwrap().all().await.unwrap();
    let kind = |path: &str| found.iter().find(|entry| entry.path == path.as_bytes()).map(|entry| (entry.kind, entry.linked));
    assert_eq!(kind("absolute"), Some((Kind::Link, true)));
    assert_eq!(kind("season"), Some((Kind::Folder, true)));
    assert_eq!(kind("show/note"), Some((Kind::File, true)));
    // A linked folder is named, and not gone into.
    assert_eq!(kind("season/e1.mkv"), None);
}

/// Opening a pipe that nobody writes to would wait for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_pipe_is_no_file() {
    let lab = Lab::new().await;
    assert!(std::process::Command::new("mkfifo").arg(lab.tv("pipe")).status().unwrap().success());
    let client = lab.connect().await;
    let opened = tokio::time::timeout(Duration::from_secs(5), client.open("tv", "pipe")).await.expect("it waited");
    assert_eq!(opened.unwrap_err().code, Code::WrongKind);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_read_holds_up_nothing() {
    let lab = Lab::new().await;
    let big = fs::File::create(lab.tv("big")).unwrap();
    big.set_len(4 << 30).unwrap();
    big.write_all_at(b"end", (4 << 30) - 3).unwrap();
    let client = lab.connect().await;
    let file = client.open("tv", "big").await.unwrap();
    // As a player that seeks again and again: more than a connection may have at work.
    for n in 0..200 {
        let _ = tokio::time::timeout(Duration::from_millis(1), file.read_at(n << 20, 16 << 20)).await;
    }
    let started = Instant::now();
    assert_eq!(file.read_at((4 << 30) - 3, 100).await.unwrap(), b"end");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    // A listing dropped half way too.
    for _ in 0..70 {
        drop(client.list("tv", "", true).await.unwrap());
    }
    client.stat("tv", "note").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_and_old_servers_are_told_apart() {
    let lab = Lab::new().await;
    let stranger = endpoint(b"client").await;
    let error = match Client::connect(&stranger, lab.address()).await {
        Ok(client) => client.roots().await.unwrap_err(),
        Err(error) => error,
    };
    assert!(error.code == Code::Denied && error.is_refusal(), "{error:?}");
    assert!(lab.said.lock().unwrap().iter().any(|text| text.contains(&stranger.id().to_string())), "the owner learns the ID");

    let old = endpoint(b"xs-helper/5").await;
    let accepting = old.clone();
    tokio::spawn(async move { while let Some(incoming) = accepting.accept().await { let _ = incoming.await; } });
    let address = old.bound_sockets().into_iter().fold(EndpointAddr::from(old.id()), EndpointAddr::with_ip_addr);
    let started = Instant::now();
    let error = Client::connect(&lab.client, address).await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(error.is_refusal() && error.text.contains("offers no folders"), "{error:?}");
}

/// The server stops and comes back at the same address, as after an update.
#[tokio::test(flavor = "multi_thread")]
async fn a_player_rides_out_a_server_that_restarts() {
    let mut lab = Lab::new().await;
    let client = lab.connect().await;
    let (same, other) = (client.open("tv", "show/season 1/e1.mkv").await.unwrap(), client.open("tv", "note").await.unwrap());
    let (key, port) = (lab.server.secret_key().clone(), lab.server.bound_sockets()[0]);
    let old = std::mem::replace(&mut lab.server, endpoint(b"none").await);
    old.close().await;
    drop(old);
    fs::write(lab.tv("note"), "other").unwrap();
    let reading = tokio::spawn(async move {
        // Several at once, which open it only once.
        let (a, b) = tokio::join!(same.read_at(5, 10), same.read_at(1_000_000, 10));
        (a.unwrap(), b.unwrap())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    // The old one's socket may take a moment to go.
    let mut again = None;
    for _ in 0..50 {
        let builder = xs_helper::endpoint_builder(key.clone(), vec![ALPN.to_vec()], true);
        again = builder.bind_addr(port).unwrap().bind().await.ok();
        if again.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let again = again.expect("the address is free again");
    lab.serve(&again);
    lab.server = again;
    let whole = content(3_000_000);
    let (a, b) = tokio::time::timeout(Duration::from_secs(20), reading).await.expect("it did not come back").unwrap();
    assert!(a == whole[5..15] && b == whole[1_000_000..1_000_010]);
    assert_eq!(other.read_at(0, 5).await.unwrap_err().code, Code::Changed);
    assert_eq!(client.roots().await.unwrap().len(), 1);

    // One that stays away is given up, and says why.
    lab.server.close().await;
    let error = client.with_patience(Duration::from_secs(1)).stat("tv", "note").await.unwrap_err();
    assert!(error.code == Code::Lost && !error.is_refusal(), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_server_closed_is_opened_again() {
    let lab = Lab::new().await;
    let client = lab.connect().await;
    let first = client.open("tv", "note").await.unwrap();
    let mut more = Vec::new();
    for _ in 0..70 {
        more.push(client.open("tv", "note").await.unwrap());
    }
    assert_eq!(first.read_at(0, 5).await.unwrap(), b"hello");
}
