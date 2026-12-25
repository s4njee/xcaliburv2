//! SEC-4: a snapshot that was changed, or signed by someone else, fails.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use xb_core::check::check_signed;
use xb_core::dedup::MemoryIndex;
use xb_core::job::Silent;
use xb_core::repository::Repository;
use xb_format::snapshot::{Compression, Config, Snapshot};
use xb_format::{RepositoryIdentity, SigningKey, TrustedKeys};
use xb_store::{Backend, LocalStore};

struct Made {
    dir: tempfile::TempDir,
    repo: Repository,
    index: MemoryIndex,
}

impl Made {
    fn new(encrypted: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        tree(&dir.path().join("src"));
        fs::create_dir(dir.path().join("repo")).unwrap();
        let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir.path().join("repo")).unwrap());
        let repo = if encrypted {
            let config = Config::encrypted(TIME, Compression::Auto).unwrap();
            Repository::init_with_identity(store, config, RepositoryIdentity::generate())
        } else {
            Repository::init(store, Config::plain(TIME).unwrap())
        };
        Self {
            dir,
            repo: repo.unwrap(),
            index: MemoryIndex::default(),
        }
    }

    fn backup(&mut self) -> Snapshot {
        let source = self.dir.path().join("src");
        run(&self.repo, &source, &mut self.index, None).snapshot
    }

    fn problems(&self, trusted: Option<&TrustedKeys>) -> Vec<String> {
        check_signed(&self.repo, None, trusted, &mut Silent)
            .unwrap()
            .problems
    }

    fn object(&self, snapshot: &Snapshot, name: &str) -> PathBuf {
        let key = self.repo.snapshot_key(&snapshot.snapshot_id, name);
        self.dir.path().join("repo").join(key)
    }
}

fn put(path: &Path, bytes: &[u8]) {
    let _ = fs::remove_file(path);
    fs::write(path, bytes).unwrap();
}

fn trust(keys: &[(&SigningKey, &str)]) -> TrustedKeys {
    let text: String = keys
        .iter()
        .map(|(key, name)| key.public_text(name).unwrap())
        .collect();
    TrustedKeys::parse(&text).unwrap()
}

#[test]
fn only_what_a_trusted_key_signed_passes() {
    for encrypted in [false, true] {
        let mut made = Made::new(encrypted);
        let (own, other) = (
            SigningKey::generate().unwrap(),
            SigningKey::generate().unwrap(),
        );
        // Through the text of the files.
        let own = SigningKey::parse(&own.secret_text().unwrap()).unwrap();
        let trusted = trust(&[(&other, "other"), (&own, "own")]);
        let only_other = trust(&[(&other, "other")]);
        made.repo.sign_with(own);
        let snapshot = made.backup();
        assert!(snapshot.signed);
        assert_eq!(made.problems(Some(&trusted)), Vec::<String>::new());
        assert_eq!(made.problems(None), Vec::<String>::new());
        assert_eq!(made.repo.signer(&snapshot, &trusted).unwrap(), "own");
        let problems = made.problems(Some(&only_other));
        assert!(problems[0].contains("not trusted"), "{problems:?}");

        // Someone else replaces the signature.
        let sig = made.object(&snapshot, "snapshot.sig");
        let good = fs::read(&sig).unwrap();
        made.repo.sign_with(other);
        let second = made.backup();
        let theirs = fs::read(made.object(&second, "snapshot.sig")).unwrap();
        put(&sig, &theirs);
        let problems = made.problems(Some(&trusted));
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("does not fit"), "{problems:?}");
        fs::remove_file(&sig).unwrap();
        // This shows without keys as well.
        for trusted in [None, Some(&trusted)] {
            let problems = made.problems(trusted);
            assert!(problems[0].contains("signature is missing"), "{problems:?}");
        }
        put(&sig, &good);
        assert_eq!(made.problems(Some(&trusted)), Vec::<String>::new());

        if !encrypted {
            // A change that is valid otherwise.
            let commit = made.object(&snapshot, "snapshot.json");
            let text = fs::read_to_string(&commit).unwrap();
            let host = format!("\"host\":\"{}\"", snapshot.host);
            assert!(text.contains(&host));
            put(&commit, text.replace(&host, "\"host\":\"evil\"").as_bytes());
            assert_eq!(made.problems(None), Vec::<String>::new());
            let problems = made.problems(Some(&trusted));
            assert!(problems[0].contains("does not fit"), "{problems:?}");
            // Without the word that it was signed.
            let unsigned = text.replace("\"signed\":true", "\"signed\":false");
            put(&commit, unsigned.as_bytes());
            let problems = made.problems(Some(&trusted));
            assert!(problems[0].contains("not signed"), "{problems:?}");
        }
    }
}

#[test]
fn bad_keys_are_refused() {
    for text in ["", "# nothing\n", "untrusted comment: x\n", "nonsense"] {
        assert!(TrustedKeys::parse(text).is_err(), "{text}");
        assert!(SigningKey::parse(text).is_err(), "{text}");
    }
}

/// Linux CI has to have minisign. Elsewhere this passes without a test.
#[test]
fn stock_minisign_verifies_a_signature() {
    let mut made = Made::new(false);
    let key = SigningKey::generate().unwrap();
    let public = made.dir.path().join("host.pub");
    fs::write(&public, key.public_text("host").unwrap()).unwrap();
    made.repo.sign_with(key);
    let snapshot = made.backup();
    let verify = || {
        Command::new("minisign")
            .args(["-V", "-p"])
            .arg(&public)
            .arg("-m")
            .arg(made.object(&snapshot, "snapshot.json"))
            .arg("-x")
            .arg(made.object(&snapshot, "snapshot.sig"))
            .output()
    };
    match verify() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let ci = cfg!(target_os = "linux") && std::env::var_os("CI").is_some();
            assert!(!ci, "there is no minisign");
            eprintln!("skipped: there is no minisign");
        }
        out => {
            let out = out.unwrap();
            assert!(out.status.success(), "{out:?}");
            put(&made.object(&snapshot, "snapshot.json"), b"{}\n");
            assert!(!verify().unwrap().status.success());
        }
    }
}
