//! PQ3.7: keys on hardware, through age plugins. `fixtures/plugin/age-plugin-xctest` stands in for one.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const STRONG: &str = "mV7qLw2ZtR9xKc4B";
const RECIPIENT: &str = "age1xctest1dahx2p7xve0";
const IDENTITY: &str = "AGE-PLUGIN-XCTEST-1DAHX2LNAS9R";
const OTHER_RECIPIENT: &str = "age1xctest1w3mk76efgl5";

struct Home {
    dir: tempfile::TempDir,
    /// The device that is plugged in.
    device: &'static str,
    plugins: bool,
    pin: &'static str,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/note.txt"), "the contents\n").unwrap();
        fs::write(root.join("strong"), STRONG).unwrap();
        let file = format!("# made by the plugin\n# recipient: {RECIPIENT}\n{IDENTITY}\n");
        fs::write(root.join("device.txt"), file).unwrap();
        Self {
            dir,
            device: "one",
            plugins: true,
            pin: "",
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn key_file(&self, name: &str) -> PathBuf {
        self.path("data/xcalibur/xc/keys").join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let root = self.dir.path();
        let plugins = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/plugin");
        let system = "/usr/bin:/bin";
        let mut command = Command::new(XC);
        command
            .current_dir(root)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XCTEST_LOG", root.join("log"))
            .env("XCTEST_DEVICE", self.device)
            .env("XCTEST_PIN", self.pin)
            .env(
                "PATH",
                if self.plugins {
                    format!("{plugins}:{system}")
                } else {
                    system.to_owned()
                },
            )
            .args(args)
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    #[track_caller]
    fn ok(&self, args: &[&str]) -> (String, String) {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    #[track_caller]
    fn fails(&self, args: &[&str], words: &str) -> String {
        let output = self.run(args);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{args:?} should fail");
        assert!(stderr.contains(words), "{args:?}: {stderr}");
        assert!(!stderr.contains('\x1b'), "{stderr:?}");
        stderr
    }

    fn starts(&self) -> usize {
        fs::read_to_string(self.path("log")).map_or(0, |log| log.lines().count())
    }
}

fn plain(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.contains("AGE-SECRET-KEY-"))
}

#[test]
fn hardware_protects_a_post_quantum_key() {
    let mut home = Home::new();
    let (made, says) = home.ok(&["key", "new", "laptop", "--plugin", "device.txt"]);
    assert!(made.starts_with("laptop  xc:"));
    // It was tried before the key was stored.
    assert!(says.contains("xctest: touch the device"), "{says}");
    let private = home.key_file("encryption/laptop.key");
    let beside = home.key_file("encryption/laptop.plugin");
    assert!(!plain(&private));
    assert!(fs::read_to_string(&beside).unwrap().contains(IDENTITY));
    for file in [&private, &beside] {
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let (list, _) = home.ok(&["key", "list"]);
    assert!(
        list.contains("protected by age-plugin-xctest") && !list.contains("X25519"),
        "{list}"
    );
    let (list, _) = home.ok(&["key", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(
        (&list[0]["plugin"], &list[0]["protected"]),
        (&"xctest".into(), &true.into())
    );
    assert_eq!(list[0]["post_quantum"], true);

    // Making an archive needs no hardware, and the archive is post-quantum.
    let before = home.starts();
    let (_, says) = home.ok(&["create", "a.tar.zst.age", "src", "-r", "laptop"]);
    assert_eq!((says.as_str(), home.starts()), ("", before));
    let (info, _) = home.ok(&["info", "a.tar.zst.age"]);
    assert!(info.contains("post-quantum"), "{info}");
    // Opening one asks once.
    let before = home.starts();
    let (text, says) = home.ok(&["cat", "a.tar.zst.age", "src/note.txt"]);
    assert_eq!(text, "the contents\n");
    assert_eq!(
        (says.matches("touch").count(), home.starts()),
        (1, before + 1)
    );
    home.ok(&["extract", "a.tar.zst.age", "-C", "out", "--no-input"]);
    assert_eq!(
        fs::read(home.path("out/src/note.txt")).unwrap(),
        b"the contents\n"
    );
    let piped = home
        .command(&["list", "-"])
        .stdin(fs::File::open(home.path("a.tar.zst.age")).unwrap())
        .output()
        .unwrap();
    assert!(piped.status.success(), "{piped:?}");

    // A key that needs nobody is tried first.
    home.ok(&["key", "new", "zzz"]);
    home.ok(&[
        "create",
        "b.tar.zst.age",
        "src",
        "-r",
        "laptop",
        "-r",
        "zzz",
    ]);
    let before = home.starts();
    home.ok(&["test", "b.tar.zst.age"]);
    assert_eq!(home.starts(), before);

    home.device = "two";
    home.fails(&["test", "a.tar.zst.age"], "device not here");
    home.plugins = false;
    home.fails(
        &["test", "a.tar.zst.age"],
        "needs the program age-plugin-xctest",
    );
    home.ok(&["key", "list"]);
    home.ok(&["test", "b.tar.zst.age"]);
}

#[test]
fn a_key_that_is_there_moves_to_hardware() {
    for (sign, folder) in [(false, "encryption"), (true, "signing")] {
        let mut home = Home::new();
        let kind = |args: &[&'static str]| {
            let mut args = args.to_vec();
            args.extend(sign.then_some("--sign"));
            args
        };
        let private = home.key_file(&format!("{folder}/desk.key"));
        home.ok(&kind(&[
            "key",
            "new",
            "desk",
            "--protect",
            "--password-file",
            "strong",
        ]));
        let before = fs::read(&private).unwrap();
        let protect = kind(&["key", "protect", "desk", "--plugin", "device.txt"]);
        // Nothing changes when it can't work.
        home.device = "two";
        let with_password = [&protect[..], &["--password-file", "strong"]].concat();
        home.fails(&with_password, "device not here");
        assert_eq!(fs::read(&private).unwrap(), before);
        assert!(!home.key_file(&format!("{folder}/desk.plugin")).exists());

        home.device = "one";
        // What an earlier try left behind is no obstacle.
        fs::write(home.key_file(&format!("{folder}/desk.plugin")), "old").unwrap();
        let (said, _) = home.ok(&with_password);
        assert!(said.contains("protected by age-plugin-xctest"), "{said}");
        home.fails(&protect, "already");
        home.fails(
            &kind(&["key", "protect", "desk", "--keyring"]),
            "no passphrase",
        );
        // It can still be printed, and comes back without the hardware.
        let (paper, _) = home.ok(&kind(&["key", "export", "desk", "--paper"]));
        fs::write(home.path("paper"), paper).unwrap();
        home.ok(&kind(&[
            "key", "import", "--paper", "--input", "paper", "again",
        ]));
        let public = |name| home.ok(&kind(&["key", "show", name])).0;
        if !sign {
            assert_eq!(public("desk"), public("again"));
        }
        home.ok(&kind(&[
            "key",
            "import",
            "--paper",
            "--input",
            "paper",
            "third",
            "--plugin",
            "device.txt",
        ]));
        home.fails(
            &["key", "new", "x", "--plugin", "strong"],
            "not an identity file",
        );
        home.fails(
            &["key", "new", "x", "--plugin", "device.txt", "--protect"],
            "cannot be used",
        );
        assert!(!home.key_file(&format!("{folder}/x.key")).exists());
    }
}

#[test]
fn an_archive_goes_to_hardware_itself_only_on_request() {
    let mut home = Home::new();
    let create = ["create", "a.tar.zst.age", "src", "-r", RECIPIENT];
    let said = home.fails(&create, "future quantum");
    assert!(
        said.contains("--classic-ok") && said.contains("--plugin"),
        "{said}"
    );
    assert!(!home.path("a.tar.zst.age").exists());
    let accept = [&create[..], &["--classic-ok"]].concat();
    assert_eq!(home.ok(&accept).1, "");
    let (info, _) = home.ok(&["info", "a.tar.zst.age"]);
    assert!(info.contains("not safe against"), "{info}");
    let open = [
        "cat",
        "a.tar.zst.age",
        "src/note.txt",
        "--identity",
        "device.txt",
    ];
    assert_eq!(home.ok(&open).0, "the contents\n");
    let piped = home
        .command(&["list", "-", "--identity", "device.txt"])
        .stdin(fs::File::open(home.path("a.tar.zst.age")).unwrap())
        .output()
        .unwrap();
    assert!(piped.status.success(), "{piped:?}");
    home.ok(&[
        "extract",
        "a.tar.zst.age",
        "-C",
        "out",
        "--identity",
        "device.txt",
    ]);

    // Under a name.
    home.fails(
        &[
            "key",
            "add-recipient",
            "both",
            RECIPIENT,
            OTHER_RECIPIENT,
            "--fingerprint",
            "xc:0",
        ],
        "fingerprint",
    );
    home.ok(&["key", "add-recipient", "both", RECIPIENT, OTHER_RECIPIENT]);
    let (list, _) = home.ok(&["key", "list"]);
    assert!(list.contains("2 keys  age-plugin-xctest"), "{list}");
    home.fails(
        &["create", "b.tar.zst.age", "src", "-r", "both"],
        "--classic-ok",
    );
    home.ok(&[
        "create",
        "b.tar.zst.age",
        "src",
        "-r",
        "both",
        "--classic-ok",
    ]);
    home.device = "two";
    home.fails(
        &["test", "b.tar.zst.age", "--identity", "device.txt"],
        "device not here",
    );
    home.device = "one";
    home.ok(&["test", "b.tar.zst.age", "--identity", "device.txt"]);

    // Not with a post-quantum key.
    home.ok(&["key", "new", "laptop"]);
    home.fails(
        &[
            "create",
            "c.tar.zst.age",
            "src",
            "-r",
            "laptop",
            "-r",
            RECIPIENT,
            "--classic-ok",
        ],
        "can't share an archive",
    );
    // The setting has the last word.
    let mut accept = accept;
    accept[1] = "d.tar.zst.age";
    let refused = home
        .command(&accept)
        .env("XC_ENCRYPT_REQUIRE_PQ", "true")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("require-pq"),
        "{refused:?}"
    );

    home.plugins = false;
    let missing = home.fails(&accept, "age-plugin-xctest");
    assert!(missing.contains("PATH"), "{missing}");
}

#[test]
fn a_pin_that_nobody_can_give_is_an_error() {
    let mut home = Home::new();
    home.ok(&["key", "new", "laptop", "--plugin", "device.txt"]);
    home.ok(&["create", "a.tar.zst.age", "src", "-r", "laptop"]);
    home.pin = "MTIzNA";
    home.fails(&["test", "a.tar.zst.age"], "wrong PIN");
}
