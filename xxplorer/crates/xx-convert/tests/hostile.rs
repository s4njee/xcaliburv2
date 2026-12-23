//! Hostile media (CV-1201): every job ends in an error, soon, with nothing left behind and
//! nothing fetched. Each file runs with this computer's tools and, on a Mac, with only those a
//! Mac has without Homebrew. A tool set that can't do a kind of conversion skips it.

use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use xx_convert::{Codec, Format, ImageJob, Job, Output, Tools, VideoJob, execute};
use xx_ops::JobControl;

/// Well under the limits in the code (60 s for an image, 120 s without progress for a video):
/// these files must be refused, not waited out.
const SOON: Duration = Duration::from_secs(30);

fn tool_sets() -> Vec<(&'static str, Tools)> {
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut sets = vec![("installed tools", Tools::detect())];
    #[cfg(target_os = "macos")]
    {
        let helper = Path::new(env!("CARGO_BIN_EXE_xx-imageio"));
        let path = format!("{}:/usr/bin:/bin", helper.parent().unwrap().display());
        sets.push(("only the Mac's tools", Tools::detect_in(path.as_ref())));
    }
    sets
}

/// Saved next to the original, so that `refuse` sees whatever is left.
fn beside() -> Output {
    Output {
        subfolder: None,
        pattern: "{name} converted".into(),
        ..Output::default()
    }
}

fn photo_job(format: Format) -> Job {
    Job::Image(ImageJob {
        format,
        output: beside(),
        ..ImageJob::default()
    })
}

fn image_job(tools: &Tools) -> Option<Job> {
    let format = [Format::Jpeg, Format::Png]
        .into_iter()
        .find(|&format| tools.image_available(format))?;
    Some(photo_job(format))
}

fn video_job(tools: &Tools) -> Option<Job> {
    let codec = [Codec::H264, Codec::VtH264]
        .into_iter()
        .find(|&codec| tools.video_available(codec))?;
    let device = (tools.hardware.iter())
        .find(|hardware| hardware.codec == codec)
        .map(|hardware| hardware.device.clone());
    Some(Job::video(VideoJob {
        codec,
        device,
        output: beside(),
        ..VideoJob::default()
    }))
}

/// Runs `job` on each file and says what is wrong: a success, a long wait, or something left over.
fn refuse(tools: &Tools, set: &str, job: &Job, files: &[PathBuf]) -> Vec<String> {
    let mut wrong = Vec::new();
    for file in files {
        let dir = file.parent().unwrap();
        let before = names(dir);
        let started = Instant::now();
        let result = execute(
            tools,
            job,
            std::slice::from_ref(file),
            &JobControl::default(),
            |_| {},
        );
        let name = file.file_name().unwrap().to_string_lossy();
        eprintln!(
            "{set}: {name}: {:.1?}: {:?}",
            started.elapsed(),
            result.as_ref().map(|r| &r.outputs)
        );
        if result.is_ok() {
            wrong.push(format!("{set}: {name} was converted"));
        }
        if started.elapsed() > SOON {
            wrong.push(format!("{set}: {name} took {:?}", started.elapsed()));
        }
        let after = names(dir);
        if after != before {
            wrong.push(format!("{set}: {name} left {after:?}"));
            for new in after.iter().filter(|name| !before.contains(name)) {
                let _ = fs::remove_file(dir.join(new));
            }
        }
    }
    wrong
}

/// The job works on a healthy file, so an error on a hostile one is about that file.
fn accept(tools: &Tools, set: &str, job: &Job, file: &Path) {
    let done = execute(
        tools,
        job,
        &[file.to_owned()],
        &JobControl::default(),
        |_| {},
    )
    .unwrap_or_else(|err| panic!("{set}: {err:#}"));
    fs::remove_file(&done.outputs[0]).unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Runs a program that makes a fixture. False if it isn't installed.
fn make(program: &str, args: &[&str]) -> bool {
    match Command::new(program).args(args).output() {
        Ok(out) => {
            assert!(
                out.status.success(),
                "{program}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            true
        }
        Err(err) => {
            eprintln!("{program} is not here: {err}");
            false
        }
    }
}

fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 8)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// The movie with every track's media said to be at `url`, and zeros where it was. `moov` must be
/// last, so that no offset into `mdat` changes.
fn elsewhere(data: &[u8], url: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = data;
    while rest.len() >= 8 {
        let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = rest[4..8].try_into().unwrap();
        assert!(size >= 8, "a 64-bit atom");
        let (whole, next) = rest.split_at(size);
        rest = next;
        match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"dinf" => {
                out.extend(atom(&kind, &elsewhere(&whole[8..], url)));
            }
            b"mdat" => out.extend(atom(&kind, &vec![0; size - 8])),
            b"dref" => {
                let mut place = vec![0; 4]; // Version 0, and not the "in this file" flag.
                place.extend(url.as_bytes());
                place.push(0);
                let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
                body.extend(atom(b"url ", &place));
                out.extend(atom(b"dref", &body));
            }
            _ => out.extend_from_slice(whole),
        }
    }
    out
}

/// A PNG of `side` × `side` black pixels in a file a thousand times smaller than its picture.
fn png_bomb(path: &Path, side: u32) {
    let mut gzip = Command::new("gzip")
        .args(["-1", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let row = vec![0u8; side.div_ceil(8) as usize + 1];
    let mut input = gzip.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        use std::io::Write as _;
        for _ in 0..side {
            input.write_all(&row).unwrap();
        }
        row.len() as u64 * u64::from(side)
    });
    let packed = gzip.wait_with_output().unwrap().stdout;
    let length = writer.join().unwrap();
    // gzip's header is 10 bytes and its trailer 8. zlib wants 2 and an Adler-32 of the zeros.
    let mut data = vec![0x78, 0x01];
    data.extend_from_slice(&packed[10..packed.len() - 8]);
    data.extend_from_slice(&((((length % 65521) as u32) << 16) | 1).to_be_bytes());
    let mut header = [side.to_be_bytes(), side.to_be_bytes()].concat();
    header.extend_from_slice(&[1, 0, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, body) in [
        (b"IHDR", header.as_slice()),
        (b"IDAT", data.as_slice()),
        (b"IEND", &[]),
    ] {
        png.extend((body.len() as u32).to_be_bytes());
        let tagged = [kind.as_slice(), body].concat();
        png.extend(&tagged);
        png.extend(crc32fast::hash(&tagged).to_be_bytes());
    }
    fs::write(path, png).unwrap();
}

#[test]
fn damaged_and_misleading_videos_are_refused_without_the_network() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());

    let hls = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{url}/part.ts\n#EXT-X-ENDLIST\n"
    );
    let mut reference = vec![0; 4];
    reference.extend(b"url ");
    let place = format!("{url}/movie.mov\0");
    reference.extend((place.len() as u32).to_be_bytes());
    reference.extend(place.as_bytes());
    let mut files: Vec<(&str, Vec<u8>)> = vec![
        ("playlist.mp4", hls.clone().into()),
        ("playlist.mov", hls.clone().into()),
        ("playlist.m3u8", hls.into()),
        ("list.mkv", format!("ffconcat version 1.0\nfile '{url}/a.mp4'\n").into()),
        (
            "manifest.mp4",
            format!(
                "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT2S\" profiles=\"urn:mpeg:dash:profile:isoff-on-demand:2011\"><Period><AdaptationSet mimeType=\"video/mp4\"><Representation id=\"1\" bandwidth=\"1\"><BaseURL>{url}/a.mp4</BaseURL></Representation></AdaptationSet></Period></MPD>"
            )
            .into(),
        ),
        (
            "session.mp4",
            b"v=0\no=- 0 0 IN IP4 127.0.0.1\ns=x\nc=IN IP4 127.0.0.1\nt=0 0\nm=video 5004 RTP/AVP 96\na=rtpmap:96 H264/90000\n".to_vec(),
        ),
        (
            "elsewhere.mov",
            [
                atom(b"ftyp", b"qt  \0\0\0\0qt  "),
                atom(b"moov", &atom(b"rmra", &atom(b"rmda", &atom(b"rdrf", &reference)))),
            ]
            .concat(),
        ),
        ("empty.mp4", Vec::new()),
        ("noise.mkv", (0..200_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect()),
    ];
    let clip = dir.join("clip.mp4");
    let early = dir.join("early.mp4");
    let source = [
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=320x180:r=24",
        "-t",
        "4",
        "-c:v",
        "mpeg4",
    ];
    if make("ffmpeg", &[&source[..], &[clip.to_str().unwrap()]].concat())
        && make(
            "ffmpeg",
            &[
                &source[..],
                &["-movflags", "+faststart", early.to_str().unwrap()],
            ]
            .concat(),
        )
    {
        let late = fs::read(&clip).unwrap();
        files.push(("no-index.mp4", late[..late.len() / 2].to_vec()));
        files.push((
            "borrowed.mp4",
            elsewhere(&late, &format!("{url}/media.mp4")),
        ));
        let early = fs::read(&early).unwrap();
        files.push(("cut.mp4", early[..early.len() / 2].to_vec()));
    }
    let hostile = dir.join("hostile");
    fs::create_dir(&hostile).unwrap();
    let paths: Vec<_> = files
        .iter()
        .map(|(name, data)| {
            let path = hostile.join(name);
            fs::write(&path, data).unwrap();
            path
        })
        .collect();
    let mut wrong = Vec::new();
    for (set, tools) in tool_sets() {
        let Some(job) = video_job(&tools) else {
            eprintln!("{set}: no video conversion");
            continue;
        };
        if clip.exists() {
            accept(&tools, set, &job, &clip);
        }
        wrong.extend(refuse(&tools, set, &job, &paths));
    }
    match server.accept() {
        Err(err) if err.kind() == ErrorKind::WouldBlock => (),
        other => wrong.push(format!("something connected: {other:?}")),
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn image_bombs_and_cut_photos_are_refused_without_the_network() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let hostile = dir.join("hostile");
    fs::create_dir(&hostile).unwrap();

    png_bomb(&hostile.join("bomb.png"), 60_000);
    fs::write(
        hostile.join("linked.svg"),
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"1000000\" height=\"1000000\"><image xlink:href=\"{url}/a.png\" width=\"9\" height=\"9\"/></svg>"),
    )
    .unwrap();
    fs::write(hostile.join("empty.jpg"), b"").unwrap();
    // A real photo to break, from whatever here can write one.
    let good = dir.join("good.png");
    if make(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=800x600",
            "-frames:v",
            "1",
            good.to_str().unwrap(),
        ],
    ) {
        for (set, tools) in tool_sets() {
            for (format, name) in [(Format::Jpeg, "cut.jpg"), (Format::Heic, "cut.heic")] {
                if hostile.join(name).exists() || !tools.image_available(format) {
                    continue;
                }
                let made = execute(
                    &tools,
                    &photo_job(format),
                    std::slice::from_ref(&good),
                    &JobControl::default(),
                    |_| {},
                );
                let photo =
                    fs::read(&made.unwrap_or_else(|e| panic!("{set}: {e:#}")).outputs[0]).unwrap();
                fs::write(hostile.join(name), &photo[..photo.len() / 2]).unwrap();
                if format == Format::Heic {
                    // The same photo, saying it is 60,000 pixels on each side.
                    let mut bomb = photo;
                    let sizes: Vec<_> = bomb
                        .windows(4)
                        .enumerate()
                        .filter(|(_, w)| *w == b"ispe")
                        .map(|(at, _)| at)
                        .collect();
                    assert!(!sizes.is_empty());
                    for at in sizes {
                        for side in [at + 8, at + 12] {
                            bomb[side..side + 4].copy_from_slice(&60_000u32.to_be_bytes());
                        }
                    }
                    fs::write(hostile.join("bomb.heic"), bomb).unwrap();
                }
            }
        }
    }
    let paths: Vec<_> = names(&hostile)
        .iter()
        .map(|name| hostile.join(name))
        .collect();
    let mut wrong = Vec::new();
    for (set, tools) in tool_sets() {
        let Some(job) = image_job(&tools) else {
            eprintln!("{set}: no image conversion");
            continue;
        };
        if good.exists() {
            accept(&tools, set, &job, &good);
        }
        wrong.extend(refuse(&tools, set, &job, &paths));
    }
    match server.accept() {
        Err(err) if err.kind() == ErrorKind::WouldBlock => (),
        other => wrong.push(format!("something connected: {other:?}")),
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
