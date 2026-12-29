//! SFTP folders on Windows (WIN-N06): connect to a real `sshd` on Linux, use the drive as other
//! programs do, disconnect, and be killed.
//!
//! `XXPLORER_TEST_SFTP` is `ADDRESS;HOME;COMMAND`: the folder's `sftp://` address, a home folder
//! here whose `.ssh` has a key that signs in, and what runs a line of shell on the server as root.
//! WinFsp has to be installed.

#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use xx_sys::mounts::{VolumeKind, current_volumes};
use xx_sys::network::{Server, sftp};

struct Far {
    address: String,
    home: PathBuf,
    command: Vec<String>,
    /// The folder there.
    folder: String,
}

impl Far {
    fn new() -> Self {
        let given = std::env::var("XXPLORER_TEST_SFTP").expect("XXPLORER_TEST_SFTP");
        let mut parts = given.split(';').map(str::to_owned);
        let mut next = || parts.next().expect("ADDRESS;HOME;COMMAND");
        let (address, home, command) = (next(), next(), next());
        let folder = url::Url::parse(&address).unwrap().path().to_owned();
        Self {
            address,
            home: home.into(),
            command: command.split(' ').map(str::to_owned).collect(),
            folder,
        }
    }

    /// Run a line of shell in the folder there, and what it prints.
    fn run(&self, line: &str) -> String {
        let output = Command::new(&self.command[0])
            .args(&self.command[1..])
            .arg(format!("cd {} && {line}", self.folder))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{line}: {said} {errors}");
        said
    }

    fn connect(&self) -> sftp::Mount {
        let server = Server::parse(&self.address).unwrap();
        let mut accepted = None;
        loop {
            let directories = sftp::Directories {
                home: self.home.clone(),
                data: self.home.join("data"),
                runtime: self.home.join("mounts"),
            };
            match sftp::connect(&server, directories, None, accepted.take()).unwrap() {
                sftp::Outcome::Mounted(mount, _) => return mount,
                sftp::Outcome::ReviewHost(key) => accepted = Some(key),
                sftp::Outcome::Authentication(_) => panic!("the test's key was refused"),
            }
        }
    }

    /// An empty folder of its own for a test: here, and its name there.
    fn fresh(&self, mount: &sftp::Mount, name: &str) -> PathBuf {
        self.run(&format!(
            "rm -rf {name} && install -d -o xxsftp -g xxsftp {name}"
        ));
        mount.path().join(name)
    }
}

fn wait(what: &str, condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = (fs::read_dir(folder).unwrap())
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn cmd(line: &str) -> (bool, String) {
    use std::os::windows::process::CommandExt;
    let output = (Command::new("cmd.exe")
        .raw_arg(format!("/d /c {line}"))
        .output())
    .unwrap();
    let said = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&said).into_owned(),
    )
}

#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn a_server_opens_as_a_drive_and_leaves_nothing_behind() {
    let far = Far::new();
    let mount = far.connect();
    let root = mount.path().to_owned();
    println!("{}", root.display());
    let volumes = current_volumes();
    let ours = |volume: &&xx_sys::mounts::Volume| volume.mount_point.as_ref() == Some(&root);
    let volume = volumes.iter().find(ours).expect("the drive is listed");
    assert_eq!(volume.kind, VolumeKind::Network);
    assert_eq!(volume.fs_type, "SFTP");
    assert!(!volume.can_unmount && !volume.can_eject);
    let host = Server::parse(&far.address).unwrap().title();
    assert!(volume.label.starts_with(&host), "{}", volume.label);
    let (total, free) = xx_sys::share_info::space(&root).unwrap();
    assert!(total >= free && free > 0);

    let at = far.fresh(&mount, "basic");
    far.run("printf 'from the server' > basic/há.txt");
    wait("a file made there shows here", || {
        at.join("há.txt").exists()
    });
    assert_eq!(
        fs::read_to_string(at.join("há.txt")).unwrap(),
        "from the server"
    );
    // Another program than the one that serves the folder.
    let shown = at.display();
    let (copied, said) = cmd(&format!(r#"copy "{shown}\há.txt" "{shown}\copy.txt""#));
    assert!(copied, "{said}");
    fs::create_dir(at.join("folder")).unwrap();
    fs::rename(at.join("copy.txt"), at.join(r"folder\moved.txt")).unwrap();
    assert_eq!(far.run("cat basic/folder/moved.txt"), "from the server");
    fs::remove_file(at.join("há.txt")).unwrap();
    assert_eq!(far.run("ls basic"), "folder");
    let error = fs::remove_dir(at.join("folder")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::DirectoryNotEmpty);
    fs::remove_dir_all(at.join("folder")).unwrap();
    assert_eq!(names(&at), Vec::<String>::new());
    assert_eq!(
        fs::read(at.join("nothing")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs::read(at.join(r"no\thing")).unwrap_err().raw_os_error(),
        Some(3)
    );

    mount.disconnect().unwrap();
    assert!(!root.exists());
    assert!(!current_volumes().iter().any(|volume| ours(&volume)));
}

#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn names_that_windows_cannot_have() {
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "names");
    far.run(r#"cd names && for n in 'a:b' 'A?' 'ends.' 'ends ' 'Case' 'case' $'bad\xff'; do printf '%s' "$n" > "$n"; done"#);
    let mut seen = 0;
    for entry in fs::read_dir(&at).unwrap() {
        let entry = entry.unwrap();
        // Each opens by the name it is listed under, and is the file that has it there.
        let content = fs::read(entry.path()).unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        println!("{name:?} {content:?}");
        assert!(!name.contains([':', '?']));
        seen += 1;
    }
    assert_eq!(seen, 7);
    assert_eq!(fs::read(at.join("Case")).unwrap(), b"Case");
    assert_eq!(fs::read(at.join("case")).unwrap(), b"case");
    let odd = (fs::read_dir(&at)
        .unwrap()
        .map(|entry| entry.unwrap().path()))
    .find(|path| fs::read(path).unwrap() == b"a:b")
    .unwrap();
    fs::copy(&odd, at.join("kept")).unwrap();
    fs::remove_file(&odd).unwrap();
    assert_eq!(
        far.run("cd names && ls -d a:b kept 2>/dev/null; true"),
        "kept"
    );
}

#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn files_are_read_and_written_at_any_place() {
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "places");
    let data: Vec<u8> = (0..3_000_001_u32).map(|i| (i * 31 % 251) as u8).collect();
    let file = (OpenOptions::new().read(true).write(true).create_new(true))
        .open(at.join("a"))
        .unwrap();
    (&file).write_all(&data).unwrap();
    file.sync_all().unwrap();
    assert_eq!(far.run("stat -c %s places/a"), "3000001");
    file.seek_write(b"middle", 1_500_000).unwrap();
    file.seek_write(b"end", 3_000_001).unwrap();
    let mut back = [0; 6];
    file.seek_read(&mut back, 1_500_000).unwrap();
    assert_eq!(&back, b"middle");
    file.set_len(1_500_003).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 1_500_003);
    drop(file);
    let mut expected = data[..1_500_003].to_vec();
    expected[1_500_000..].copy_from_slice(b"mid");
    assert!(fs::read(at.join("a")).unwrap() == expected);

    let mut log = OpenOptions::new().append(true).open(at.join("a")).unwrap();
    log.write_all(b"dle").unwrap();
    drop(log);
    let mut file = File::open(at.join("a")).unwrap();
    file.seek(SeekFrom::End(-6)).unwrap();
    let mut end = String::new();
    file.read_to_string(&mut end).unwrap();
    assert_eq!(end, "middle");
    // Emptied and written again.
    fs::write(at.join("a"), "new").unwrap();
    assert_eq!(far.run("cat places/a"), "new");
    let error = (OpenOptions::new().write(true).create_new(true)).open(at.join("a"));
    assert_eq!(error.unwrap_err().kind(), ErrorKind::AlreadyExists);

    // Eight programs' worth of files at once.
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (at, data) = (&at, &data);
            scope.spawn(move || {
                for m in 0..10 {
                    let path = at.join(format!("{n}-{m}"));
                    fs::write(&path, &data[..100_000 + n * 1000 + m]).unwrap();
                    assert!(fs::read(&path).unwrap() == data[..100_000 + n * 1000 + m]);
                }
            });
        }
    });
    assert_eq!(names(&at).len(), 81);
}

#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn dates_modes_links_and_large_folders() {
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "kinds");
    fs::write(at.join("dated"), "x").unwrap();
    let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_400_000_000);
    (OpenOptions::new()
        .write(true)
        .open(at.join("dated"))
        .unwrap())
    .set_modified(then)
    .unwrap();
    assert_eq!(far.run("stat -c %Y kinds/dated"), "1400000000");
    assert_eq!(
        fs::metadata(at.join("dated")).unwrap().modified().unwrap(),
        then
    );

    let mut mode = fs::metadata(at.join("dated")).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(at.join("dated"), mode.clone()).unwrap();
    assert_eq!(far.run("stat -c %a kinds/dated | cut -c1"), "4");
    let refused = OpenOptions::new().write(true).open(at.join("dated"));
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::PermissionDenied);
    #[expect(clippy::permissions_set_readonly_false, reason = "this is Windows")]
    mode.set_readonly(false);
    fs::set_permissions(at.join("dated"), mode).unwrap();
    fs::remove_file(at.join("dated")).unwrap();

    // Windows hides names with a dot nowhere else, but people don't expect to see them.
    far.run("cd kinds && touch .hidden && mkdir real && echo in > real/file && ln -s real/file one && ln -s real two && ln -s nowhere three && ln -s /etc/hostname out");
    let hidden = fs::metadata(at.join(".hidden")).unwrap().file_attributes();
    assert_eq!(hidden & 2, 2);
    let one = fs::symlink_metadata(at.join("one")).unwrap();
    assert!(one.file_type().is_symlink());
    assert_eq!(
        fs::read_link(at.join("one")).unwrap(),
        Path::new(r"real\file")
    );
    assert_eq!(fs::read(at.join("one")).unwrap(), b"in\n");
    assert_eq!(names(&at.join("two")), ["file"]);
    assert!(fs::symlink_metadata(at.join("three")).is_ok());
    assert!(fs::metadata(at.join("three")).is_err());
    // Nothing leads out of the folder that was opened.
    let out = fs::read(at.join("out")).unwrap_err();
    assert_eq!(out.kind(), ErrorKind::PermissionDenied);
    // The link goes, and not what it points at.
    fs::remove_file(at.join("one")).unwrap();
    fs::remove_dir(at.join("two")).unwrap();
    assert_eq!(
        far.run("ls kinds/real; ls -d kinds/one kinds/two 2>/dev/null; true"),
        "file"
    );

    far.run("mkdir kinds/many && cd kinds/many && seq -f 'file number %05g' 5000 | xargs -d '\\n' touch");
    let started = Instant::now();
    assert_eq!(names(&at.join("many")).len(), 5000);
    println!("5000 names in {:?}", started.elapsed());
}

/// What another program has open is not taken from it.
#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn an_open_file_stays() {
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "open");
    fs::write(at.join("held"), "x").unwrap();
    let held = (OpenOptions::new().read(true).share_mode(0))
        .open(at.join("held"))
        .unwrap();
    assert_eq!(
        fs::remove_file(at.join("held")).unwrap_err().raw_os_error(),
        Some(32)
    );
    assert_eq!(
        fs::read(at.join("held")).unwrap_err().raw_os_error(),
        Some(32)
    );
    drop(held);
    fs::write(at.join("other"), "new").unwrap();
    fs::rename(at.join("other"), at.join("held")).unwrap();
    assert_eq!(far.run("cat open/held; ls open"), "newheld");
}

/// Two at once, and one whose xxplorer is killed. Runs itself as that one.
#[test]
#[ignore = "needs a server; the Windows checks run it"]
fn a_killed_xxplorer_leaves_no_drive() {
    const KILLED: &str = "XXPLORER_TEST_SFTP_KILLED";
    let far = Far::new();
    if let Some(ready) = std::env::var_os(KILLED) {
        let mount = far.connect();
        fs::write(ready, mount.path().to_str().unwrap()).unwrap();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let mine = far.connect();
    let folder = tempfile::tempdir().unwrap();
    let ready = folder.path().join("ready");
    let mut other = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_killed_xxplorer_leaves_no_drive", "--ignored"])
        .env(KILLED, &ready)
        .spawn()
        .unwrap();
    wait("the other one connects", || {
        fs::read(&ready).is_ok_and(|text| !text.is_empty())
    });
    let theirs = PathBuf::from(fs::read_to_string(&ready).unwrap());
    assert_ne!(theirs, mine.path());
    fs::read_dir(&theirs).unwrap();
    other.kill().unwrap();
    other.wait().unwrap();
    wait("its drive goes", || !theirs.exists());
    fs::read_dir(mine.path()).unwrap();
}

/// A server that has gone gives errors, and soon.
#[test]
#[ignore = "needs a server, and ends its connections; the Windows checks run it"]
fn a_lost_connection_is_an_error() {
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "lost");
    fs::write(at.join("before"), "x").unwrap();
    let mut open = (OpenOptions::new().append(true))
        .open(at.join("before"))
        .unwrap();
    far.run("pkill -KILL -u xxsftp; true");
    let started = Instant::now();
    let write = open.write_all(b"more").and_then(|()| open.sync_all());
    println!("{write:?} after {:?}", started.elapsed());
    assert!(write.is_err());
    let list = fs::read_dir(&at).map(|entries| entries.count());
    println!("{list:?}");
    assert!(list.is_err());
    assert!(started.elapsed() < Duration::from_secs(30));
    drop(open);
    // It goes all the same, and a new one works.
    mount.disconnect().unwrap();
    let mount = far.connect();
    assert_eq!(fs::read(mount.path().join(r"lost\before")).unwrap(), b"x");
}

/// Keeps a drive while another program, `XXPLORER_TEST_SFTP_RUN`, tries it. `XXDRIVE` tells that
/// one where it is.
#[test]
#[ignore = "runs other tests on the drive; the Windows checks run it"]
fn others_use_the_drive() {
    let far = Far::new();
    let mount = far.connect();
    let run = std::env::var("XXPLORER_TEST_SFTP_RUN").expect("XXPLORER_TEST_SFTP_RUN");
    let status = Command::new("pwsh")
        .args(["-NoProfile", "-File", &run])
        .env("XXDRIVE", mount.path())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "measures how fast a large file is read and written"]
fn throughput() {
    const MIB: usize = 1 << 20;
    let far = Far::new();
    let mount = far.connect();
    let at = far.fresh(&mount, "speed");
    let data: Vec<u8> = (0..256 * MIB).map(|i| (i * 31 % 251) as u8).collect();
    let rate = |started: Instant| 256.0 / started.elapsed().as_secs_f64();
    let started = Instant::now();
    fs::write(at.join("a"), &data).unwrap();
    println!("written {:.0} MiB/s", rate(started));
    let started = Instant::now();
    assert!(fs::read(at.join("a")).unwrap() == data);
    println!("read {:.0} MiB/s", rate(started));
}

/// Run before WinFsp is installed. No server is asked for anything.
#[test]
#[ignore = "needs a computer without WinFsp; the Windows checks run it"]
fn without_winfsp_it_says_what_to_install() {
    let home = tempfile::tempdir().unwrap();
    let directories = sftp::Directories {
        home: home.path().to_owned(),
        data: home.path().join("data"),
        runtime: home.path().join("mounts"),
    };
    let server = Server::parse("sftp://me@xx-nobody.invalid/").unwrap();
    let error = match sftp::connect(&server, directories, None, None) {
        Ok(_) => panic!("connected to nothing"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("winfsp.dev"), "{error}");
}
