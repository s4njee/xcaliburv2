//! Changing files over a browse session, and the sessions that may not.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;

use xs_browse::{Attributes, Client, Failure, OpenHow, Refused, Replace, Stamp};

fn session(writes: bool) -> Client {
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || {
        let _ = xs_browse::server::serve_with(far, far_out, writes);
    });
    let near_out = near.try_clone().unwrap();
    Client::over(near, near_out, "test").unwrap()
}

fn b(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

fn why<T: std::fmt::Debug>(result: io::Result<T>) -> Failure {
    Refused::failure(&result.unwrap_err()).unwrap()
}

const NEW: OpenHow = OpenHow { read: true, write: true, create: true, exclusive: true, truncate: false };

#[test]
fn files_are_made_written_and_changed() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let client = session(true);
    assert!(client.writes());
    let file = at("new");
    let handle = client.open(b(&file), NEW, 0o666).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o666, "the server's umask takes nothing");
    let data: Vec<u8> = (0..(2 << 20) + 9).map(|i| (i % 251) as u8).collect();
    client.write(handle, 0, &data).unwrap();
    client.write(handle, 3, b"xyz").unwrap();
    client.sync(handle).unwrap();
    // Part of another file, on the server; its end; and a pipe, which would never end.
    fs::write(at("other"), &data).unwrap();
    assert_eq!(client.copy_range(b(&at("other")), 100, handle, 6, 1 << 20).unwrap(), 1 << 20);
    assert_eq!(client.copy_range(b(&at("other")), data.len() as u64 - 2, handle, 6, 50).unwrap(), 2);
    assert_eq!(client.copy_range(b(&at("other")), 1 << 40, handle, 0, 50).unwrap(), 0);
    assert_eq!(why(client.copy_range(b(dir.path()), 0, handle, 0, 1)), Failure::IsADirectory);
    client.sync_dir(b(dir.path())).unwrap();
    let to = Attributes { size: Some(8), mode: Some(0o640), mtime: Some(Stamp::At(-5, 7)), ..Attributes::default() };
    client.set_attributes(b(&file), Some(handle), &to).unwrap();
    client.close(handle).unwrap();
    assert_eq!(why(client.write(handle, 0, b"late")), Failure::BadHandle);
    let meta = fs::metadata(&file).unwrap();
    assert_eq!((meta.mode() & 0o7777, meta.mtime(), meta.mtime_nsec()), (0o640, -5, 7));
    assert_eq!(fs::read(&file).unwrap(), [&data[..3], b"xyz", &data[data.len() - 2..]].concat());

    assert_eq!(why(client.open(b(&file), NEW, 0o600)), Failure::Exists);
    let again = OpenHow { exclusive: false, truncate: true, ..NEW };
    let handle = client.open(b(&file), again, 0o600).unwrap();
    client.close(handle).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().len(), 0);
    assert_eq!(why(client.open(b(dir.path()), OpenHow { read: true, ..OpenHow::default() }, 0)), Failure::IsADirectory);
}

#[test]
fn names_change_without_replacing_anything_unasked() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let client = session(true);
    client.make_dir(b(&at("folder")), 0o777).unwrap();
    assert_eq!(fs::metadata(at("folder")).unwrap().mode() & 0o7777, 0o777);
    assert_eq!(why(client.make_dir(b(&at("folder")), 0o777)), Failure::Exists);
    fs::write(at("a"), b"a").unwrap();
    fs::write(at("b"), b"b").unwrap();
    assert_eq!(why(client.rename(b(&at("a")), b(&at("b")), Replace::No)), Failure::Exists);
    assert_eq!(fs::read(at("b")).unwrap(), b"b");
    client.rename(b(&at("a")), b(&at("b")), Replace::Exchange).unwrap();
    assert_eq!((fs::read(at("a")).unwrap(), fs::read(at("b")).unwrap()), (b"b".to_vec(), b"a".to_vec()));
    client.rename(b(&at("a")), b(&at("folder/moved")), Replace::No).unwrap();
    assert_eq!(why(client.remove_dir(b(&at("folder")))), Failure::NotEmpty);
    client.hard_link(b(&at("b")), b(&at("same"))).unwrap();
    assert_eq!(fs::metadata(at("same")).unwrap().nlink(), 2);
    client.rename(b(&at("folder/moved")), b(&at("b")), Replace::Yes).unwrap();
    assert_eq!(fs::read(at("b")).unwrap(), b"b");
    client.remove_dir(b(&at("folder"))).unwrap();
    client.remove_file(b(&at("same"))).unwrap();
    assert_eq!(why(client.remove_file(b(&at("same")))), Failure::NotFound);
    assert_eq!(why(client.remove_file(b"relative")), Failure::InvalidRequest);
}

#[test]
fn a_link_is_changed_itself_and_never_followed() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    fs::write(at("target"), b"keep").unwrap();
    fs::set_permissions(at("target"), fs::Permissions::from_mode(0o600)).unwrap();
    let before = fs::metadata(at("target")).unwrap();
    let client = session(true);
    client.symlink(b(&at("link")), b"target").unwrap();
    assert_eq!(fs::read_link(at("link")).unwrap(), Path::new("target"));
    let write = OpenHow { write: true, ..OpenHow::default() };
    assert_eq!(why(client.open(b(&at("link")), write, 0)), Failure::TooManyLinks);
    assert_eq!(why(client.open(b(&at("link")), NEW, 0o600)), Failure::Exists);
    let size = Attributes { size: Some(0), ..Attributes::default() };
    assert_eq!(why(client.set_attributes(b(&at("link")), None, &size)), Failure::TooManyLinks);
    let mode = Attributes { mode: Some(0o666), ..Attributes::default() };
    // Linux refuses a link's mode; macOS changes the link's own.
    let _ = client.set_attributes(b(&at("link")), None, &mode);
    let times = Attributes { mtime: Some(Stamp::At(9, 0)), ..Attributes::default() };
    client.set_attributes(b(&at("link")), None, &times).unwrap();
    assert_eq!(fs::symlink_metadata(at("link")).unwrap().mtime(), 9);
    client.remove_file(b(&at("link"))).unwrap();
    symlink(".", at("up")).unwrap();
    client.remove_file(b(&at("up"))).unwrap();
    let after = fs::metadata(at("target")).unwrap();
    assert_eq!(fs::read(at("target")).unwrap(), b"keep");
    assert_eq!((after.mode(), after.mtime()), (before.mode(), before.mtime()));
}

#[test]
fn a_read_only_session_changes_nothing() {
    use xs_wire::frame::{read_frame_with_limit, write_frame};
    use xs_wire::{Decoder, Encoder};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    fs::write(&file, b"a").unwrap();
    let client = session(false);
    assert!(!client.writes());
    assert_eq!(why(client.remove_file(b(&file))), Failure::ReadOnly);
    assert_eq!(why(client.open(b(&file), NEW, 0)), Failure::ReadOnly);

    // The server refuses too, whatever a client sends, and goes on.
    let (mut near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || xs_browse::server::serve(far, far_out));
    let mut send = |kind: u8, build: &dyn Fn(&mut Encoder)| {
        let mut e = Encoder::new();
        build(&mut e);
        write_frame(&mut near, kind, &e.into_bytes()).unwrap();
        read_frame_with_limit(&mut near, xs_browse::MAX_REPLY).unwrap().unwrap()
    };
    // A client from before version 2 is still served.
    assert_eq!(send(xs_browse::HELLO, &|e| _ = e.var(1).str("old")).kind, xs_browse::HELLO);
    let refused = send(xs_browse::REMOVE, &|e| _ = e.var(1).str(b(&file)).byte(0));
    assert_eq!(refused.kind, xs_browse::ERROR);
    let mut d = Decoder::new(&refused.payload);
    assert_eq!((d.var().unwrap(), d.var().unwrap()), (1, Failure::ReadOnly.code()));
    assert_eq!(send(xs_browse::STAT, &|e| _ = e.var(2).str(b(&file)).byte(0)).kind, xs_browse::ENTRY);
    assert_eq!(fs::read(&file).unwrap(), b"a");
}
