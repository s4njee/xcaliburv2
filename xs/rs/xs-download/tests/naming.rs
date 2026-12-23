//! Where a file goes when the server names it in `Content-Disposition`, against a loopback server.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use xs_download::{Client, Download, Error, Request, Settings};

const BODY: &[u8] = b"the file";

/// Serves [`BODY`] with this header value until the test's process ends, by ranges or whole.
fn serve(disposition: &[u8], ranges: bool) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/from-url", listener.local_addr().unwrap());
    let disposition = disposition.to_vec();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut range = None;
            for line in BufReader::new(&connection).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some((first, last)) = line.strip_prefix("range: bytes=").and_then(|r| r.split_once('-')) {
                    range = Some((first.parse::<usize>().unwrap(), last.parse::<usize>().unwrap()));
                }
            }
            let (status, body) = match range.filter(|_| ranges) {
                Some((first, last)) => (
                    format!("206 Partial Content\r\nETag: \"x\"\r\nContent-Range: bytes {first}-{last}/{}", BODY.len()),
                    &BODY[first..=last],
                ),
                None => ("200 OK".into(), BODY),
            };
            let _ = write!(connection, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Disposition: ", body.len());
            let _ = connection.write_all(&disposition);
            let _ = connection.write_all(b"\r\nConnection: close\r\n\r\n");
            let _ = connection.write_all(body);
        }
    });
    url
}

fn download(url: &str, dir: &Path, rename: bool) -> (Download, Result<u64, Error>) {
    let request = Request { url: url.parse().unwrap(), path: dir.join("from-url"), rename };
    let download = Download::new(request);
    let result = download.run(&Client::new(Settings { tries: 1, ..Settings::default() }));
    (download, result)
}

/// The names in `dir`, stage folders included.
fn names(dir: &Path) -> Vec<Vec<u8>> {
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().as_bytes().to_vec()).collect();
    names.sort();
    names
}

#[test]
fn the_servers_name_wins_with_and_without_ranges() {
    for ranges in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let url = serve(b"attachment; filename=plain.txt; filename*=UTF-8''caf%C3%A9.txt", ranges);
        let (download, result) = download(&url, root.path(), true);
        assert_eq!(result.unwrap(), BODY.len() as u64);
        assert_eq!(download.path(), root.path().join("café.txt"));
        assert_eq!(std::fs::read(download.path()).unwrap(), BODY);
        assert_eq!(names(root.path()), ["café.txt".as_bytes()], "nothing else is left behind");
    }
}

#[test]
fn a_name_the_user_chose_stays() {
    let root = tempfile::tempdir().unwrap();
    let (download, result) = download(&serve(b"attachment; filename=theirs.txt", true), root.path(), false);
    result.unwrap();
    assert_eq!(download.path(), root.path().join("from-url"));
    assert_eq!(names(root.path()), [b"from-url"]);
}

#[test]
fn an_unsafe_name_leaves_the_urls_and_nothing_outside_the_folder() {
    let outside = tempfile::tempdir().unwrap();
    let root = outside.path().join("downloads");
    std::fs::create_dir(&root).unwrap();
    for bad in ["../escaped", "/tmp/escaped", "..", "-rf", "sub/escaped"] {
        let (download, result) = download(&serve(format!("attachment; filename=\"{bad}\"").as_bytes(), true), &root, true);
        result.unwrap();
        assert_eq!(download.path(), root.join("from-url"), "{bad}");
        assert_eq!(names(&root), [b"from-url"], "{bad}");
        assert_eq!(names(outside.path()), [b"downloads"], "{bad}");
        std::fs::remove_file(root.join("from-url")).unwrap();
    }
}

#[test]
fn two_urls_with_one_name_never_replace_each_other() {
    let root = tempfile::tempdir().unwrap();
    let client = Client::new(Settings { tries: 1, overwrite: true, ..Settings::default() });
    let run = |url: &str| {
        Download::new(Request { url: url.parse().unwrap(), path: root.path().join("from-url"), rename: true }).run(&client)
    };
    let (one, two) = (serve(b"attachment; filename=same.txt", true), serve(b"attachment; filename=same.txt", true));
    run(&one).unwrap();
    assert!(matches!(run(&two), Err(Error::Invalid(_))));
    // The same URL again is what --allow-overwrite is for.
    run(&one).unwrap();
    assert_eq!(names(root.path()), [b"same.txt"]);
}

#[test]
fn an_existing_file_with_the_servers_name_is_kept() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("taken.txt"), "mine").unwrap();
    let (_, result) = download(&serve(b"attachment; filename=taken.txt", true), root.path(), true);
    assert!(matches!(result, Err(Error::Local(e)) if e.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!(names(root.path()), [b"taken.txt"]);
    assert_eq!(std::fs::read(root.path().join("taken.txt")).unwrap(), b"mine");
}
