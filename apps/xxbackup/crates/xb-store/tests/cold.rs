//! STO-8: what S3 is told and what it says, with a server that knows just
//! enough of it.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use xb_format::snapshot::{Archive, Cold, Speed, Thaw};
use xb_store::{Backend, RemoteStore, Store};

struct Kept {
    data: Vec<u8>,
    class: String,
    /// The header of S3 about it.
    restore: String,
}

#[derive(Default)]
struct Server {
    objects: Mutex<BTreeMap<String, Kept>>,
    asked: Mutex<Vec<String>>,
}

impl Server {
    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut input = BufReader::new(stream.try_clone()?);
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut words = line.split_whitespace();
            let method = words.next().unwrap_or_default().to_owned();
            let target = words.next().unwrap_or_default().to_owned();
            let mut headers = BTreeMap::new();
            loop {
                let mut line = String::new();
                input.read_line(&mut line)?;
                let Some((name, value)) = line.trim().split_once(':') else {
                    break;
                };
                headers.insert(name.to_lowercase(), value.trim().to_owned());
            }
            let length = headers
                .get("content-length")
                .map_or(0, |n| n.parse().unwrap());
            let mut body = vec![0; length];
            input.read_exact(&mut body)?;
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            let (status, extra, data) = self.serve(&method, path, query, &headers, body);
            // HEAD tells the size of what it does not send.
            write!(
                stream,
                "HTTP/1.1 {status} x\r\ncontent-length: {}\r\netag: \"x\"\r\n\
                 last-modified: Thu, 24 Dec 2026 00:00:00 GMT\r\n{extra}\r\n",
                data.len()
            )?;
            if method != "HEAD" {
                stream.write_all(&data)?;
            }
        }
    }

    fn serve(
        &self,
        method: &str,
        path: &str,
        query: &str,
        headers: &BTreeMap<String, String>,
        body: Vec<u8>,
    ) -> (u16, String, Vec<u8>) {
        assert!(headers.contains_key("authorization") || query.contains("X-Amz-Signature"));
        let mut objects = self.objects.lock().unwrap();
        let error = |status, code: &str| {
            let text = format!("<Error><Code>{code}</Code><Message>no</Message></Error>");
            (status, String::new(), text.into_bytes())
        };
        if method == "PUT" {
            let class = headers.get("x-amz-storage-class").cloned();
            if objects.contains_key(path) {
                return error(412, "PreconditionFailed");
            }
            objects.insert(
                path.into(),
                Kept {
                    data: body,
                    class: class.unwrap_or_default(),
                    restore: String::new(),
                },
            );
            return (200, String::new(), Vec::new());
        }
        let Some(kept) = objects.get_mut(path) else {
            return error(404, "NoSuchKey");
        };
        if method == "POST" && query.starts_with("restore") {
            assert!(headers.contains_key("content-md5"));
            self.asked
                .lock()
                .unwrap()
                .push(String::from_utf8(body).unwrap());
            kept.restore = "ongoing-request=\"true\"".into();
            return (202, String::new(), Vec::new());
        }
        let cold = kept.class == "DEEP_ARCHIVE" && !kept.restore.contains("false");
        if method == "GET" && cold {
            return error(403, "InvalidObjectState");
        }
        let mut extra = String::new();
        for (name, value) in [
            ("x-amz-storage-class", &kept.class),
            ("x-amz-restore", &kept.restore),
        ] {
            if !value.is_empty() {
                extra += &format!("{name}: {value}\r\n");
            }
        }
        (200, extra, kept.data.clone())
    }
}

#[test]
fn parts_go_to_cold_storage_and_come_back() {
    let server = Arc::new(Server::default());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let own = Arc::clone(&server);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let own = Arc::clone(&own);
            std::thread::spawn(move || own.answer(stream.unwrap()));
        }
    });
    // SAFETY: this is the only test of this program, and no other thread reads
    // the environment.
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "test");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "test");
        std::env::set_var("AWS_EC2_METADATA_DISABLED", "true");
    }
    let address = format!("s3://bucket/p?endpoint=http://127.0.0.1:{port}&class=DEEP_ARCHIVE");
    let store = RemoteStore::open(&address).unwrap();
    assert!(store.capabilities().storage_classes && store.may_be_cold());

    let part = "parts/ab/abc.tar.zst";
    store.put_once(part, &mut b"content".as_slice()).unwrap();
    store
        .put_once("parts/ab/abc.idx.zst", &mut b"index".as_slice())
        .unwrap();
    let class = |name: &str| {
        server.objects.lock().unwrap()[&format!("/bucket/p/{name}")]
            .class
            .clone()
    };
    assert_eq!(class(part), "DEEP_ARCHIVE");
    assert_eq!(class("parts/ab/abc.idx.zst"), "");

    let state = |asked| {
        Some(Cold {
            archive: Archive::Deep,
            asked,
        })
    };
    assert_eq!(store.cold("parts/ab/abc.idx.zst").unwrap(), None);
    assert_eq!(store.cold(part).unwrap(), state(false));
    let error = store
        .get_range(part, 0..3)
        .and_then(|mut data| data.read_to_end(&mut Vec::new()))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("--thaw"), "{error}");

    let how = Thaw {
        speed: Speed::Standard,
        days: 3,
    };
    store.thaw(part, how).unwrap();
    assert_eq!(store.cold(part).unwrap(), state(true));
    {
        let asked = server.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains("<Days>3</Days>") && asked[0].contains("<Tier>Standard</Tier>"));
    }
    for kept in server.objects.lock().unwrap().values_mut() {
        kept.restore = "ongoing-request=\"false\", expiry-date=\"x\"".into();
    }
    assert_eq!(store.cold(part).unwrap(), None);
    let error = store.cold("parts/ab/none.tar").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    let requests = xb_store::requests();
    assert!(requests.writes >= 3 && requests.reads >= 5 && requests.sent >= 12);
}
