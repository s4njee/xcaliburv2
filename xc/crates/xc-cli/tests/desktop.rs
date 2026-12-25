//! `xc desktop` (DD4.1, DD4.2), with stand-ins for the programs of the desktop: they write down
//! what they are asked to show, and answer for the user.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const PASSWORD: &str = "correct horse battery staple 9174 zebra";

struct Desktop {
    dir: tempfile::TempDir,
}

fn program(path: &Path, text: &str) {
    fs::write(path, format!("#!/bin/sh\n{text}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Desktop {
    /// `answers` has a line for each password that is asked for; none left closes the dialog.
    fn new(answers: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["bin", "home", "work", "xdg"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        fs::write(root.join("answers"), answers).unwrap();
        let ask = "echo \"asked: $*\" >> \"$DESK/log\"\n\
                   read -r answer < \"$DESK/answers\" || exit 1\n\
                   sed 1d \"$DESK/answers\" > \"$DESK/rest\"; mv \"$DESK/rest\" \"$DESK/answers\"\n\
                   echo \"$answer\"\n";
        let show = "echo \"shown: $*\" >> \"$DESK/log\"\necho 7\n";
        program(&root.join("bin/zenity"), ask);
        program(&root.join("bin/notify-send"), show);
        program(
            &root.join("bin/osascript"),
            &format!("case \"$*\" in *hidden*)\n{ask};;\n*)\n{show};;\nesac\n"),
        );
        program(
            &root.join("bin/xdg-mime"),
            "if [ \"$1\" = query ]; then cat \"$DESK/xdg/$(basename \"$3\")\" 2>/dev/null; exit 0; fi\n\
             name=$2; shift 2\n\
             for type; do echo \"$name\" > \"$DESK/xdg/$(basename \"$type\")\"; done\n",
        );
        Self { dir }
    }

    fn work(&self) -> std::path::PathBuf {
        self.dir.path().join("work")
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let root = self.dir.path();
        let mut command = Command::new(program);
        command
            .current_dir(self.work())
            .env("DESK", root)
            .env("HOME", root.join("home"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", root.join("bin").display()),
            )
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CURRENT_DESKTOP")
            .stdin(Stdio::null());
        command
    }

    fn xc(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_xc"));
        command.args(args).output().unwrap()
    }

    fn run(&self, chore: &str, files: &[&str]) -> bool {
        let output = self.xc(&[&["desktop", "run", chore, "--"], files].concat());
        output.status.success()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.work()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_menu_compresses_and_extracts_and_replaces_nothing() {
    let desk = Desktop::new("");
    let work = desk.work();
    fs::create_dir(work.join("-My photos")).unwrap();
    fs::write(work.join("-My photos/a"), "a").unwrap();
    for _ in 0..2 {
        assert!(desk.run("compress", &["-My photos"]), "{}", desk.log());
    }
    let archives = ["-My photos 2.tar.zst", "-My photos.tar.zst"];
    assert_eq!(desk.names(), ["-My photos", archives[0], archives[1]]);

    // The folder is there, so this goes into another one.
    assert!(desk.run("extract-here", &[archives[1]]), "{}", desk.log());
    assert_eq!(
        fs::read(work.join("-My photos 2/-My photos/a")).unwrap(),
        b"a"
    );
    fs::remove_dir_all(work.join("-My photos")).unwrap();
    assert!(desk.run("extract-here", &[archives[1]]), "{}", desk.log());
    assert_eq!(fs::read(work.join("-My photos/a")).unwrap(), b"a");
    assert!(desk.run("extract-to-folder", &archives), "{}", desk.log());
    assert!(work.join("-My photos 3/-My photos/a").exists());
    assert!(work.join("-My photos 2 2/-My photos/a").exists());
    let log = desk.log();
    assert!(log.contains("Extracted into -My photos 3"), "{log}");
    assert!(!log.contains("asked"), "{log}");

    // Several files get the name of their folder.
    fs::write(work.join("b"), "b").unwrap();
    assert!(desk.run("compress", &["b", "-My photos"]));
    assert!(work.join("work.tar.zst").exists());

    fs::write(work.join("no.zip"), "not an archive").unwrap();
    assert!(!desk.run("extract-here", &["no.zip"]));
    assert!(desk.log().lines().last().unwrap().contains("no.zip"));
}

#[test]
fn passwords_are_asked_for_in_a_dialog() {
    let answers = format!("abc\nabc\n{PASSWORD}\n{PASSWORD}\nwrong\n{PASSWORD}\n");
    let desk = Desktop::new(&answers);
    let work = desk.work();
    fs::write(work.join("letter"), "dear").unwrap();
    // The first password is too weak.
    assert!(desk.run("encrypt", &["letter"]), "{}", desk.log());
    let log = desk.log();
    assert!(log.contains("easy to guess"), "{log}");
    fs::remove_file(work.join("letter")).unwrap();
    assert!(
        desk.run("extract-here", &["letter.tar.zst.age"]),
        "{}",
        desk.log()
    );
    let log = desk.log();
    assert!(log.contains("That was not the password"), "{log}");
    assert!(!log.contains(PASSWORD) && !log.contains("abc"), "{log}");
    assert_eq!(fs::read(work.join("letter/letter")).unwrap(), b"dear");

    // The dialog is closed.
    fs::remove_dir_all(work.join("letter")).unwrap();
    assert!(!desk.run("extract-here", &["letter.tar.zst.age"]));
    assert_eq!(desk.names(), ["letter.tar.zst.age"]);
}

#[test]
fn menus_are_added_and_taken_away_again() {
    let desk = Desktop::new("");
    let args = [
        "desktop", "install", "--for", "finder", "--for", "dolphin", "--for", "nautilus",
    ];
    for _ in 0..2 {
        let output = desk.xc(&args);
        assert!(output.status.success(), "{output:?}");
    }
    let home = desk.dir.path().join("home");
    let scripts = home.join(".local/share/nautilus/scripts");
    let work = desk.work();
    fs::write(work.join("it's"), "a").unwrap();
    let mut script = desk.command(scripts.join("Compress to .tar.zst (xc)"));
    assert!(script.arg("it's").status().unwrap().success());
    assert!(work.join("it's.tar.zst").exists());

    let menu = home.join(".local/share/kio/servicemenus/xc-extract.desktop");
    let menu = fs::read_to_string(menu).unwrap();
    assert!(menu.contains("application/zip;") && menu.contains("desktop run extract-here -- %F"));

    // One that the user changed for their own is not replaced or removed.
    let own = scripts.join("Extract here (xc)");
    fs::write(&own, "#!/bin/sh\nmine\n").unwrap();
    let output = desk.xc(&args);
    assert!(!output.status.success(), "{output:?}");
    assert!(desk.xc(&["desktop", "remove"]).status.success());
    let left: Vec<_> = fs::read_dir(&scripts).unwrap().collect();
    assert_eq!(left.len(), 1);
    assert_eq!(fs::read(&own).unwrap(), b"#!/bin/sh\nmine\n");
    let services = fs::read_dir(home.join("Library/Services")).unwrap();
    assert_eq!(services.count(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn finder_can_run_the_quick_actions() {
    let desk = Desktop::new("");
    assert!(desk.xc(&["desktop", "install"]).status.success());
    let services = desk.dir.path().join("home/Library/Services");
    for service in fs::read_dir(&services).unwrap() {
        for file in ["Info.plist", "document.wflow"] {
            let path = service.as_ref().unwrap().path().join("Contents").join(file);
            let output = Command::new("plutil")
                .arg("-lint")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn xc_opens_archives_until_it_is_removed() {
    let desk = Desktop::new("");
    let zip = desk.dir.path().join("xdg/zip");
    fs::write(&zip, "org.kde.ark.desktop\n").unwrap();
    for _ in 0..2 {
        let output = desk.xc(&["desktop", "install", "--open-archives"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(&zip).unwrap(), "xc-open.desktop\n");
    }
    let output = desk.xc(&["desktop", "remove"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("restored org.kde.ark.desktop for application/zip"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(&zip).unwrap(), "org.kde.ark.desktop\n");
}
