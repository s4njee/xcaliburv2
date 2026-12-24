//! SFTP folders on the Mac (MAC-N5) against this Mac's own `sshd`, run by the test as an ordinary
//! account on a loopback port with keys made for it: connect, use the folder, disconnect, and
//! clean up after an xxplorer that was killed.
//!
//! macOS may refuse to let the session that runs the tests read network volumes. Then the mounts
//! are still checked, and the test says that it couldn't check the files.

#![cfg(target_os = "macos")]

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use xx_sys::network::xs::{self, copy};
use xx_sys::network::{Server, sftp};

const KILLED: &str = "XXPLORER_TEST_SFTP_KILLED";
const MIB: usize = 1 << 20;

/// `sshd`, its keys, the account's home folder as the client sees it, and the folder to open.
struct Sshd {
    root: tempfile::TempDir,
    process: Child,
    port: u16,
}

impl Sshd {
    fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        fs::create_dir_all(at("home/.ssh")).unwrap();
        fs::create_dir(at("files")).unwrap();
        for key in ["host", "home/.ssh/id_ed25519"] {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(at(key))
                .status()
                .unwrap();
            assert!(made.success());
        }
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
            .port();
        let config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
             PidFile none\nStrictModes no\nMaxAuthTries 100\nUsePAM no\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             Subsystem sftp /usr/libexec/sftp-server\n",
            at("host").display(),
            at("home/.ssh/id_ed25519.pub").display(),
        );
        fs::write(at("config"), config).unwrap();
        // It needs its full path, to run itself again for each connection.
        let process = Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(at("config"))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait(|| TcpStream::connect(("127.0.0.1", port)).is_ok());
        Self {
            root,
            process,
            port,
        }
    }

    fn files(&self) -> PathBuf {
        self.root.path().join("files")
    }

    fn mounts(&self) -> PathBuf {
        self.root.path().join("mounts")
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn wait(condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(20), "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Connect to the test's `sshd`, whose files are in `root`.
fn connect(root: &Path, port: u16) -> sftp::Mount {
    connect_with_probe(root, port).0
}

fn connect_with_probe(root: &Path, port: u16) -> (sftp::Mount, xs::Probe) {
    let user = account();
    let address = format!(
        "sftp://{user}@127.0.0.1:{port}{}",
        root.join("files").display()
    );
    let server = Server::parse(&address).unwrap();
    let mut accepted = None;
    loop {
        let directories = sftp::Directories {
            home: root.join("home"),
            data: root.join("data"),
            runtime: root.join("mounts"),
        };
        match sftp::connect(&server, directories, None, accepted.take()).unwrap() {
            sftp::Outcome::Mounted(mount, probe) => return (mount, probe),
            sftp::Outcome::ReviewHost(key) => accepted = Some(key),
            sftp::Outcome::Authentication(_) => panic!("the test's key was refused"),
        }
    }
}

fn account() -> String {
    let output = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn mounted(path: &Path) -> bool {
    let table = xx_core::fs::system_mounts().unwrap();
    table.iter().any(|mount| mount.path == path)
}

/// macOS lets this session read network volumes.
fn readable(mount: &Path) -> bool {
    match fs::read_dir(mount) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            println!("macOS doesn't let this session read network volumes: files not checked");
            false
        }
        listing => listing.map(|_| true).unwrap(),
    }
}

#[test]
fn a_server_opens_as_a_folder_and_leaves_nothing_behind() {
    let sshd = Sshd::start();
    fs::write(sshd.files().join("há.txt"), "from the server").unwrap();
    let mount = connect(sshd.root.path(), sshd.port);
    let path = mount.path().to_owned();
    assert!(mounted(&path));
    if readable(&path) {
        assert_eq!(
            fs::read_to_string(path.join("há.txt")).unwrap(),
            "from the server"
        );
        // Another program than the one that serves the folder.
        let copied = Command::new("cp")
            .arg(path.join("há.txt"))
            .arg(path.join("copy"))
            .status()
            .unwrap();
        assert!(copied.success());
        fs::create_dir(path.join("folder")).unwrap();
        fs::rename(path.join("copy"), path.join("folder/moved")).unwrap();
        assert_eq!(
            fs::read_to_string(sshd.files().join("folder/moved")).unwrap(),
            "from the server"
        );
        fs::remove_file(path.join("há.txt")).unwrap();
        assert!(!sshd.files().join("há.txt").exists());
    }
    mount.disconnect().unwrap();
    assert!(!mounted(&path));
    assert!(!path.exists());
}

/// Runs itself as the xxplorer that is killed.
#[test]
fn only_a_killed_xxplorers_mount_is_cleaned_up() {
    if let Some(root) = std::env::var_os(KILLED) {
        let (root, port) = (PathBuf::from(root), std::env::var("PORT").unwrap());
        let _mount = connect(&root, port.parse().unwrap());
        fs::write(root.join("ready"), "").unwrap();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let sshd = Sshd::start();
    let mut other = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "only_a_killed_xxplorers_mount_is_cleaned_up"])
        .env(KILLED, sshd.root.path())
        .env("PORT", sshd.port.to_string())
        .spawn()
        .unwrap();
    let ready = sshd.root.path().join("ready");
    wait(|| ready.exists());
    let folder = fs::read_dir(sshd.mounts()).unwrap().next().unwrap();
    let path = folder.unwrap().path().canonicalize().unwrap();
    assert!(mounted(&path));

    // It still runs: connecting here leaves its mount alone.
    let mine = connect(sshd.root.path(), sshd.port);
    assert!(mounted(&path), "another xxplorer's mount was taken away");
    other.kill().unwrap();
    other.wait().unwrap();
    let started = Instant::now();
    sftp::sweep(&sshd.mounts());
    println!("cleaned up in {:?}", started.elapsed());
    assert!(!mounted(&path));
    assert!(!path.exists());
    assert!(mounted(mine.path()), "this one's own mount stays");
}

/// Copies onto and off an SFTP folder run through xs where both sides have it. Runs itself with
/// an `ssh` that has the test's key: the system's looks in the account's real home folder.
#[test]
fn copies_run_through_xs_when_the_server_has_it() {
    use std::os::unix::fs::PermissionsExt;

    const CHILD: &str = "XXPLORER_TEST_SFTP_XS";
    let Some(program) = copy::program() else {
        println!("skipped: no xs here (set XXPLORER_XS_RS)");
        return;
    };
    if let Some(root) = std::env::var_os(CHILD) {
        let port = std::env::var("PORT").unwrap().parse().unwrap();
        return copy_through_xs(&PathBuf::from(root), port, &program);
    }
    let sshd = Sshd::start();
    let ssh = sshd.root.path().join("ssh");
    let key = sshd.root.path().join("home/.ssh/id_ed25519");
    let script = format!(
        "#!/bin/sh\nexec /usr/bin/ssh -i '{}' -o IdentitiesOnly=yes -o ControlPath=none \"$@\"\n",
        key.display()
    );
    fs::write(&ssh, script).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    let run = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "copies_run_through_xs_when_the_server_has_it"])
        .arg("--nocapture")
        .env(CHILD, sshd.root.path())
        .env("PORT", sshd.port.to_string())
        .env("XCAL_SSH", &ssh)
        .env("XSYNC_REMOTE_PATH", &program)
        .status()
        .unwrap();
    assert!(run.success());
}

fn copy_through_xs(root: &Path, port: u16, program: &Path) {
    let files = root.join("files");
    fs::create_dir(files.join("album")).unwrap();
    fs::write(files.join("album/a b.txt"), "pulled").unwrap();
    let here = root.join("here");
    fs::create_dir(&here).unwrap();
    fs::write(here.join("new.txt"), "pushed").unwrap();

    let (mount, probe) = connect_with_probe(root, port);
    let at = mount.path().to_owned();
    assert!(
        copy::plan(&[at.join("album")], &here).is_none(),
        "SFTP until xs has answered"
    );
    assert!(
        probe.run(),
        "xs signs in with the key and the accepted host key"
    );
    let remote = xs::remote_of(&at).unwrap();
    assert!(!remote.read_only);
    let run = |plan: &copy::Plan| copy::run(plan, program, &|| false, &mut |_| {});

    let pull = copy::plan(&[at.join("album")], &here).unwrap().unwrap();
    run(&pull).unwrap().unwrap();
    assert_eq!(fs::read(here.join("album/a b.txt")).unwrap(), b"pulled");
    // SFTP asks about a name that is taken, and copies within the server.
    if readable(&at) {
        assert!(copy::plan(&[at.join("album")], &here).is_none());
        // The mount has looked for the name, and still sees it arrive.
        assert!(!at.join("new.txt").exists());
    }
    assert!(copy::plan(&[at.join("album")], &at.join("elsewhere")).is_none());

    let push = copy::plan(&[here.join("new.txt")], &at).unwrap().unwrap();
    run(&push).unwrap().unwrap();
    assert_eq!(fs::read(files.join("new.txt")).unwrap(), b"pushed");
    if readable(&at) {
        assert_eq!(fs::read(at.join("new.txt")).unwrap(), b"pushed");
    }

    // xs fails before anything arrives: SFTP can take over, and does from then on.
    fs::write(here.join("later.txt"), "x").unwrap();
    let push = copy::plan(&[here.join("later.txt")], &at).unwrap().unwrap();
    assert!(copy::run(&push, Path::new("/usr/bin/false"), &|| false, &mut |_| {}).is_err());
    assert!(push.leave_to_engine());
    assert!(copy::plan(&[here.join("later.txt")], &at).is_none());
    mount.disconnect().unwrap();

    let (mount, probe) = connect_with_probe(root, port);
    let at = mount.path().to_owned();
    assert!(probe.run());
    mount.disconnect().unwrap();
    assert!(xs::remote_of(&at).is_none(), "a gone mount is forgotten");
}

#[test]
#[ignore = "measures how fast a large file is read and written"]
fn throughput() {
    let sshd = Sshd::start();
    let data: Vec<u8> = (0..256 * MIB).map(|i| (i * 31 % 251) as u8).collect();
    fs::write(sshd.files().join("read"), &data).unwrap();
    let mount = connect(sshd.root.path(), sshd.port);
    if !readable(mount.path()) {
        return;
    }
    let rate = |started: Instant| 256.0 / started.elapsed().as_secs_f64();
    let started = Instant::now();
    let mut read = Vec::new();
    let mut file = fs::File::open(mount.path().join("read")).unwrap();
    file.read_to_end(&mut read).unwrap();
    println!("read {:.0} MiB/s", rate(started));
    assert!(read == data);
    let started = Instant::now();
    let mut file = fs::File::create(mount.path().join("written")).unwrap();
    file.write_all(&data).unwrap();
    file.sync_all().unwrap();
    println!("written {:.0} MiB/s", rate(started));
    assert!(fs::read(sshd.files().join("written")).unwrap() == data);
}
