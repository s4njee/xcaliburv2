#![cfg(target_os = "linux")]

use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
};

use xview_core::pdf::{REPLY_LIMIT, Region, Reply, Request, read_message, write_message};

struct Worker(Child);

impl Worker {
    fn start(name: &str) -> Self {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name);
        Self::from_path(&source)
    }

    fn from_path(source: &Path) -> Self {
        let library =
            std::env::var_os("XVIEW_PDFIUM").expect("set XVIEW_PDFIUM to the test PDFium library");
        Self(
            Command::new(env!("CARGO_BIN_EXE_xview"))
                .arg("--pdf-worker")
                .arg(std::process::id().to_string())
                .arg(library)
                .arg(source)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    fn request(&mut self, request: Request) -> (Reply, Vec<u8>) {
        let pipe = self.0.stdin.as_mut().unwrap();
        write_message(pipe, &request).unwrap();
        pipe.flush().unwrap();
        let pipe = self.0.stdout.as_mut().unwrap();
        let reply = read_message(pipe, REPLY_LIMIT).unwrap().unwrap();
        let mut bytes = Vec::new();
        let len = match reply {
            Reply::Bitmap { width, height } => {
                assert!(width <= 2048 && height <= 2048);
                (width * height * 4) as usize
            }
            Reply::File { bytes } => {
                assert!(bytes <= xview_core::print::MAX_OUTPUT_BYTES);
                bytes as usize
            }
            _ => 0,
        };
        bytes.resize(len, 0);
        pipe.read_exact(&mut bytes).unwrap();
        (reply, bytes)
    }

    fn open(&mut self, password: Option<&str>) -> Reply {
        self.request(Request::Open {
            password: password.map(str::to_owned),
        })
        .0
    }
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn print_preserves_rotated_text_and_applies_range_and_scale() {
    use xview_core::print::PrintPlan;

    let mut source = Worker::start("field.pdf");
    assert!(matches!(source.open(None), Reply::Pages(_)));
    let mut bounds = Vec::new();
    for scale in [50, 100] {
        // One range holding one page, not a list of pages.
        #[allow(clippy::single_range_in_vec_init)]
        let plan = PrintPlan {
            paper: [600., 800.],
            margins: [20.; 4],
            scale,
            ranges: vec![1..=1],
            odd: None,
        };
        let (reply, bytes) = source.request(Request::Print(plan));
        assert!(matches!(reply, Reply::File { .. }), "{reply:?}");
        let temp = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(temp.path(), bytes).unwrap();
        let mut printed = Worker::from_path(temp.path());
        assert!(
            matches!(printed.open(None), Reply::Pages(p) if p.len() == 1 && p[0].width == 600. && p[0].height == 800.)
        );
        let Reply::Text { glyphs, .. } = printed.request(Request::Text { page: 0 }).0 else {
            panic!("printed document has no text")
        };
        assert_eq!(
            glyphs.iter().map(|g| g.character).collect::<String>(),
            "Compass"
        );
        let [x0, y0, x1, y1] = glyphs[0].bounds.unwrap();
        assert!(x0 > 0.5 && x1 < 0.95 && y0 < 0.5 && y1 > y0);
        bounds.push((y1 - y0) * 800.);
    }
    assert!((bounds[1] / bounds[0] - 2.).abs() < 0.1, "{bounds:?}");
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn print_holds_the_tiff_page_on_screen() {
    use xview_core::print::PrintPlan;

    // The middle of the paper is on the green page only for the second one.
    for (view, is_green) in [(1, true), (2, false)] {
        let plan = PrintPlan {
            paper: [600., 800.],
            margins: [20.; 4],
            scale: 100,
            ranges: Vec::new(),
            odd: None,
        };
        let mut source = Worker::start("pages.tiff");
        let (reply, bytes) = source.request(Request::PrintImage {
            plan,
            edit: Default::default(),
            view,
        });
        assert!(matches!(reply, Reply::File { .. }), "{reply:?}");
        let temp = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(temp.path(), bytes).unwrap();
        let mut printed = Worker::from_path(temp.path());
        assert!(matches!(printed.open(None), Reply::Pages(p) if p.len() == 1));
        let (_, pixels) = printed.request(Request::Render(Region {
            page: 0,
            page_width: 600,
            page_height: 800,
            x: 300,
            y: 400,
            width: 1,
            height: 1,
        }));
        let [a, green, b, _] = pixels[..] else {
            panic!("one pixel is four bytes")
        };
        assert_eq!(green > a.max(b) + 30, is_green, "{pixels:?}");
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn saved_annotations_reopen_with_ink_and_a_note() {
    use xview_core::pdf::{Annotation, AnnotationKind};

    let mut source = Worker::start("field.pdf");
    assert!(matches!(source.open(None), Reply::Pages(_)));
    let path = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
    let region = Region {
        page: 1,
        page_width: 480,
        page_height: 720,
        x: 0,
        y: 0,
        width: 480,
        height: 720,
    };
    let original = source.request(Request::Render(region)).1;
    let marks = vec![
        Annotation {
            page: 1,
            kind: AnnotationKind::Highlight(vec![[0.63, 0.06, 0.83, 0.18]]),
        },
        Annotation {
            page: 1,
            kind: AnnotationKind::Ink(vec![[0.1, 0.4], [0.25, 0.48], [0.35, 0.42]]),
        },
        Annotation {
            page: 1,
            kind: AnnotationKind::Note {
                at: [0.2, 0.3],
                text: "Check compass".into(),
            },
        },
    ];
    let (result, copy) = source.request(Request::Annotate(marks));
    assert!(matches!(result, Reply::File { .. }), "{result:?}");
    std::fs::write(path.path(), copy).unwrap();
    let mut saved = Worker::from_path(path.path());
    assert!(matches!(saved.open(None), Reply::Pages(p) if p.len() == 3));
    let Reply::Text { glyphs, notes } = saved.request(Request::Text { page: 1 }).0 else {
        panic!("expected saved mark details")
    };
    assert_eq!(
        glyphs.iter().map(|g| g.character).collect::<String>(),
        "Compass"
    );
    assert_eq!(notes[0].text, "Check compass");
    assert!((notes[0].at[0] - 0.2).abs() < 0.01 && (notes[0].at[1] - 0.3).abs() < 0.01);
    let marked = saved.request(Request::Render(region)).1;
    assert!(
        marked
            .as_chunks::<4>()
            .0
            .iter()
            .zip(original.as_chunks::<4>().0)
            .any(|(mark, base)| mark != base && mark[2] > 140 && mark[0] < 110)
    );
    assert!(
        marked
            .as_chunks::<4>()
            .0
            .iter()
            .zip(original.as_chunks::<4>().0)
            .any(|(mark, base)| mark != base && mark[0] > 200 && mark[2] < 180)
    );
    assert_eq!(source.request(Request::Render(region)).1, original);
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn rotated_page_tiles_and_glyphs() {
    let mut worker = Worker::start("field.pdf");
    let Reply::Pages(pages) = worker.open(None) else {
        panic!("PDF failed to open")
    };
    assert_eq!(
        pages
            .iter()
            .map(|p| (p.width as u32, p.height as u32))
            .collect::<Vec<_>>(),
        [(360, 240), (240, 360), (320, 192)]
    );
    let whole = Region {
        page: 1,
        page_width: 480,
        page_height: 720,
        x: 0,
        y: 0,
        width: 480,
        height: 720,
    };
    let full = worker.request(Request::Render(whole)).1;
    let tile = worker
        .request(Request::Render(Region {
            x: 300,
            y: 40,
            width: 80,
            height: 260,
            ..whole
        }))
        .1;
    assert!(
        tile.as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 32)
            .count()
            > 100
    );
    for y in 0..260 {
        let offset = ((y + 40) * 480 + 300) * 4;
        assert_eq!(&full[offset..offset + 320], &tile[y * 320..(y + 1) * 320]);
    }
    let Reply::Text { glyphs, .. } = worker.request(Request::Text { page: 1 }).0 else {
        panic!("no glyphs")
    };
    assert_eq!(
        glyphs.iter().map(|g| g.character).collect::<String>(),
        "Compass"
    );
    let [left, top, right, bottom] = glyphs[0].bounds.unwrap();
    assert!(left > 0.6 && right > left && top < 0.1 && bottom > top);
    let Reply::Text { glyphs: scan, .. } = worker.request(Request::Text { page: 2 }).0 else {
        panic!("expected scan text response")
    };
    assert!(scan.is_empty());
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn password_is_required_and_accepts_retry() {
    let mut worker = Worker::start("locked.pdf");
    assert!(matches!(worker.open(None), Reply::PasswordRequired));
    assert!(matches!(
        worker.open(Some("incorrect")),
        Reply::PasswordRequired
    ));
    assert!(matches!(worker.open(Some("marsh")), Reply::Pages(pages) if pages.len() == 1));
}

#[test]
#[ignore = "requires PDFium, LibreOffice Writer and Bubblewrap"]
fn word_previews_keep_source_and_text() {
    for name in ["survey.doc", "survey.docx"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name);
        let before = std::fs::read(&path).unwrap();
        let mut worker = Worker::start(name);
        let reply = worker.open(None);
        assert!(
            matches!(&reply, Reply::Pages(pages) if pages.len() == 2),
            "{reply:?}"
        );
        for (page, expected) in [(0, "Station 17"), (1, "Карта")] {
            let Reply::Text { glyphs, .. } = worker.request(Request::Text { page }).0 else {
                panic!("expected Word text")
            };
            assert!(
                glyphs
                    .iter()
                    .map(|g| g.character)
                    .collect::<String>()
                    .contains(expected)
            );
        }
        drop(worker);
        assert!(std::fs::read(path).unwrap() == before);
    }
}

fn page_text(worker: &mut Worker, page: u32) -> String {
    let Reply::Text { glyphs, .. } = worker.request(Request::Text { page }).0 else {
        panic!("page {page} has no text answer")
    };
    glyphs.iter().map(|glyph| glyph.character).collect()
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn organized_copy_reopens_in_the_new_order_and_the_right_way_up() {
    use xview_core::{
        organize::{ImportedPdf, OrganizedPage, file_revision},
        pdf::{Annotation, AnnotationKind},
    };

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/field.pdf");
    let before = std::fs::read(&fixture).unwrap();
    // The added file, a copy of the same document that can change during the test.
    let added = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
    std::fs::write(added.path(), &before).unwrap();
    let import = || ImportedPdf {
        path: added.path().as_os_str().as_encoded_bytes().to_vec(),
        item: file_revision(&added.path().metadata().unwrap()),
    };
    let page = |source, page, quarter_turns| OrganizedPage {
        source,
        page,
        quarter_turns,
    };
    let order = vec![
        page(1, 1, 0),
        page(0, 2, 1),
        page(0, 0, 0),
        page(0, 1, 3),
        page(1, 0, 2),
    ];
    let note = Annotation {
        page: 0,
        kind: AnnotationKind::Note {
            at: [0.5, 0.5],
            text: "Moves with its page".into(),
        },
    };
    let request = |import| Request::Organize {
        imports: vec![import],
        order: order.clone(),
        edits: vec![note.clone()],
    };

    let mut source = Worker::start("field.pdf");
    assert!(matches!(source.open(None), Reply::Pages(_)));
    let (reply, bytes) = source.request(request(import()));
    assert!(matches!(reply, Reply::File { .. }), "{reply:?}");
    let copy = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
    std::fs::write(copy.path(), bytes).unwrap();

    let mut copy = Worker::from_path(copy.path());
    let Reply::Pages(pages) = copy.open(None) else {
        panic!("the copy failed to open")
    };
    // field.pdf shows 360 x 240, 240 x 360 and 320 x 192.
    let sizes: Vec<_> = pages
        .iter()
        .map(|p| (p.width as u32, p.height as u32))
        .collect();
    assert_eq!(
        sizes,
        [(240, 360), (192, 320), (360, 240), (360, 240), (360, 240)]
    );
    assert_eq!(page_text(&mut copy, 0), "Compass");
    assert_eq!(page_text(&mut copy, 1), "");
    assert!(page_text(&mut copy, 2).starts_with("North marsh"));
    assert_eq!(page_text(&mut copy, 3), "Compass");
    assert!(page_text(&mut copy, 4).starts_with("North marsh"));

    // “Compass” reads downward in the original, and to the right once turned back.
    let letters = |copy: &mut Worker, page| {
        let Reply::Text { glyphs, notes } = copy.request(Request::Text { page }).0 else {
            panic!("page {page} has no text answer")
        };
        let at = |n: usize| glyphs[n].bounds.unwrap();
        ([at(0)[0], at(0)[1]], [at(6)[0], at(6)[1]], notes)
    };
    let (first, last, _) = letters(&mut copy, 0);
    assert!(last[1] > first[1] + 0.1 && (last[0] - first[0]).abs() < 0.05);
    let (first, last, _) = letters(&mut copy, 3);
    assert!(last[0] > first[0] + 0.1 && (last[1] - first[1]).abs() < 0.05);
    // The heading of the page that was turned upside down is at the bottom.
    assert!(letters(&mut copy, 2).0[1] < 0.4 && letters(&mut copy, 4).0[1] > 0.6);
    // Only the marked file's own page has the note.
    assert_eq!(letters(&mut copy, 2).2[0].text, "Moves with its page");
    assert!(letters(&mut copy, 4).2.is_empty());

    let stale = import();
    std::fs::write(added.path(), [&before[..], b"\n"].concat()).unwrap();
    assert!(matches!(source.request(request(stale)).0, Reply::Error(e) if e.contains("changed")));
    assert_eq!(std::fs::read(fixture).unwrap(), before);
}

#[test]
#[ignore = "requires the pinned native PDFium runtime"]
fn protected_files_are_not_combined() {
    use xview_core::organize::{ImportedPdf, OrganizedPage, file_revision};

    let locked = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/locked.pdf");
    let mut source = Worker::start("field.pdf");
    assert!(matches!(source.open(None), Reply::Pages(_)));
    let request = Request::Organize {
        imports: vec![ImportedPdf {
            path: locked.as_os_str().as_encoded_bytes().to_vec(),
            item: file_revision(&locked.metadata().unwrap()),
        }],
        order: vec![OrganizedPage {
            source: 1,
            page: 0,
            quarter_turns: 0,
        }],
        edits: Vec::new(),
    };
    assert!(matches!(source.request(request).0, Reply::Error(_)));
}
