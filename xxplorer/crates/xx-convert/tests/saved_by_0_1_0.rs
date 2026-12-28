//! WIN-R02. Conversions that waited when xxplorer 0.1.0 was closed must still load. The sample
//! was written by that release: copy this file into its source and run it there with
//! `XXPLORER_WRITE_SAMPLES=1`. Never write it again with newer code.
//! Windows keeps paths in this queue in another form, and 0.1.0 had no such release.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use xx_convert::{ConversionQueue, ConversionRequest, ImageJob, Job, Output, VideoJob};

fn requests() -> [ConversionRequest; 2] {
    let raw = OsStr::from_bytes(b"/samples/byte-\xff.png");
    [
        ConversionRequest {
            job: Job::Image(ImageJob {
                quality: 63,
                longest_edge: Some(1920),
                output: Output {
                    folder: Some("/samples/雪".into()),
                    ..Output::default()
                },
                ..ImageJob::default()
            }),
            paths: vec![raw.into(), "/samples/Résumé.jpg".into()],
        },
        ConversionRequest {
            job: Job::video(VideoJob {
                start_ms: 1500,
                end_ms: Some(9000),
                ..VideoJob::default()
            }),
            paths: vec!["/samples/film.mkv".into()],
        },
    ]
}

#[test]
fn waiting_conversions() {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.1.0/session.sqlite");
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("session.sqlite");
    if std::env::var_os("XXPLORER_WRITE_SAMPLES").is_some() {
        let queue = ConversionQueue::open(&copy).unwrap();
        for request in requests() {
            queue.enqueue(request).unwrap();
        }
        drop(queue);
        fs::create_dir_all(sample.parent().unwrap()).unwrap();
        fs::copy(&copy, &sample).unwrap();
    }
    fs::copy(&sample, &copy).unwrap();
    let read = ConversionQueue::open(&copy).unwrap().load().unwrap();
    assert!(read.issues.is_empty(), "{:?}", read.issues);
    let read: Vec<_> = read.waiting.into_iter().map(|w| w.request).collect();
    assert_eq!(read, requests());
}
