//! `xc extract https://…` (DD5.3), from a server on this machine.
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;

/// Serves these files, by name, until the test ends. One called `cut` breaks off in the middle.
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let request = lines.next().unwrap_or_default();
            lines.find(|line| line.is_empty());
            let path = request.split(' ').nth(1).unwrap_or_default();
            let name = path.split('?').next().unwrap().rsplit('/').next().unwrap();
            let file = files.iter().find(|(file, _)| *file == name);
            let _ = match file {
                None => stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
                Some((name, body)) => {
                    let sent = if name.starts_with("cut") {
                        &body[..body.len() / 2]
                    } else {
                        body
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream
                        .write_all(head.as_bytes())
                        .and_then(|()| stream.write_all(sent))
                }
            };
        }
    });
    format!("http://{address}")
}

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("TMPDIR", root.join("tmp"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn status(output: &Output, code: i32) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    stderr
}

fn tar() -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, contents) in [("top/a", &b"a"[..]), ("top/b", &[7; 200_000])] {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(contents.len() as u64);
        archive.append_data(&mut header, name, contents).unwrap();
    }
    archive.into_inner().unwrap()
}

fn zip() -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for name in ["top/a", "top/b"] {
        archive.start_file(name, options).unwrap();
        archive.write_all(name.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != "cache" && name != "tmp")
        .collect();
    names.sort();
    names
}

fn root() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tmp")).unwrap();
    dir
}

#[test]
fn a_tar_is_extracted_as_it_arrives_without_a_file_for_it() {
    let packed = zstd::encode_all(&tar()[..], 3).unwrap();
    let server = serve(vec![("x.tar", tar()), ("x.tar.zst", packed.clone())]);
    let dir = root();
    let root = dir.path();
    // Nothing can be put here.
    fs::set_permissions(root.join("tmp"), fs::Permissions::from_mode(0o500)).unwrap();
    for (name, bytes) in [("x.tar", tar()), ("x.tar.zst", packed)] {
        let url = format!("{server}/dl/{name}?token=secret");
        let good = sha256(&bytes);
        // Without a digest, a manifest at the end of a tar.zst has to be looked for first.
        for check in [&["--no-verify"][..], &["--expect", &good]] {
            let args = [&["extract", &url, "-C", "out"], check].concat();
            let told = status(&xc(root, &args), 0);
            assert!(!told.contains("secret"), "{told}");
            assert_eq!(fs::read(root.join("out/top/b")).unwrap(), [7; 200_000]);
            assert_eq!(names(root), ["out"]);
            fs::remove_dir_all(root.join("out")).unwrap();
        }
        let wrong = sha256(b"");
        let args = ["extract", &url, "-C", "out", "--expect", &wrong];
        let error = status(&xc(root, &args), 5);
        assert!(error.contains("not the expected one"), "{error}");
        assert!(error.contains(&format!("dl/{name}")), "{error}");
        assert!(!error.contains("secret"), "{error}");
        assert_eq!(names(root), [""; 0]);
    }
    fs::set_permissions(root.join("tmp"), fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn every_format_and_option_works_and_leaves_no_copy() {
    let gzip = |bytes: &[u8]| {
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        packed.write_all(bytes).unwrap();
        packed.finish().unwrap()
    };
    let server = serve(vec![
        ("x.tar.gz", gzip(&tar())),
        ("x.zip", zip()),
        // The name says something else, or nothing.
        ("wrong.tar", zip()),
        ("download", gzip(&tar())),
        ("notes.gz", gzip(b"text")),
    ]);
    let dir = root();
    let root = dir.path();
    fs::create_dir(root.join("full")).unwrap();
    fs::write(root.join("full/mine"), "").unwrap();
    for name in ["x.tar.gz", "x.zip", "wrong.tar", "download"] {
        let url = format!("{server}/{name}");
        for place in ["out", "full", ""] {
            for options in [
                &[][..],
                &["--dry-run"],
                &["--salvage"],
                &["--keep-partial"],
                &["top/a"],
                &["--re-root", "top/a"],
            ] {
                let mut args = vec!["extract", &url];
                if !place.is_empty() {
                    args.extend(["-C", place]);
                }
                args.extend(options);
                status(&xc(root, &args), 0);
                let file = if options.contains(&"--re-root") {
                    "a"
                } else {
                    "top/a"
                };
                let written = !options.contains(&"--dry-run");
                let chosen = place.is_empty() && options.contains(&"--salvage");
                if !chosen && !(place.is_empty() && file == "a") {
                    assert_eq!(root.join(place).join(file).exists(), written, "{args:?}");
                }
                for entry in names(root) {
                    if entry != "full" {
                        assert!(!root.join(&entry).is_file(), "{args:?}");
                        fs::remove_dir_all(root.join(entry)).unwrap();
                    }
                }
                let _ = fs::remove_dir_all(root.join("full/top"));
                let _ = fs::remove_file(root.join("full/a"));
                assert_eq!(names(&root.join("tmp")), [""; 0], "{args:?}");
            }
        }
    }
    status(&xc(root, &["extract", &format!("{server}/notes.gz")]), 0);
    assert_eq!(fs::read(root.join("notes")).unwrap(), b"text");
    assert_eq!(names(root), ["full", "notes"]);
}

#[test]
fn the_download_is_kept_only_when_asked() {
    let server = serve(vec![
        ("x.tar", tar()),
        ("x.zip", zip()),
        (
            "SHA256SUMS",
            format!("{}  x.tar\n", &sha256(&tar())[7..]).into_bytes(),
        ),
    ]);
    let dir = root();
    let root = dir.path();
    for (name, bytes) in [("x.tar", tar()), ("x.zip", zip())] {
        let url = format!("{server}/{name}");
        let extract = |options: &[&str]| {
            xc(
                root,
                &[&["extract", &url, "-C", "out", "--keep"], options].concat(),
            )
        };
        status(&extract(&["--expect", &sha256(b"")]), 5);
        assert_eq!(names(root), [""; 0]);
        status(&extract(&[]), 0);
        assert_eq!(names(root), ["out", name]);
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes);
        // It is there already.
        status(&extract(&["--overwrite"]), 6);
        fs::remove_file(root.join(name)).unwrap();
        // A conflict in the destination is no reason to fetch it again.
        status(&extract(&[]), 6);
        assert_eq!(names(root), ["out", name]);
        fs::remove_file(root.join(name)).unwrap();
        fs::remove_dir_all(root.join("out")).unwrap();
    }
    // The sums may be there too.
    let (url, sums) = (format!("{server}/x.tar"), format!("{server}/SHA256SUMS"));
    status(&xc(root, &["extract", &url, "--sums", &sums]), 0);
    assert_eq!(names(root), ["top"]);
    status(&xc(root, &["extract", "x.tar", "--keep"]), 2);
}

#[test]
fn a_download_that_fails_leaves_nothing() {
    let server = serve(vec![("cut.tar", tar()), ("cut.zip", zip())]);
    let dir = root();
    let root = dir.path();
    for name in ["cut.tar", "cut.zip", "none.tar"] {
        let url = format!("{server}/{name}");
        for place in [&["-C", "out"][..], &[]] {
            for keep in [&[][..], &["--keep"]] {
                let args = [&["extract", &url], place, keep].concat();
                let code = if name == "none.tar" { 3 } else { 1 };
                let error = status(&xc(root, &args), code);
                assert!(error.contains(name), "{args:?}: {error}");
                assert_eq!(names(root), [""; 0], "{args:?}");
            }
        }
    }
    let error = status(&xc(root, &["extract", "http://example.com/x.tar"]), 2);
    assert!(error.contains("HTTPS"), "{error}");
}
