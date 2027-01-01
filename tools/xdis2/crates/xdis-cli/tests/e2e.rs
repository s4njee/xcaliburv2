//! `xdis2 job add` and `xdis2 job run` end to end, on fake tools (tests/fakes/fake.py): an
//! interlaced episode with 5.1 audio and PGS subtitles is planned, encoded in chunks, OCRed,
//! joined, checked and published; failures, signals and reruns go on from verified work.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "fakes/mixed_faults.rs"]
mod mixed_faults;

/// When a test gives up on something that should come within seconds. Agents sync their state to
/// disk, which a busy CI machine can make very slow, so this bounds a hang and measures nothing.
const PATIENCE: Duration = Duration::from_secs(120);

const EPISODE: &str = "The.Test.Show.S01E02.Pilot.1080i.BluRay.mkv";

struct Fixture {
    dir: tempfile::TempDir,
}

/// Another test's fork can briefly hold a program open for writing after it was copied here, and
/// until that process starts its own program this one is "text file busy". Once it has run it
/// stays runnable.
fn await_executable(program: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Err(error) = Command::new(program).arg("-version").output() {
        assert!(
            error.kind() == std::io::ErrorKind::ExecutableFileBusy && Instant::now() < deadline,
            "{}: {error}",
            program.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let tools = root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let fake = tools.join("fake.py");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake.py"),
            &fake,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        await_executable(&fake);
        for name in ["ffmpeg", "ffprobe", "vspipe", "ocr-python"] {
            std::os::unix::fs::symlink(&fake, tools.join(name)).unwrap();
        }
        let t = |n: &str| tools.join(n).display().to_string();
        std::fs::write(
            root.join("xdis2.toml"),
            format!(
                "[tools]\nffmpeg = {:?}\nffprobe = {:?}\nvspipe = {:?}\nocr_python = {:?}\n\n\
                 [profile.test]\nvideo = {{ chunk_seconds = 5 }}\nsubtitles = {{ mode = \"tesseract\" }}\n",
                t("ffmpeg"),
                t("ffprobe"),
                t("vspipe"),
                t("ocr-python")
            ),
        )
        .unwrap();
        let src = root.join("library");
        std::fs::create_dir_all(&src).unwrap();
        // 375 interlaced frames: 750 after QTGMC, three chunks of up to 300.
        let media = json!({
            "streams": [
                {"codec_type": "video", "codec_name": "h264", "avg_frame_rate": "30000/1001", "field_order": "tt",
                 "pix_fmt": "yuv420p", "width": 1920, "height": 1080, "start_time": "0.000000", "packets": 375,
                 "color_range": "tv", "color_primaries": "bt709"},
                {"codec_type": "audio", "codec_name": "dts", "channels": 6, "channel_layout": "5.1(side)",
                 "tags": {"language": "eng"}},
                {"codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle", "tags": {"language": "eng", "title": "SDH"},
                 "disposition": {"hearing_impaired": 1}},
                {"codec_type": "subtitle", "codec_name": "subrip", "tags": {"language": "eng"}}
            ],
            "chapters": [{"time_base": "1/1000000000", "start": 0, "end": 12_500_000_000_i64}]
        });
        std::fs::write(src.join(EPISODE), media.to_string()).unwrap();
        Fixture { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn output(&self) -> PathBuf {
        self.root()
            .join("out")
            .join(EPISODE.replace(".mkv", ".av1.mkv"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let r = self.root();
        let mut c = Command::new(env!("CARGO_BIN_EXE_xdis2"));
        c.arg("--config")
            .arg(r.join("xdis2.toml"))
            .arg("--db")
            .arg(r.join("fleet.db"))
            .arg("--socket")
            .arg(r.join("sock/xdis2.sock"));
        c.args(args);
        for (k, _) in std::env::vars() {
            if k.starts_with("XCAL_") || k.starts_with("XDIS2_FAKE") {
                c.env_remove(k);
            }
        }
        c.env("HOME", r.join("home"))
            .env("XDG_CACHE_HOME", r.join("home/.cache"))
            .env("XDG_DATA_HOME", r.join("home/.local/share"))
            .env("XDG_RUNTIME_DIR", r.join("run"));
        c.env("XDG_STATE_HOME", r.join("home/.state"))
            .env("XDG_CONFIG_HOME", r.join("home/.config"));
        c.env("XDIS2_FAKE_LOG", r.join("fake.log"));
        c
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = self.command(args);
        c.envs(env.iter().copied());
        let out = c.output().unwrap();
        eprintln!(
            "$ xdis2 {}\n{}{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn add(&self) {
        let src = self.root().join("library");
        let out = self.root().join("out");
        let o = self.run(
            &[
                "job",
                "add",
                src.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
                "-p",
                "test",
                "-q",
                "tv",
            ],
            &[],
        );
        assert_eq!(o.status.code(), Some(0));
    }

    fn job_run(&self, env: &[(&str, &str)]) -> Output {
        let scratch = self.root().join("scratch");
        self.run(
            &[
                "job",
                "run",
                "1",
                "--local",
                "--slots",
                "2",
                "--min-free-mib",
                "0",
                "--every",
                "1",
                "--scratch",
                scratch.to_str().unwrap(),
            ],
            env,
        )
    }

    fn show(&self) -> Value {
        let o = self.run(&["job", "show", "1", "--json"], &[]);
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.root().join("fake.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn probe(&self, path: &Path) -> Value {
        let o = Command::new(self.root().join("tools/ffprobe"))
            .args([
                "-v",
                "error",
                "-count_packets",
                "-show_streams",
                "-show_chapters",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap();
        serde_json::from_slice(&o.stdout).unwrap()
    }
}

#[test]
fn plans_encodes_and_publishes_an_episode() {
    let f = Fixture::new();
    let src = f.root().join("library");
    let out = f.root().join("out");
    let plan = f.run(
        &[
            "plan",
            src.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
            "-p",
            "test",
        ],
        &[],
    );
    assert_eq!(plan.status.code(), Some(0));
    let text = String::from_utf8_lossy(&plan.stdout);
    assert!(text.starts_with("The Test Show  →"), "{text}");
    assert!(
        text.contains("1080i → 1080p59.94 QTGMC, 3 chunks, Opus 512k 5.1, OCR eng + copy subrip"),
        "{text}"
    );

    f.add();
    let o = f.job_run(&[]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).trim(),
        f.output().display().to_string()
    );

    let p = f.probe(&f.output());
    let streams = p["streams"].as_array().unwrap();
    let kinds: Vec<&str> = streams
        .iter()
        .map(|s| s["codec_name"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["av1", "opus", "subrip", "subrip"]);
    assert_eq!(streams[0]["nb_read_packets"], "750");
    assert_eq!(streams[0]["avg_frame_rate"], "60000/1001");
    // The chunks have no primaries (Y4M frames carry none); the mux puts the source's back.
    assert_eq!(
        [&streams[0]["color_range"], &streams[0]["color_primaries"]],
        [&json!("tv"), &json!("bt709")]
    );
    assert_eq!(p["chapters"].as_array().unwrap().len(), 1);

    let show = f.show();
    assert_eq!(show["state"], "published");
    assert!(
        show["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["state"] == "verified")
    );
    let mut log = f.log();
    log.sort();
    assert_eq!(
        log,
        [
            "audio",
            "encode 00000.partial.mkv job=1",
            "encode 00001.partial.mkv job=1",
            "encode 00002.partial.mkv job=1",
            "index",
            "mux",
            "ocr subtitle-0.en.sup"
        ]
    );
    // The scratch is gone, and no part file was left beside the output.
    assert!(!f.root().join("scratch/xdis2/jobs/1").exists());
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);

    // A second run finds it published and does nothing.
    let again = f.job_run(&[]);
    assert_eq!(again.status.code(), Some(0));
    assert_eq!(f.log().len(), 7);
    // Adding the same file again finds the job.
    f.add();
    assert_eq!(
        f.run(&["job", "list", "--json"], &[])
            .stdout
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .count(),
        1
    );
}

#[test]
fn refuses_variable_presentation_timing_even_at_the_same_average_rate() {
    let f = Fixture::new();
    let input = f.root().join("library").join(EPISODE);
    let out = f.root().join("out");
    let mut source: Value = serde_json::from_slice(&std::fs::read(&input).unwrap()).unwrap();
    let video = &mut source["streams"][0];
    video["field_order"] = "progressive".into();
    video["avg_frame_rate"] = "25/1".into();
    video["packets"] = 4.into();
    video["test_pts"] = json!([0, 80, 40, 120]);
    std::fs::write(&input, source.to_string()).unwrap();
    let args = [
        input.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "-p",
        "test",
    ];
    assert!(
        f.run(&[&["plan"][..], &args].concat(), &[])
            .status
            .success()
    );

    source["streams"][0]["test_pts"] = json!([0, 80, 20, 120]);
    std::fs::write(&input, source.to_string()).unwrap();
    let rejected = f.run(&[&["job", "add"][..], &args].concat(), &[]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("variable frame rate"));
    assert!(!f.root().join("fleet.db").exists());
}

#[test]
fn prepares_every_recipe_and_keeps_the_titles_separate() {
    let f = Fixture::new();
    let root = f.root();
    let recipes = ["first.toml", "second.toml"].map(|name| root.join(name));
    let write_recipe = |index: usize, name: &str, folder: &str| {
        std::fs::write(
            &recipes[index],
            format!(
                "name = {name:?}\ninput = [{:?}]\noutput = {folder:?}\nprofile = \"test\"\n",
                format!("library/{EPISODE}")
            ),
        )
        .unwrap();
    };
    write_recipe(0, "First title", "first-output");
    write_recipe(1, "Second title", "first-output");
    let paths = recipes.each_ref().map(|path| path.to_str().unwrap());
    let add = ["job", "add", paths[0], paths[1]];
    let rejected = f.run(&add, &[]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("another planned file publishes"));
    assert!(!root.join("fleet.db").exists());

    write_recipe(1, "Second title", "second-output");
    let plan = f.run(&["plan", "--json", paths[0], paths[1]], &[]);
    assert!(plan.status.success());
    assert_eq!(String::from_utf8_lossy(&plan.stdout).lines().count(), 2);
    assert!(f.run(&add, &[]).status.success());
    let jobs = xdis_store::Store::open(&root.join("fleet.db"))
        .unwrap()
        .jobs(None)
        .unwrap();
    assert_eq!(
        jobs.iter()
            .map(|job| job.title.as_str())
            .collect::<Vec<_>>(),
        ["First title", "Second title"]
    );
    assert_ne!(jobs[0].title_id, jobs[1].title_id);
    assert_ne!(jobs[0].spec.output, jobs[1].spec.output);
}

#[test]
fn a_failing_chunk_fails_the_job_and_a_rerun_keeps_verified_chunks() {
    let f = Fixture::new();
    f.add();
    let o = f.job_run(&[("XDIS2_FAKE_FAIL", "00001.partial")]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("broken frame"));
    let error = f.show()["error"].as_str().unwrap().to_string();
    assert_eq!(error.matches("broken frame").count(), 1, "{error}");
    let show = f.show();
    assert_eq!(show["state"], "failed");
    let chunk1 = show["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["kind"] == "encode" && t["ordinal"] == 1)
        .unwrap()
        .clone();
    assert_eq!(
        (chunk1["state"].as_str(), chunk1["attempts"].as_i64()),
        (Some("failed"), Some(2))
    );
    assert!(!f.output().exists());

    let renamed = f.root().join("out/revised.mkv");
    let old_identity = show["identity"].clone();
    assert!(
        f.run(&["job", "rename", "1", "revised.mkv"], &[])
            .status
            .success()
    );
    assert_eq!(f.show()["identity"], old_identity);
    let o = f.job_run(&[]);
    assert_eq!(o.status.code(), Some(0));
    let encodes = |n: &str| {
        f.log()
            .iter()
            .filter(|l| *l == &format!("encode {n}.partial.mkv job=1"))
            .count()
    };
    assert_eq!(
        (encodes("00000"), encodes("00001"), encodes("00002")),
        (1, 3, 1)
    );
    assert!(renamed.exists());
    assert!(!f.output().exists());
}

/// ExFAT and many network disks have no hard links, and keep the time of a file less exactly.
/// `XDIS2_TEST_DISK` names a folder on a real one.
#[test]
fn an_episode_is_published_where_there_are_no_hard_links() {
    let f = Fixture::new();
    let disk = std::env::var_os("XDIS2_TEST_DISK").map(PathBuf::from);
    let env: &[(&str, &str)] = match disk {
        Some(_) => &[],
        None => &[("XDIS2_TEST_NO_LINKS", "1")],
    };
    let disk = disk.unwrap_or_else(|| f.root().to_owned());
    let (scratch, out) = (disk.join("scratch"), disk.join("out"));
    let library = f.root().join("library");
    let add = [
        "job",
        "add",
        library.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "-p",
        "test",
    ];
    assert_eq!(f.run(&add, env).status.code(), Some(0));
    let mut run = vec!["job", "run", "1", "--local", "--min-free-mib", "0"];
    run.extend(["--scratch", scratch.to_str().unwrap()]);
    assert_eq!(f.run(&run, env).status.code(), Some(0));
    assert_eq!(f.show()["state"], "published");
    let name = EPISODE.replace(".mkv", ".av1.mkv");
    assert_eq!(f.probe(&out.join(&name))["streams"][0]["codec_name"], "av1");
    // macOS adds files of its own on such a disk, with names that begin with "._".
    let mut left: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("._"))
        .collect();
    left.sort();
    assert_eq!(left, [name]);
}

#[test]
fn publication_reconciles_every_durable_checkpoint() {
    use xdis_core::JobState;
    use xdis_fleet::publish::{publish, recover};
    use xdis_pipeline::files::{hash_file, link_no_replace, part_path, remove_durably};
    use xdis_store::{Intent, Store};

    let f = Fixture::new();
    f.add();
    let db = f.root().join("fleet.db");
    let mut store = Store::open(&db).unwrap();
    let template = store.job(1).unwrap();
    let mux = f.root().join("verified-mux");
    std::fs::write(&mux, b"verified mux").unwrap();
    let (size, xxh3) = hash_file(&mux).unwrap();
    for checkpoint in [
        "part",
        "intent",
        "named",
        "link",
        "cleaned",
        "published",
        "corrupt",
        "occupied",
    ] {
        let out = f.root().join(checkpoint);
        std::fs::create_dir(&out).unwrap();
        let target = out.join("episode.mkv");
        let part = part_path(&target);
        let mut spec = template.spec.clone();
        spec.output = target.clone();
        let job = store
            .add_job(template.title_id, &spec, checkpoint, &template.video_key)
            .unwrap()
            .id();
        store.set_job_state(job, JobState::Open, None).unwrap();
        store.set_job_state(job, JobState::Muxing, None).unwrap();
        std::fs::copy(&mux, &part).unwrap();
        if checkpoint != "part" {
            store
                .begin_publish(&Intent {
                    job,
                    part: part.clone(),
                    target: target.clone(),
                    size,
                    xxh3: xxh3.clone(),
                })
                .unwrap();
        }
        if checkpoint == "named" {
            // Without hard links, an empty file takes the name first.
            std::fs::write(&target, b"").unwrap();
        }
        if matches!(checkpoint, "link" | "cleaned" | "published") {
            link_no_replace(&part, &target).unwrap();
        }
        if matches!(checkpoint, "cleaned" | "published") {
            remove_durably(&part).unwrap();
        }
        if checkpoint == "published" {
            store.finish_publish(job).unwrap();
        }
        if checkpoint == "cleaned" {
            store
                .set_job_state(
                    job,
                    JobState::Failed,
                    Some("interrupted before ledger commit"),
                )
                .unwrap();
        }
        if checkpoint == "corrupt" {
            std::fs::write(&part, b"partial data").unwrap();
        }
        if checkpoint == "occupied" {
            std::fs::write(&target, b"keep this file").unwrap();
        }
        drop(store);
        store = Store::open(&db).unwrap();
        let recovery = recover(&mut store, job);
        match checkpoint {
            "part" | "corrupt" => {
                assert_eq!(recovery.unwrap(), None);
                assert_eq!(publish(&mut store, job, &spec, &mux).unwrap(), target);
            }
            "occupied" => {
                assert!(recovery.is_err());
                assert_eq!(std::fs::read(&target).unwrap(), b"keep this file");
                assert!(store.receipt(job).unwrap().is_none());
                assert!(!part.exists());
                continue;
            }
            "published" => assert_eq!(recovery.unwrap(), None),
            _ => assert_eq!(recovery.unwrap().as_ref(), Some(&target)),
        }
        assert_eq!(store.receipt(job).unwrap(), Some((size, xxh3.clone())));
        assert_eq!(hash_file(&target).unwrap(), (size, xxh3.clone()));
        assert!(!part.exists());
        assert_eq!(recover(&mut store, job).unwrap(), None);
        let publishes = store
            .events(0, 1_000)
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.job == Some(job) && event.kind == "job" && event.body["state"] == "published"
            })
            .count();
        assert_eq!(publishes, 1, "checkpoint {checkpoint}");
    }
    assert!(store.intents().unwrap().is_empty());
}

#[test]
fn a_signal_stops_the_job_and_a_rerun_finishes_it() {
    let f = Fixture::new();
    f.add();
    let scratch = f.root().join("scratch");
    let mut child = f
        .command(&[
            "job",
            "run",
            "1",
            "--local",
            "--slots",
            "1",
            "--min-free-mib",
            "0",
            "--scratch",
            scratch.to_str().unwrap(),
        ])
        .env("XDIS2_FAKE_DELAY", "0.5")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Wait for the first chunk to be verified, then stop.
    let started = Instant::now();
    let chunk0 = scratch.join("xdis2/jobs/1/chunks/00000.mkv");
    while !chunk0.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "chunk 0 never finished"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(20));
    assert_eq!(f.show()["state"], "stopped");
    assert!(!f.output().exists());
    // The chunk being encoded was cancelled: no partial is left running or published.
    let before = f
        .log()
        .iter()
        .filter(|l| l.starts_with("encode 00000"))
        .count();

    let o = f.job_run(&[]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(
        f.log()
            .iter()
            .filter(|l| l.starts_with("encode 00000"))
            .count(),
        before,
        "chunk 0 was encoded again"
    );
    assert!(f.output().exists());
}

#[test]
fn refuses_to_publish_over_a_file_it_did_not_make() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.root().join("out")).unwrap();
    std::fs::write(f.output(), "someone else's").unwrap();
    let src = f.root().join("library");
    let out = f.root().join("out");
    let o = f.run(
        &[
            "job",
            "add",
            src.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
            "-p",
            "test",
        ],
        &[],
    );
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(
        std::fs::read_to_string(f.output()).unwrap(),
        "someone else's"
    );
    assert_eq!(f.run(&["job", "show", "1"], &[]).status.code(), Some(66));
}

#[test]
fn a_missing_file_folder_or_recipe_is_not_found() {
    let f = Fixture::new();
    let there = f.root().join("library").display().to_string();
    let out = f.root().join("out").display().to_string();
    let gone = f.root().join("gone").display().to_string();
    let recipe = format!("{gone}.toml");
    for command in ["plan", "add"] {
        for inputs in [&[&there, &gone, "-o", &out][..], &[&recipe]] {
            let o = f.run(&[&[command][..], inputs].concat(), &[]);
            assert_eq!(o.status.code(), Some(66), "{command} {inputs:?}");
            let told = String::from_utf8_lossy(&o.stderr);
            assert!(
                told.contains("gone") && told.contains("not found"),
                "{told}"
            );
        }
    }
    assert_eq!(f.run(&["job", "show", "1"], &[]).status.code(), Some(66));
}

#[test]
fn a_changed_source_fails_the_job() {
    let f = Fixture::new();
    f.add();
    let src = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_str(&std::fs::read_to_string(&src).unwrap()).unwrap();
    media["streams"][0]["packets"] = json!(376);
    std::fs::write(&src, media.to_string()).unwrap();
    let o = f.job_run(&[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("has changed"));
    assert!(f.log().is_empty());
}

#[test]
fn the_runtime_manifest_is_stable() {
    let f = Fixture::new();
    let tools = f.root().join("tools");
    let a = f.run(
        &["runtime", "manifest", tools.to_str().unwrap(), "--json"],
        &[],
    );
    let b = f.run(
        &["runtime", "manifest", tools.to_str().unwrap(), "--json"],
        &[],
    );
    let (a, b): (Value, Value) = (
        serde_json::from_slice(&a.stdout).unwrap(),
        serde_json::from_slice(&b.stdout).unwrap(),
    );
    assert_eq!(a["fingerprint"], b["fingerprint"]);
    assert_eq!(a["files"].as_array().unwrap().len(), 5);
    std::fs::write(tools.join("extra"), "x").unwrap();
    let c: Value = serde_json::from_slice(
        &f.run(
            &["runtime", "manifest", tools.to_str().unwrap(), "--json"],
            &[],
        )
        .stdout,
    )
    .unwrap();
    assert_ne!(a["fingerprint"], c["fingerprint"]);
}

struct AgentSession {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    replies: std::sync::mpsc::Receiver<xdis_wire::AgentReply>,
}

impl AgentSession {
    fn open(f: &Fixture) -> Self {
        let mut child = f
            .command(&["agent", "--stdio", "--host", "worker", "--scratch"])
            .arg(f.root().join("remote"))
            // An encode must not end before the test has seen it run, however slow the disk is.
            .env("XDIS2_FAKE_HOLD", f.root().join("finish"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let (send, replies) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(reply)) = xdis_wire::read(&mut stdout) {
                if send.send(reply).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            replies,
        }
    }

    fn send(&mut self, request: xdis_wire::AgentRequest) {
        xdis_wire::write(self.input.as_mut().unwrap(), &request).unwrap();
    }

    fn receive(&self, condition: impl Fn(&xdis_wire::AgentReply) -> bool) -> xdis_wire::AgentReply {
        let deadline = Instant::now() + PATIENCE;
        let mut seen = Vec::new();
        loop {
            let reply = self
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!("the awaited reply did not come ({error}); others: {seen:?}")
                });
            assert!(
                !matches!(reply, xdis_wire::AgentReply::Error { .. }),
                "{reply:?}"
            );
            if condition(&reply) {
                return reply;
            }
            // A lease that has ended says nothing more.
            assert!(
                !matches!(
                    reply,
                    xdis_wire::AgentReply::Done { .. }
                        | xdis_wire::AgentReply::Failed { .. }
                        | xdis_wire::AgentReply::Cancelled { .. }
                ),
                "the lease ended before the awaited reply: {reply:?}; others: {seen:?}"
            );
            if !matches!(reply, xdis_wire::AgentReply::Stats { .. }) {
                seen.push(reply);
            }
        }
    }

    fn close(mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "agent exited with {status}");
                return;
            }
            assert!(Instant::now() < deadline, "agent did not end on EOF");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs CPU affinity")]
fn agent_rejoins_a_detached_encode_and_reports_a_verified_manifest() {
    use xdis_wire::{
        AgentReply as Reply, AgentRequest as Request, Assignment, Lease, LeaseState, Limits,
        Signal, Task, VERSION,
    };

    let f = Fixture::new();
    f.add();
    let spec = xdis_store::Store::open(&f.root().join("fleet.db"))
        .unwrap()
        .job(1)
        .unwrap()
        .spec;
    let staged = f.root().join("remote/source.mkv");
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::hard_link(&spec.source, &staged).unwrap();
    let assign = |lease, task| Request::Assign {
        assignment: Box::new(Assignment {
            lease,
            task,
            source: staged.clone(),
            spec: spec.clone(),
        }),
    };
    let index = Lease {
        job: 1,
        task: 1,
        epoch: 1,
    };
    let encode = Lease {
        job: 1,
        task: 2,
        epoch: 1,
    };
    let mut first = AgentSession::open(&f);
    first.send(Request::Hello { version: VERSION });
    let hello = first.receive(|r| matches!(r, Reply::Hello { .. }));
    assert!(
        matches!(hello, Reply::Hello { facts, leases, .. } if leases.is_empty() && facts.ffmpeg_version.as_deref() == Some("n9.1-fake"))
    );
    first.receive(|reply| {
        matches!(reply, Reply::Stats { stats }
        if stats.scratch_free_bytes.is_some()
            && stats.mem_available_mib.is_some()
            && stats.host.as_ref().is_some_and(|host| !host.cpus.is_empty()))
    });
    first.send(Request::SetLimits {
        limits: Limits {
            min_free_mib: u64::MAX,
            ..Limits::default()
        },
    });
    first.receive(|r| matches!(r, Reply::LimitsSet { .. }));
    first.send(assign(index, Task::Index));
    first.receive(|r| matches!(r, Reply::Refused { lease, .. } if *lease == index));
    first.send(Request::SetLimits {
        limits: Limits {
            cores: Some(1),
            ..Limits::default()
        },
    });
    first.receive(|r| matches!(r, Reply::LimitsSet { cpus: Some(cpus), .. } if !cpus.is_empty()));
    first.send(assign(index, Task::Index));
    first.receive(|r| matches!(r, Reply::Done { lease, manifest: None } if *lease == index));
    let chunk = spec.decision.chunks[0].clone();
    first.send(assign(encode, Task::Encode(chunk.clone())));
    first.receive(|r| matches!(r, Reply::Progress { lease, progress } if *lease == encode && progress.frames > 0));
    first.send(Request::Signal {
        lease: encode,
        signal: Signal::Pause,
    });
    first.receive(|r| matches!(r, Reply::ControlAccepted { lease } if *lease == encode));
    first.close();

    // Model an in-flight lease from the previous agent version during a rolling upgrade.
    let registry = f.root().join("remote/xdis2/agent");
    let task_file = registry.join("tasks.json");
    let record_for = |r: &&mut Value| r["lease"]["task"] == encode.task;
    {
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(registry.join("tasks.lock"))
            .unwrap();
        lock.lock().unwrap();
        let mut records: Vec<Value> =
            serde_json::from_slice(&std::fs::read(&task_file).unwrap()).unwrap();
        records
            .iter_mut()
            .find(record_for)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("instance");
        xdis_pipeline::files::write_atomic(&task_file, &serde_json::to_vec(&records).unwrap())
            .unwrap();
    }

    let mut second = AgentSession::open(&f);
    second.send(Request::Hello { version: VERSION });
    let hello = second.receive(|r| matches!(r, Reply::Hello { .. }));
    assert!(
        matches!(hello, Reply::Hello { leases, .. } if leases.iter().any(|r| r.lease == encode && r.state == LeaseState::Running))
    );
    let mut records: Vec<Value> =
        serde_json::from_slice(&std::fs::read(&task_file).unwrap()).unwrap();
    assert!(records.iter_mut().find(record_for).unwrap()["instance"].is_object());
    second.send(assign(encode, Task::Encode(chunk)));
    second.send(Request::Signal {
        lease: encode,
        signal: Signal::Resume,
    });
    std::fs::write(f.root().join("finish"), "").unwrap();
    let finished = second.receive(|r| matches!(r, Reply::Done { lease, .. } if *lease == encode));
    let Reply::Done {
        manifest: Some(manifest),
        ..
    } = finished
    else {
        panic!("missing manifest")
    };
    assert_eq!(
        xdis_pipeline::files::hash_file(&manifest.path).unwrap(),
        (manifest.size, manifest.xxh3)
    );
    assert_eq!(
        f.log()
            .iter()
            .filter(|entry| entry.starts_with("encode"))
            .count(),
        1
    );
    second.send(Request::Release { job: 1 });
    second.receive(|r| matches!(r, Reply::Released { job: 1 }));
    assert!(!manifest.path.exists());
    second.close();
}

/// G15.1 and G15.3: new limits reach every process of an encode that runs already.
#[test]
fn live_limits_reach_a_running_encode() {
    use xdis_wire::{
        AgentReply as Reply, AgentRequest as Request, Assignment, Lease, Limits, Task, VERSION,
    };
    let linux = cfg!(target_os = "linux");
    let f = Fixture::new();
    f.add();
    let spec = xdis_store::Store::open(&f.root().join("fleet.db"))
        .unwrap()
        .job(1)
        .unwrap()
        .spec;
    let mut agent = AgentSession::open(&f);
    agent.send(Request::Hello { version: VERSION });
    agent.receive(|r| matches!(r, Reply::Hello { facts, .. } if facts.live_limits));
    for (id, task) in [
        (1, Task::Index),
        (2, Task::Encode(spec.decision.chunks[0].clone())),
    ] {
        let lease = Lease {
            job: 1,
            task: id,
            epoch: 1,
        };
        agent.send(Request::Assign {
            assignment: Box::new(Assignment {
                lease,
                task,
                source: spec.source.clone(),
                spec: spec.clone(),
            }),
        });
        agent.receive(|r| match r {
            Reply::Done { lease: l, .. } => *l == lease && id == 1,
            Reply::Progress { lease: l, .. } => *l == lease && id == 2,
            _ => false,
        });
    }
    // The encoder writes under this test's own folder. Each with its nice value and its CPUs.
    let encoders = || -> Vec<(i32, String)> {
        let table = Command::new("ps")
            .args(["-axww", "-o", "pid=,nice=,command="])
            .output()
            .unwrap();
        String::from_utf8(table.stdout)
            .unwrap()
            .lines()
            .filter(|line| {
                line.contains("chunks/00000") && line.contains(f.root().to_str().unwrap())
            })
            .map(|line| {
                let mut words = line.split_whitespace();
                let pid = words.next().unwrap();
                let nice = words.next().unwrap().parse().unwrap();
                let status = std::fs::read_to_string(format!("/proc/{pid}/status"));
                let cpus = status
                    .unwrap_or_default()
                    .lines()
                    .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                (nice, cpus)
            })
            .collect()
    };
    let before = encoders();
    assert!(
        !before.is_empty() && before.iter().all(|(nice, _)| *nice < 19),
        "{before:?}"
    );
    agent.send(Request::SetLimits {
        limits: Limits {
            choice: linux.then(|| "1".into()),
            yields: true,
            ..Limits::default()
        },
    });
    let Reply::LimitsSet { cpus, .. } =
        agent.receive(|r| matches!(r, Reply::LimitsSet { .. } | Reply::LimitsRejected { .. }))
    else {
        panic!("the agent rejected the limits");
    };
    let now = encoders();
    assert_eq!(now.len(), before.len());
    assert!(now.iter().all(|(nice, _)| *nice == 19), "{now:?}");
    if linux {
        let cpus: Vec<_> = cpus.unwrap().into_iter().map(usize::from).collect();
        let list = x_hosts::cpus::list(&cpus);
        assert!(now.iter().all(|(_, cpus)| *cpus == list), "{list}: {now:?}");
        // And back: every CPU again.
        agent.send(Request::SetLimits {
            limits: Limits {
                yields: true,
                ..Limits::default()
            },
        });
        agent.receive(|r| matches!(r, Reply::LimitsSet { cpus: None, .. }));
        assert_eq!(encoders()[0].1, before[0].1);
    }
    std::fs::write(f.root().join("finish"), "").unwrap();
    agent.receive(|r| matches!(r, Reply::Done { lease, .. } if lease.task == 2));
    agent.close();
}

#[test]
fn a_reconnected_agent_can_cancel_a_running_lease() {
    use xdis_wire::{
        AgentReply as Reply, AgentRequest as Request, Assignment, Lease, Task, VERSION,
    };

    let f = Fixture::new();
    f.add();
    let spec = xdis_store::Store::open(&f.root().join("fleet.db"))
        .unwrap()
        .job(1)
        .unwrap()
        .spec;
    let index = Lease {
        job: 1,
        task: 1,
        epoch: 1,
    };
    let encode = Lease {
        job: 1,
        task: 2,
        epoch: 1,
    };
    let assign = |lease, task| Request::Assign {
        assignment: Box::new(Assignment {
            lease,
            task,
            source: spec.source.clone(),
            spec: spec.clone(),
        }),
    };
    let mut first = AgentSession::open(&f);
    first.send(Request::Hello { version: VERSION });
    first.receive(|r| matches!(r, Reply::Hello { .. }));
    first.send(assign(index, Task::Index));
    first.receive(|r| matches!(r, Reply::Done { lease, .. } if *lease == index));
    first.send(assign(
        encode,
        Task::Encode(spec.decision.chunks[0].clone()),
    ));
    first.receive(|r| matches!(r, Reply::Progress { lease, .. } if *lease == encode));
    // An abruptly killed stdio process has no way to signal its detached children.
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    let mut second = AgentSession::open(&f);
    second.send(Request::Hello { version: VERSION });
    second.receive(|r| matches!(r, Reply::Hello { .. }));
    second.send(Request::Cancel { lease: encode });
    second.receive(|r| matches!(r, Reply::Cancelled { lease } if *lease == encode));
    assert!(
        !f.root()
            .join("remote/xdis2/jobs/1/chunks/00000.mkv")
            .exists()
    );
    second.close();
}

struct FleetFixture {
    fixture: Fixture,
    hosts: PathBuf,
    ssh: PathBuf,
}

impl FleetFixture {
    fn new() -> Self {
        let this = Self::empty();
        this.fixture.add();
        this
    }

    fn empty() -> Self {
        use std::io::Write;
        let fixture = Fixture::new();
        let hosts = fixture.root().join("hosts.toml");
        let ssh = fixture.root().join("ssh");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/ssh.py"),
            &ssh,
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        await_executable(&ssh);
        let mut text = String::from("[[host]]\nname = \"here\"\nroles = [\"xdis\"]\n");
        for host in ["north", "south"] {
            let scratch = fixture.root().join(host).display().to_string();
            let executable = env!("CARGO_BIN_EXE_xdis2");
            text.push_str(&format!("\n[[host]]\nname = {host:?}\nssh = {host:?}\nroles = [\"xdis\"]\n[host.xdis]\nscratch = {scratch:?}\nslots = 1\nagent = {executable:?}\nxs = {executable:?}\n"));
        }
        std::fs::write(&hosts, text).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fixture.root().join("xdis2.toml"))
            .unwrap();
        writeln!(file, "\n[queue.tv]\nhosts = [\"north\", \"south\"]\n").unwrap();
        Self {
            fixture,
            hosts,
            ssh,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = self.fixture.command(args);
        cmd.env("XCAL_HOSTS", &self.hosts)
            .env("XCAL_SSH", &self.ssh)
            // Every stand-in host gets the same pinned fake runtime configuration.
            .env("XCAL_XDIS2_CONFIG", self.fixture.root().join("xdis2.toml"))
            .env("XDIS2_FAKE_DELAY", "1.2");
        cmd
    }

    fn daemon(&self) -> DaemonProcess {
        self.daemon_with(|_| {})
    }

    fn daemon_with(&self, configure: impl FnOnce(&mut Command)) -> DaemonProcess {
        let root = self.fixture.root();
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("daemon.log"))
            .unwrap();
        let mut cmd = self.command(&["daemon", "--min-free-mib", "0", "--scratch"]);
        cmd.arg(root.join("fleet-scratch"));
        configure(&mut cmd);
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let mut process = DaemonProcess(Some(child));
        let deadline = Instant::now() + PATIENCE;
        loop {
            if std::os::unix::net::UnixStream::connect(root.join("sock/xdis2.sock")).is_ok() {
                break;
            }
            if process.0.as_mut().unwrap().try_wait().unwrap().is_some()
                || Instant::now() >= deadline
            {
                panic!("coordinator did not start: {}", self.diagnostics());
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        process
    }

    /// The coordinator's log and what the ledger says of its jobs.
    fn diagnostics(&self) -> String {
        use std::fmt::Write;
        let root = self.fixture.root();
        let mut text = std::fs::read_to_string(root.join("daemon.log")).unwrap_or_default();
        let db = root.join("fleet.db");
        let Some(store) = db
            .exists()
            .then(|| xdis_store::Store::open(&db).ok())
            .flatten()
        else {
            return text;
        };
        for job in store.jobs(None).unwrap_or_default() {
            let _ = writeln!(text, "job {}: {:?}", job.id, job.state);
            for task in store.tasks(job.id).unwrap_or_default() {
                let _ = writeln!(text, "  {task:?}");
            }
        }
        for event in store.events(0, 500).unwrap_or_default() {
            let _ = writeln!(text, "{event:?}");
        }
        text
    }
}

struct DaemonProcess(Option<std::process::Child>);
impl DaemonProcess {
    fn crash(&mut self) {
        let mut child = self.0.take().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}
impl Drop for DaemonProcess {
    fn drop(&mut self) {
        if self.0.is_some() {
            self.crash();
        }
    }
}

#[track_caller]
fn await_child(
    child: &mut std::process::Child,
    condition: impl Fn() -> bool,
    log: impl Fn() -> String,
) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if condition() {
            return;
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("condition was never reached\n{}", log());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn an_exhausted_capability_fails_the_fleet_job_and_can_be_retried() {
    let fleet = FleetFixture::new();
    let f = &fleet.fixture;
    let mut daemon = fleet.daemon_with(|command| {
        command.env("XDIS2_FAKE_NO_OCR_LANGUAGE", "1");
    });
    let db = f.root().join("fleet.db");
    let client = || fleet.command(&["job", "run", "1"]).spawn().unwrap();
    let runner = client();
    await_child(
        daemon.0.as_mut().unwrap(),
        || {
            xdis_store::Store::open(&db).unwrap().job(1).unwrap().state
                == xdis_core::JobState::Failed
        },
        || fleet.diagnostics(),
    );
    let result = runner.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(!f.output().exists());
    let store = || xdis_store::Store::open(&db).unwrap();
    let subs = store()
        .tasks(1)
        .unwrap()
        .into_iter()
        .find(|task| task.kind == xdis_core::TaskKind::Subs)
        .unwrap();
    assert_eq!(subs.attempts, 0);
    daemon.crash();

    let mut daemon = fleet.daemon();
    assert!(
        store().capability_failures().unwrap()[&subs.id]["here"].contains("no usable language")
    );
    let runner = client();
    await_child(
        daemon.0.as_mut().unwrap(),
        || f.output().exists(),
        || fleet.diagnostics(),
    );
    assert!(runner.wait_with_output().unwrap().status.success());
    assert!(store().capability_failures().unwrap().is_empty());
}

#[test]
fn monitor_reports_xsh_stats_independently_of_the_agent() {
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use xdis_wire::{FleetReply, FleetRequest, HostView, MonitorChange};

    let fleet = FleetFixture::empty();
    let root = fleet.fixture.root();
    let tool = root.join("xsh");
    let rows = root.join("peer-rows.json");
    std::fs::write(&rows, r#"[{"name":"north","reachable":true,"path":"direct"},{"name":"here","reachable":true,"path":"direct"}]"#).unwrap();
    let sample = x_hosts::stats::HostSample {
        host: x_hosts::stats::HostStats {
            cpus: vec![30, 60],
            allowed: vec![0],
            mem_total: 8 << 30,
            mem_available: 4 << 30,
            cpu_mhz: vec![1800, 2000],
            cores: 1,
            cores_total: 2,
            ..Default::default()
        },
        gpus: vec![x_hosts::stats::GpuStats {
            device: "Test GPU".into(),
            load_percent: Some(40),
            temp_c: Some(57.0),
            watts: Some(31.0),
            memory_used: None,
            memory_total: None,
        }],
    };
    let mut encoded = serde_json::to_vec(&sample).unwrap();
    encoded.push(b'\n');
    std::fs::write(root.join("sample.json"), encoded).unwrap();
    std::fs::write(
        &tool,
        r#"#!/bin/sh
case "$*" in
  'peers --json') exec cat "$XDIS2_TEST_PEERS/peer-rows.json" ;;
  'stats -- north')
    /bin/cat "$XDIS2_TEST_PEERS/sample.json"
    exec /bin/sleep 25 ;;
  *) exit 65 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _daemon = fleet.daemon_with(|command| {
        let paths = std::env::var_os("PATH").unwrap_or_default();
        command
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(root.to_owned()).chain(std::env::split_paths(&paths)),
                )
                .unwrap(),
            )
            .env("XCAL_SSH", "/bin/false")
            .env("XDIS2_TEST_PEERS", root);
    });

    let mut writer = UnixStream::connect(root.join("sock/xdis2.sock")).unwrap();
    writer.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut reader = BufReader::new(writer.try_clone().unwrap());
    xdis_wire::write(
        &mut writer,
        &FleetRequest::Hello {
            version: xdis_wire::VERSION,
        },
    )
    .unwrap();
    assert!(matches!(
        xdis_wire::read(&mut reader).unwrap(),
        Some(FleetReply::Hello { .. })
    ));
    xdis_wire::write(&mut writer, &FleetRequest::Subscribe { since: None }).unwrap();
    let Some(FleetReply::StreamSnapshot { snapshot }) = xdis_wire::read(&mut reader).unwrap()
    else {
        panic!("subscription did not start with a snapshot");
    };
    assert!(snapshot.state.hosts.values().all(|host| host.xsh.is_none()));
    let mut north = snapshot.state.hosts["north"].clone();
    let mut find_update = |condition: fn(&HostView) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "missing xsh host update");
            let Some(FleetReply::StreamUpdates { updates }) = xdis_wire::read(&mut reader).unwrap()
            else {
                panic!("subscription closed before the xsh host update");
            };
            for update in updates {
                match update.change {
                    MonitorChange::Host { host } if host.name == "north" => north = *host,
                    MonitorChange::Host { host } => {
                        assert!(
                            host.xsh.is_none(),
                            "peer observation leaked onto another host"
                        );
                    }
                    MonitorChange::Stats { host, stats } if host == "north" => north.stats = *stats,
                    _ => {}
                }
            }
            if condition(&north) {
                return north.clone();
            }
        }
    };
    let host = find_update(|host| {
        host.xsh
            .as_ref()
            .is_some_and(|peer| peer.reachable == Some(true))
    });
    assert_eq!(host.xsh.unwrap().path.as_deref(), Some("direct"));
    assert!(
        !host.online,
        "xsh reachability must not mark the agent online"
    );
    let host = find_update(|host| host.stats.host.is_some());
    let machine = host.stats.host.unwrap();
    assert_eq!(machine.cpus, sample.host.cpus);
    assert_eq!(machine.cpu_mhz, sample.host.cpu_mhz);
    assert!(machine.allowed.is_empty());
    assert_eq!(machine.cores, 2);
    assert_eq!(host.stats.gpus, sample.gpus);
    assert_eq!(host.stats.mem_available_mib, None);
    assert!(!host.online);

    let host = find_update(|host| host.stats.host.is_none());
    assert!(host.xsh.is_some(), "stale stats cleared peer reachability");
    assert!(host.stats.gpus.is_empty());

    let updated = rows.with_extension("new");
    std::fs::write(&updated, "[]").unwrap();
    std::fs::rename(updated, &rows).unwrap();
    let host = find_update(|host| host.xsh.is_none() && host.stats.host.is_none());
    assert!(!host.online);
}

#[test]
fn event_stream_replays_changes_reports_sensors_and_drops_expired_readers() {
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use xdis_wire::{FleetReply, FleetRequest, MonitorChange, MonitorRecord};

    let f = Fixture::new();
    let config = f.root().join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        r#"
[[sensor]]
host = "local"
command = ["/usr/bin/printf", "%s", '{"label":"Wall power","value":54.5,"unit":"W"}']
"#,
    );
    std::fs::write(config, text).unwrap();
    let log = f.root().join("event-daemon.log");
    let socket = f.root().join("sock/xdis2.sock");
    let mut fleet = DaemonProcess(Some(
        f.command(&["daemon", "--min-free-mib", "4096"])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    ));
    await_child(
        fleet.0.as_mut().unwrap(),
        || UnixStream::connect(&socket).is_ok(),
        || std::fs::read_to_string(&log).unwrap(),
    );
    let connect = |since| {
        let mut writer = UnixStream::connect(&socket).unwrap();
        writer.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut reader = BufReader::new(writer.try_clone().unwrap());
        xdis_wire::write(
            &mut writer,
            &FleetRequest::Hello {
                version: xdis_wire::VERSION,
            },
        )
        .unwrap();
        assert!(matches!(
            xdis_wire::read(&mut reader).unwrap(),
            Some(FleetReply::Hello { .. })
        ));
        xdis_wire::write(&mut writer, &FleetRequest::Subscribe { since }).unwrap();
        let Some(FleetReply::StreamSnapshot { snapshot }) = xdis_wire::read(&mut reader).unwrap()
        else {
            panic!("subscription did not start with a snapshot");
        };
        (reader, snapshot)
    };
    let (mut reader, initial) = connect(None);
    assert_eq!(initial.state.hosts["local"].slots, 2);
    assert_eq!(initial.state.hosts["local"].min_free_mib, 4096);
    assert!(f.run(&["fleet", "slots", "local=3"], &[]).status.success());
    let (mut saw_sensor, mut saw_slots, mut last) = (false, false, initial.seq);
    let deadline = Instant::now() + PATIENCE;
    while !saw_sensor || !saw_slots {
        assert!(
            Instant::now() < deadline,
            "the event stream never reported the updated host"
        );
        let Some(FleetReply::StreamUpdates { updates }) = xdis_wire::read(&mut reader).unwrap()
        else {
            panic!("subscriber stopped before it received updates");
        };
        for event in updates {
            assert!(event.seq > last);
            last = event.seq;
            let stats = match event.change {
                MonitorChange::Host { host } => {
                    saw_slots |= host.slots == 3;
                    Some(host.stats)
                }
                MonitorChange::Stats { stats, .. } => Some(*stats),
                _ => None,
            };
            saw_sensor |= stats.is_some_and(|stats| {
                stats.sensors.iter().any(|sensor| {
                    sensor.label == "Wall power" && sensor.value == 54.5 && sensor.unit == "W"
                })
            });
        }
    }
    let (mut resumed, snapshot) = connect(Some(initial.seq));
    assert_eq!(snapshot.replay_after, Some(initial.seq));
    assert_eq!(snapshot.state.hosts["local"].slots, 3);
    let Some(FleetReply::StreamUpdates { updates }) = xdis_wire::read(&mut resumed).unwrap() else {
        panic!("no replay")
    };
    assert!(updates.iter().any(|update| update.seq <= snapshot.seq));
    drop(resumed);
    let mut exported = DaemonProcess(Some(
        f.command(&["events", "--json", "--since", &last.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    ));
    let stdout = exported.0.as_mut().unwrap().stdout.take().unwrap();
    let first: MonitorRecord = xdis_wire::read(&mut BufReader::new(stdout))
        .unwrap()
        .unwrap();
    assert!(
        matches!(first, MonitorRecord::Snapshot { snapshot } if snapshot.replay_after == Some(last))
    );
    exported.crash();

    let mut store = xdis_store::Store::open(&f.root().join("fleet.db")).unwrap();
    let notice = json!({"message":"history retention test"});
    store
        .append_events((0..10_050).map(|_| ("log", None, &notice)))
        .unwrap();
    while xdis_wire::read::<FleetReply>(&mut reader)
        .unwrap()
        .is_some()
    {}
    assert!(f.run(&["fleet", "slots", "local=1"], &[]).status.success());
    let (_, fresh) = connect(Some(initial.seq));
    assert_eq!(fresh.replay_after, None);
    assert_eq!(fresh.state.hosts["local"].slots, 1);
    assert_eq!(fresh.recent.len(), 24);
}

/// The blocks of `docs/reference/events.md` in one language.
fn events_page(language: &str) -> Vec<String> {
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/events.md");
    let page = std::fs::read_to_string(page).unwrap();
    page.split(&format!("```{language}\n"))
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap().to_owned())
        .collect()
}

#[test]
fn the_scripts_of_the_events_page_follow_a_fleet() {
    use std::os::unix::process::CommandExt;
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let [finished, notices] = &events_page("python")[..] else {
        panic!("two scripts")
    };
    // `xdis2` on the PATH, with the test's own files.
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let plain = f.command(&[]);
    let words = std::iter::once(plain.get_program()).chain(plain.get_args());
    let words: Vec<_> = words
        .map(|word| format!("'{}'", word.to_str().unwrap()))
        .collect();
    let program = bin.join("xdis2");
    let text = format!("#!/bin/sh\nexec {} \"$@\"\n", words.join(" "));
    std::fs::write(&program, text).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    await_executable(&program);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    // In a group of its own, so that it can be stopped with the programs that it started.
    let start = |shell: &str| {
        let mut command = Command::new("sh");
        for (name, value) in plain.get_envs() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let child = command
            .args(["-c", shell])
            .env("PATH", &path)
            .current_dir(root)
            .process_group(0)
            .spawn()
            .unwrap();
        ProcessGroup(child)
    };
    std::fs::write(root.join("finished.py"), finished).unwrap();
    std::fs::write(root.join("notices.py"), notices).unwrap();

    let mut fleet = f.daemon();
    let daemon = fleet.0.as_mut().unwrap();
    let _finished = start("xdis2 events --json | python3 finished.py > finished.txt");
    let _all = start("xdis2 events --json > all.ndjson");
    let first = start("python3 notices.py");
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    await_child(
        daemon,
        || read("notices.ndjson").contains("north") && read("all.ndjson").contains("snapshot"),
        || f.diagnostics(),
    );
    // The second one is away while the episode is made.
    drop(first);
    let before = read("notices.ndjson");
    let mut client = f.command(&["job", "run", "1"]).spawn().unwrap();
    await_child(
        daemon,
        || read("finished.txt").contains("Finished: "),
        || f.diagnostics(),
    );
    client.wait().unwrap();
    let output = f.fixture.output().display().to_string();
    assert_eq!(read("finished.txt"), format!("Finished: {output}\n"));
    assert!(!before.contains("\"published\""));
    let _second = start("python3 notices.py");
    await_child(
        daemon,
        || read("notices.ndjson").contains("\"published\""),
        || f.diagnostics(),
    );
    let after = read("notices.ndjson");
    assert!(after.starts_with(&before));
    let numbers: Vec<i64> = after
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["seq"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");

    // The page's shortened records have no field that a real one has not.
    let kind = |record: &Value| {
        let part = |name: &str| record[name].as_str().unwrap_or_default().to_owned();
        (part("event"), part("kind"), part("category"))
    };
    let all = read("all.ndjson");
    let real: Vec<Value> = all
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for line in events_page("json")[0].lines() {
        let example: Value = serde_json::from_str(line).unwrap();
        let mut same = real.iter().filter(|r| kind(r) == kind(&example)).peekable();
        if same.peek().is_some() {
            assert!(same.any(|real| has_fields_of(real, &example)), "{line}");
            seen.insert(kind(&example));
        }
    }
    assert!(seen.len() >= 9, "{seen:?}");
}

fn has_fields_of(real: &Value, example: &Value) -> bool {
    match (real, example) {
        (Value::Object(real), Value::Object(example)) => example.iter().all(|(name, value)| {
            real.get(name)
                .is_some_and(|real| has_fields_of(real, value))
        }),
        (Value::Array(real), Value::Array(example)) => {
            let first = example.first();
            first.is_none_or(|first| real.iter().any(|real| has_fields_of(real, first)))
        }
        _ => true,
    }
}

struct ProcessGroup(std::process::Child);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        let group = format!("-{}", self.0.id());
        let _ = Command::new("kill").args(["-KILL", "--", &group]).status();
        let _ = self.0.wait();
    }
}

#[test]
fn isolated_xq_daemon() {
    // The end-to-end queue test launches a separate process with its own xq state.
    if std::env::var_os("XDIS2_TEST_XQ_DAEMON").is_some() {
        xq::daemon::run(xq::paths::Paths::new().unwrap()).unwrap();
    }
}

#[test]
fn add_imports_a_verified_legacy_publication_and_queues_the_remaining_episode() {
    use std::os::unix::net::UnixStream;
    use xq::proto::{Request, Response};

    let f = Fixture::new();
    f.add();
    assert!(f.job_run(&[]).status.success());
    let spec = f.show()["spec"].clone();
    let root = f.root();
    let legacy_queue = root.join("home/.state/xcalibur/xdis/queue");
    std::fs::create_dir_all(&legacy_queue).unwrap();
    let legacy = legacy_queue.join("video-legacy.json");
    let spec_file = root.join("legacy-spec.json");
    std::fs::write(&spec_file, spec.to_string()).unwrap();
    let helpers = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../xdis/crates/xdis/src/video");
    let status = Command::new("python3").args(["-c", r#"
import hashlib, json, sys
from pathlib import Path
spec = json.loads(Path(sys.argv[1]).read_text())
out = Path(spec['output'])
old = {'name': 'Légacy en dash – 🧪', 'input': [spec['source']], 'output': str(out.parent),
       'video': spec['settings']['video'], 'audio': spec['settings']['audio'],
       'subtitles': spec['settings']['subtitles'], 'tools': {'qtgmc_runtime': '~/.legacy'}}
Path(sys.argv[2]).write_text(json.dumps(old))
recipe_id = hashlib.sha256(json.dumps(old, sort_keys=True).encode()).hexdigest()
video = dict(old['video'], deinterlace='qtgmc')
source_id = spec['source_id']
identity = json.dumps([spec['source'], str(out.parent), source_id['size'], source_id['mtime_ns'],
                       source_id['ino'], video, '~/.legacy', spec['ffmpeg_version']], sort_keys=True)
helpers = Path(sys.argv[3])
key = hashlib.sha256((identity + (helpers/'frames.vpy').read_text() + (helpers/'worker.py').read_text()).encode()).hexdigest()[:32]
receipt = out.parent / '.xdis/video' / key / 'published.json'
receipt.parent.mkdir(parents=True)
Path(sys.argv[4]).write_text(str(receipt))
receipt.write_text(json.dumps([recipe_id, out.stat().st_size]))
"#]).arg(&spec_file).arg(&legacy).arg(&helpers).arg(root.join("legacy-receipt-path"))
        .status().unwrap();
    assert!(status.success());
    std::fs::rename(root.join("fleet.db"), root.join("original.db")).unwrap();
    let library = root.join("library");
    std::fs::copy(
        library.join(EPISODE),
        library.join(EPISODE.replace("E02", "E03")),
    )
    .unwrap();

    let xq_dir = root.join("xq");
    let socket = xq_dir.join("xq.sock");
    let mut xq = DaemonProcess(Some(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "isolated_xq_daemon"])
            .env("XDIS2_TEST_XQ_DAEMON", "1")
            .env("XCAL_XQ_DIR", &xq_dir)
            .env("XDG_CONFIG_HOME", root.join("xq-config"))
            .env("XCAL_HOSTS", root.join("hosts.toml"))
            .env_remove("LISTEN_FDS")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    await_child(
        xq.0.as_mut().unwrap(),
        || UnixStream::connect(&socket).is_ok(),
        || "xq never listened".into(),
    );
    let add = || {
        f.command(&["add", "-q", "docs", "-p", "test", "--at", "1h", "-o"])
            .arg(root.join("out"))
            .arg(&library)
            .env("XCAL_XQ_DIR", &xq_dir)
            .output()
            .unwrap()
    };
    let receipt = PathBuf::from(std::fs::read_to_string(root.join("legacy-receipt-path")).unwrap());
    let expected = std::fs::read(&receipt).unwrap();
    let mut wrong: Value = serde_json::from_slice(&expected).unwrap();
    wrong[1] = json!(0);
    std::fs::write(&receipt, wrong.to_string()).unwrap();
    assert!(!add().status.success());
    let store = || xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    assert!(store().jobs(None).unwrap().is_empty());
    std::fs::write(&receipt, expected).unwrap();
    let result = add();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let jobs = store().jobs(None).unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].state, xdis_core::JobState::Published);
    assert!(jobs[0].xq_id.is_none());
    assert_eq!(
        store().receipt(jobs[0].id).unwrap(),
        Some(xdis_pipeline::files::hash_file(&f.output()).unwrap())
    );
    let mut stream = UnixStream::connect(&socket).unwrap();
    xq::proto::send(
        &mut stream,
        &Request::List {
            since_ms: None,
            all: true,
            ids: None,
        },
    )
    .unwrap();
    let Response::Queue { jobs: queued, .. } = xq::proto::receive(&mut stream).unwrap() else {
        panic!("xq did not list the remaining episode")
    };
    assert_eq!(queued.len(), 1);
    assert_eq!(Some(queued[0].id), jobs[1].xq_id);

    // Adding again does not hide that an episode failed, unless its next try is queued.
    let id = jobs[1].id;
    let failed = xdis_core::JobState::Failed;
    store().set_job_state(id, failed, Some("no")).unwrap();
    assert!(add().status.success());
    let stopped = f
        .command(&["job", "stop", &id.to_string()])
        .env("XCAL_XQ_DIR", &xq_dir)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    let again = add();
    let said = String::from_utf8_lossy(&again.stderr);
    assert_eq!(again.status.code(), Some(1), "{said}");
    assert!(said.contains(&format!("xdis2 job retry {id}")), "{said}");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs an xq daemon on Linux")]
fn xq_orders_lookahead_moves_and_withdraws_jobs() {
    use std::os::unix::ffi::OsStrExt;
    use xq::ledger::{NewJob, State};
    use xq::proto::{Request, Response};
    let f = Fixture::new();
    let root = f.root();
    let xq_dir = root.join("xq");
    let xq_socket = xq_dir.join("xq.sock");
    let notify_dir = root.join("notices");
    std::fs::create_dir(&notify_dir).unwrap();
    let xq_config = root.join("xq.toml");
    let target = format!(
        "command:cat > '{}'/\"${{XQ_ID:-fleet}}\"",
        notify_dir.display()
    );
    std::fs::write(
        &xq_config,
        format!("[notify]\nto = [{target:?}]\nwhen = [\"succeeded@tv\", \"queue-finished@tv\"]\n",),
    )
    .unwrap();
    let spawn_xq = || {
        DaemonProcess(Some(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "isolated_xq_daemon"])
                .env("XDIS2_TEST_XQ_DAEMON", "1")
                .env("XCAL_XQ_DIR", &xq_dir)
                .env("XCAL_XQ_CONFIG", &xq_config)
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("XCAL_HOSTS", root.join("hosts.toml"))
                .env_remove("LISTEN_FDS")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        ))
    };
    let mut xq = spawn_xq();
    await_child(
        xq.0.as_mut().unwrap(),
        || std::os::unix::net::UnixStream::connect(&xq_socket).is_ok(),
        || "xq never listened".into(),
    );
    let request = |request: Request| -> Response {
        let mut stream = std::os::unix::net::UnixStream::connect(&xq_socket).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        xq::proto::send(&mut stream, &request).unwrap();
        xq::proto::receive(&mut stream).unwrap()
    };
    let call = |args: &[&str]| {
        let out = f
            .command(args)
            .env("XCAL_XQ_DIR", &xq_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let list = || match request(Request::List {
        all: true,
        since_ms: None,
        ids: None,
    }) {
        Response::Queue { jobs, .. } => jobs,
        answer => panic!("list: {answer:?}"),
    };
    let Response::Added { id: dependency } = request(Request::Add {
        job: Box::new(NewJob {
            argv: vec![b"/bin/true".to_vec()],
            cwd: b"/".to_vec(),
            group: "default".into(),
            ..NewJob::default()
        }),
    }) else {
        panic!("failed to add dependency")
    };
    let path = root.join("library");
    let out = root.join("out");
    for (episode, spaces) in [("03", " "), ("04", "  ")] {
        let mut media = std::fs::read_to_string(path.join(EPISODE)).unwrap();
        media.push_str(spaces);
        std::fs::write(
            path.join(EPISODE.replace("E02", &format!("E{episode}"))),
            media,
        )
        .unwrap();
    }
    call(&["queue", "new", "docs", "--open", "2", "--profile", "test"]);
    call(&["queue", "new", "tv", "--open", "1"]);
    call(&["queue", "set", "docs", "weight=3"]);
    let add = [
        "add",
        path.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "-q",
        "docs",
        "--at",
        "1h",
        "--after",
        &dependency.to_string(),
        "--priority",
        "-2",
    ];
    call(&add);
    let jobs = list();
    let jobs: Vec<_> = jobs.iter().filter(|j| j.group == "docs").collect();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].name.as_deref(), Some("the-test-show.s01e02"));
    assert!(jobs.iter().all(|j| {
        j.priority == -2
            && j.after == [dependency]
            && j.retry_interrupted
            && j.retry.retries == 8
            && j.retry.backoff
            && j.retry.on.as_deref() == Some("75,signal")
            && j.state == State::Queued
            && j.start_at_ms.is_some()
    }));
    call(&add);
    assert_eq!(list().len(), 4, "repeat submission duplicated jobs");
    let rejected = f
        .command(&[
            "add",
            path.to_str().unwrap(),
            "-o",
            root.join("duplicate").to_str().unwrap(),
            "-q",
            "docs",
            "--at",
            "1h",
        ])
        .env("XCAL_XQ_DIR", &xq_dir)
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let database = root.join("fleet.db");
    let store = || xdis_store::Store::open(&database).unwrap();
    assert_eq!(
        store().jobs(None).unwrap().len(),
        3,
        "rejected submission left ledger rows"
    );
    assert_eq!(list().len(), 4, "rejected submission left xq jobs");
    let moved = jobs[1].id.to_string();
    let first = jobs[2].id.to_string();
    assert!(matches!(
        request(Request::First {
            reference: first.clone()
        }),
        Response::Done { .. }
    ));
    let view: Value = serde_json::from_str(&call(&["queue", "show", "docs", "--json"])).unwrap();
    assert_eq!(view["queues"][0]["policy"]["open"], 2);
    assert_eq!(view["queues"][0]["policy"]["weight"], 3);
    assert_eq!(
        view["queues"][0]["titles"][0]["jobs"][0]["xq_id"],
        jobs[2].id
    );
    assert!(matches!(
        request(Request::Move {
            reference: moved,
            before: None,
            after: None,
            group: Some("tv".into())
        }),
        Response::Done { .. }
    ));
    let scratch = root.join("scratch");
    let log = root.join("daemon.log");
    let mut fleet = DaemonProcess(Some(
        f.command(&["daemon", "--min-free-mib", "0", "--scratch"])
            .arg(&scratch)
            .env("XCAL_XQ_DIR", &xq_dir)
            .env("XCAL_XQ_CONFIG", &xq_config)
            .env("XDIS2_FAKE_DELAY", "0.4")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    ));
    await_child(
        fleet.0.as_mut().unwrap(),
        || {
            let store = store();
            store.job(3).unwrap().state == xdis_core::JobState::Ready
                && store.job(2).unwrap().queue == "tv"
                && store.job(2).unwrap().state == xdis_core::JobState::Ready
        },
        || std::fs::read_to_string(&log).unwrap(),
    );
    assert_eq!(store().job(1).unwrap().state, xdis_core::JobState::Added);
    for job in [2, 3] {
        use xdis_core::{TaskKind, TaskState};
        let tasks = store().tasks(job).unwrap();
        assert!(
            tasks
                .iter()
                .filter(|t| matches!(t.kind, TaskKind::Audio | TaskKind::Subs | TaskKind::Index))
                .all(|t| t.state == TaskState::Verified)
        );
        assert!(
            tasks
                .iter()
                .filter(|t| t.kind == TaskKind::Encode)
                .all(|t| t.state == TaskState::Planned)
        );
    }
    assert!(matches!(
        request(Request::Remove { refs: vec![first] }),
        Response::Done { .. }
    ));
    await_child(
        fleet.0.as_mut().unwrap(),
        || {
            let store = store();
            store.job(3).unwrap().state == xdis_core::JobState::Withdrawn
                && store.scratch_releases().unwrap().is_empty()
                && store.job(1).unwrap().state == xdis_core::JobState::Ready
        },
        || std::fs::read_to_string(&log).unwrap(),
    );
    assert!(!xdis_pipeline::Layout::new(&scratch).job_dir(3).exists());
    let file = path.join(EPISODE);
    call(&["queue", "pause", "tv"]);
    for queue in ["docs", "tv"] {
        let output = root.join(format!("finished-{queue}"));
        call(&[
            "add",
            file.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--name",
            queue,
            "-p",
            "test",
            "-q",
            queue,
        ]);
    }
    assert_eq!(store().job(5).unwrap().state, xdis_core::JobState::Added);
    call(&["queue", "resume", "tv"]);
    let diagnostic = || std::fs::read_to_string(&log).unwrap();
    await_child(
        fleet.0.as_mut().unwrap(),
        || {
            let store = store();
            store.job(4).unwrap().state == xdis_core::JobState::Open
                && store.job(5).unwrap().state == xdis_core::JobState::Open
        },
        diagnostic,
    );
    let checked = |job| {
        store()
            .tasks(job)
            .unwrap()
            .into_iter()
            .filter(|t| {
                t.kind == xdis_core::TaskKind::Encode && t.state == xdis_core::TaskState::Verified
            })
            .map(|t| (t.id, t.epoch))
            .collect::<Vec<_>>()
    };
    await_child(
        fleet.0.as_mut().unwrap(),
        || !checked(4).is_empty() || !checked(5).is_empty(),
        diagnostic,
    );
    let before = [checked(4), checked(5)];
    xq.crash();
    let view: Value = serde_json::from_str(&call(&["queue", "--json"])).unwrap();
    assert_eq!(view["xq_available"], false);
    assert_eq!(store().job(2).unwrap().state, xdis_core::JobState::Ready);
    xq = spawn_xq();
    await_child(
        xq.0.as_mut().unwrap(),
        || std::os::unix::net::UnixStream::connect(&xq_socket).is_ok(),
        diagnostic,
    );
    await_child(
        fleet.0.as_mut().unwrap(),
        || {
            [4, 5]
                .into_iter()
                .all(|job| store().job(job).unwrap().state == xdis_core::JobState::Published)
        },
        diagnostic,
    );
    for (job, old) in [4, 5].into_iter().zip(before) {
        assert!(
            old.into_iter().all(|lease| checked(job).contains(&lease)),
            "already verified work was reassigned for job {job}"
        );
        let store = store();
        let row = store.job(job).unwrap();
        assert_eq!(
            store.receipt(job).unwrap(),
            Some(xdis_pipeline::files::hash_file(&row.spec.output).unwrap())
        );
    }

    let gate = root.join("finish-manual-job");
    let Response::Added { id: manual } = request(Request::Add {
        job: Box::new(NewJob {
            argv: vec![
                b"/bin/sh".to_vec(),
                b"-c".to_vec(),
                b"while ! test -e \"$1\"; do sleep 0.05; done".to_vec(),
                b"gate".to_vec(),
                gate.as_os_str().as_bytes().to_vec(),
            ],
            cwd: b"/".to_vec(),
            group: "tv".into(),
            ..NewJob::default()
        }),
    }) else {
        panic!("could not add an untracked xq job")
    };
    assert!(matches!(
        request(Request::Remove {
            refs: vec![jobs[1].id.to_string()]
        }),
        Response::Done { .. }
    ));
    await_child(
        fleet.0.as_mut().unwrap(),
        || {
            list()
                .iter()
                .any(|job| job.id == manual && job.state == State::Running)
        },
        diagnostic,
    );
    let Response::Queue {
        jobs: filtered,
        live_groups,
        ..
    } = request(Request::List {
        since_ms: None,
        all: false,
        ids: Some(Vec::new()),
    })
    else {
        panic!("xq omitted queue activity")
    };
    assert!(filtered.is_empty());
    assert!(live_groups.unwrap().iter().any(|group| group == "tv"));
    assert!(!notify_dir.join("fleet").exists());
    std::fs::write(&gate, "done").unwrap();
    let delivered = |name: &str| -> Option<Value> {
        let text = std::fs::read_to_string(notify_dir.join(name)).ok()?;
        serde_json::from_str(&text).ok()
    };
    await_child(
        fleet.0.as_mut().unwrap(),
        || delivered("fleet").is_some() && delivered(&manual.to_string()).is_some(),
        diagnostic,
    );
    assert_eq!(delivered("fleet").unwrap()["kind"], "queue-finished");
    assert_eq!(delivered("fleet").unwrap()["queue"], "tv");
    assert_eq!(
        delivered(&manual.to_string()).unwrap()["state"],
        "succeeded"
    );
    let notices = store()
        .events(0, 10_000)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "notification" && event.body["queue"] == "tv")
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 1);
}

/// Encodes wait for this file, which is made once both hosts encode. Without it a host that is
/// slow to get its source finds that the other one has done everything.
fn release_when_both_encode(f: &FleetFixture, hold: &Path, process: &mut std::process::Child) {
    await_child(
        process,
        || {
            let log = f.fixture.log();
            ["north: encode", "south: encode"]
                .iter()
                .all(|start| log.iter().any(|line| line.starts_with(start)))
        },
        || f.diagnostics(),
    );
    std::fs::write(hold, "").unwrap();
}

#[test]
fn fleet_transfers_and_repairs_a_coordinator_crash_without_reencoding() {
    let f = FleetFixture::new();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    std::fs::write(
        &f.hosts,
        hosts.replace(
            "slots = 1\n",
            "slots = 1\nmin_scratch_free_mib = 999999999\n",
        ),
    )
    .unwrap();
    let job: xdis_core::Spec = serde_json::from_value(f.fixture.show()["spec"].clone()).unwrap();
    let key = job.source_key();
    let caches =
        ["north", "south"].map(|host| f.fixture.root().join(host).join("xdis2/sources").join(&key));
    let hold = f.fixture.root().join("release");
    let holding = || {
        f.daemon_with(|daemon| {
            daemon.env("XDIS2_FAKE_HOLD", &hold);
        })
    };
    let mut first = holding();
    let mut client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    await_child(
        &mut client,
        || {
            f.fixture
                .log()
                .iter()
                .any(|line| line.starts_with("north: encode") || line.starts_with("south: encode"))
        },
        || f.diagnostics(),
    );
    assert!(caches.iter().any(|path| path.join("source.mkv").is_file()));
    first.crash();
    let result = client.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(75), "{}", f.diagnostics());

    let mut restarted = holding();
    let mut client = f
        .command(&["job", "run", "1", "--progress=json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    release_when_both_encode(&f, &hold, &mut client);
    await_child(
        &mut client,
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    let result = client.wait_with_output().unwrap();
    assert!(result.status.success(), "{}", f.diagnostics());
    let events: Vec<Value> = std::str::from_utf8(&result.stderr)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.first().unwrap()["type"], "start");
    assert_eq!(events.first().unwrap()["job_id"], 1);
    assert!(events.iter().any(|event| event["type"] == "progress"));
    assert_eq!(events.last().unwrap()["type"], "done");
    assert_eq!(events.last().unwrap()["exit_code"], 0);
    let log = f.fixture.log();
    assert_eq!(
        log.iter().filter(|line| line.contains(": encode")).count(),
        3,
        "{log:?}"
    );
    assert!(
        log.iter().any(|line| line.starts_with("north: encode")),
        "{log:?}\n{}",
        f.diagnostics()
    );
    assert!(
        log.iter().any(|line| line.starts_with("south: encode")),
        "{log:?}\n{}",
        f.diagnostics()
    );
    assert!(log.iter().any(|line| line == "mux"), "{log:?}");
    let verified = f.fixture.probe(&f.fixture.output());
    assert_eq!(verified["streams"][0]["nb_read_packets"], "750");
    assert_eq!(f.fixture.show()["state"], "published");
    await_child(
        restarted.0.as_mut().unwrap(),
        || caches.iter().all(|path| !path.exists()),
        || {
            format!(
                "unused source cache still exists: {:?}\n{}",
                caches,
                f.diagnostics()
            )
        },
    );
    assert!(job.source.is_file());

    assert!(
        f.command(&["fleet", "slots", "north=3"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        f.command(&["fleet", "drain", "south"])
            .status()
            .unwrap()
            .success()
    );
    let snapshot = f.command(&["fleet", "--json"]).output().unwrap();
    let snapshot: Value = serde_json::from_slice(&snapshot.stdout).unwrap();
    let hosts = snapshot["hosts"].as_array().unwrap();
    assert!(
        hosts
            .iter()
            .any(|h| h["name"] == "north" && h["slots"] == 3)
    );
    assert!(
        hosts
            .iter()
            .any(|h| h["name"] == "south" && h["draining"] == true)
    );
    restarted.crash();
    let _third = f.daemon();
    let snapshot = f.command(&["fleet", "--json"]).output().unwrap();
    let snapshot: Value = serde_json::from_slice(&snapshot.stdout).unwrap();
    let hosts = snapshot["hosts"].as_array().unwrap();
    assert!(
        hosts
            .iter()
            .any(|h| h["name"] == "north" && h["slots"] == 3)
    );
    assert!(
        hosts
            .iter()
            .any(|h| h["name"] == "south" && h["draining"] == true)
    );
}

/// The checked mux is swapped for a pipe, so reading it to publish takes as long as the test likes.
#[test]
fn a_slow_publish_keeps_agents_online_and_can_be_stopped_and_resumed() {
    use xdis_core::JobState;
    use xdis_pipeline::{Layout, files::part_path};

    let fleet = FleetFixture::new();
    let f = &fleet.fixture;
    let output = f.output();
    let store = xdis_store::Store::open(&f.root().join("fleet.db")).unwrap();
    let state = || store.job(1).unwrap().state;
    let offline = || {
        let events = store.events(0, 10_000).unwrap();
        events
            .iter()
            .filter(|e| e.kind == "host" && e.body["online"] == false)
            .count()
    };
    let client = || {
        fleet
            .command(&["job", "run", "1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut daemon = fleet.daemon();

    // A file in the way fails the publish and leaves the checked mux to start from.
    let mut first = client();
    await_child(&mut first, || !f.log().is_empty(), || fleet.diagnostics());
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::write(&output, "in the way").unwrap();
    let result = first.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{}", fleet.diagnostics());
    assert!(String::from_utf8_lossy(&result.stderr).contains("never replaces a file"));
    std::fs::remove_file(&output).unwrap();
    let encodes = f.log().len();
    let mux = Layout::new(&f.root().join("fleet-scratch")).mux(1);
    let (kept, pipe) = (f.root().join("kept-mux"), f.root().join("pipe"));
    std::fs::rename(&mux, &kept).unwrap();
    assert!(Command::new("mkfifo").arg(&mux).status().unwrap().success());

    // Past the 15 s after which an unheard agent is taken for lost.
    let mut second = client();
    await_child(
        &mut second,
        || state() == JobState::Muxing,
        || fleet.diagnostics(),
    );
    let until = Instant::now() + Duration::from_secs(17);
    while Instant::now() < until {
        let asked = Instant::now();
        let reply = fleet.command(&["fleet", "--json"]).output().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5));
        let fleet: Value = serde_json::from_slice(&reply.stdout).unwrap();
        let hosts = fleet["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), 3);
        assert!(hosts.iter().all(|host| host["online"] == true), "{hosts:?}");
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!((state(), offline()), (JobState::Muxing, 0));

    // A shutdown doesn't wait for it without end, and the next start takes it up again.
    let mut child = daemon.0.take().unwrap();
    let pid = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let asked = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if asked.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            panic!("the coordinator did not exit: {}", fleet.diagnostics());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    second.wait().unwrap();
    assert_eq!(state(), JobState::Muxing);
    daemon = fleet.daemon();

    let mut third = client();
    std::thread::sleep(Duration::from_secs(1));
    assert!(third.try_wait().unwrap().is_none());
    assert!(
        fleet
            .command(&["job", "stop", "1"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(third.wait().unwrap().code(), Some(20));
    assert_eq!(state(), JobState::Stopped);

    // Run again, it waits for the old read to end and then publishes the real file.
    std::fs::rename(&mux, &pipe).unwrap();
    std::fs::rename(&kept, &mux).unwrap();
    let mut fourth = client();
    await_child(
        &mut fourth,
        || state() == JobState::Muxing,
        || fleet.diagnostics(),
    );
    assert!(!output.exists());
    drop(std::fs::OpenOptions::new().write(true).open(&pipe).unwrap());
    let result = fourth.wait_with_output().unwrap();
    assert!(result.status.success(), "{}", fleet.diagnostics());
    assert_eq!(state(), JobState::Published);
    assert_eq!(
        store.receipt(1).unwrap(),
        Some(xdis_pipeline::files::hash_file(&output).unwrap())
    );
    assert!(!part_path(&output).exists());
    assert!(store.intents().unwrap().is_empty());
    assert_eq!(f.log().len(), encodes, "{:?}", f.log());
    drop(daemon);
}

#[test]
fn completed_chunks_share_a_checked_return_transfer() {
    let f = FleetFixture::new();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let (head, south) = hosts.split_once("name = \"south\"").unwrap();
    std::fs::write(
        &f.hosts,
        format!(
            "{}name = \"south\"{}",
            head.replace("slots = 1", "slots = 3"),
            south.replace("slots = 1", "slots = 0")
        ),
    )
    .unwrap();
    // They end together, whatever time each one needed to start. An agent looks every half second,
    // so of three at least two are reported together.
    let hold = f.fixture.root().join("release");
    let mut coordinator = f.daemon_with(|daemon| {
        daemon.env("XDIS2_FAKE_HOLD", &hold);
    });
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let encodes = || {
        f.fixture
            .log()
            .iter()
            .filter(|l| l.contains(": encode "))
            .count()
    };
    await_child(
        coordinator.0.as_mut().unwrap(),
        || encodes() == 3,
        || f.diagnostics(),
    );
    std::fs::write(&hold, "").unwrap();
    await_child(
        coordinator.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    let out = client.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        f.diagnostics()
    );
    let db = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
    let transfers: Vec<_> = db
        .events(0, 200)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "transfer" && event.body["direction"] == "pull")
        .map(|event| event.body)
        .collect();
    assert_eq!(transfers.len(), 3, "{transfers:?}");
    assert!(
        transfers.iter().any(|event| event["host"] == "north"
            && event["batch_files"].as_u64().is_some_and(|num| num > 1)),
        "{transfers:?}"
    );
}

#[test]
fn remote_mux_collects_verified_inputs_and_resumes_after_a_coordinator_restart() {
    use std::os::unix::fs::MetadataExt;
    use xdis_core::{TaskKind, TaskState};
    use xdis_pipeline::Layout;
    use xdis_store::Store;

    let f = FleetFixture::new();
    let root = f.fixture.root();
    let config = root.join("xdis2.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let configure =
        |host| std::fs::write(&config, format!("{text}\n[fleet]\nmux_host = {host:?}\n")).unwrap();
    configure("north");
    let mut coordinator = f.daemon();
    let first_client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let db = root.join("fleet.db");
    let open = || Store::open(&db).unwrap();
    let collected = || {
        let store = open();
        store
            .tasks(1)
            .unwrap()
            .into_iter()
            .filter(|task| task.kind == TaskKind::Encode && task.state == TaskState::Verified)
            .collect::<Vec<_>>()
    };
    await_child(
        coordinator.0.as_mut().unwrap(),
        || {
            let tasks = collected();
            tasks
                .iter()
                .any(|task| task.host.as_deref() == Some("north"))
                && tasks
                    .iter()
                    .any(|task| task.host.as_deref() == Some("south"))
        },
        || f.diagnostics(),
    );
    let before = collected();
    let store = open();
    let retained = before
        .iter()
        .find(|task| task.host.as_deref() == Some("north"))
        .unwrap();
    let artifact = store.artifact(retained.id).unwrap().unwrap();
    assert_eq!(artifact.host, "north");
    let original = Layout::new(&root.join("north")).chunk(1, retained.ordinal);
    assert_eq!(
        std::fs::metadata(&original).unwrap().ino(),
        std::fs::metadata(&artifact.path).unwrap().ino()
    );
    for task in &before {
        assert_eq!(store.artifact(task.id).unwrap().unwrap().host, "north");
    }
    assert!(
        !Layout::new(&root.join("fleet-scratch"))
            .chunks_dir(1)
            .exists()
    );
    coordinator.crash();
    assert_eq!(
        first_client.wait_with_output().unwrap().status.code(),
        Some(75)
    );
    configure("south");
    let mut resumed = f.daemon();
    let second = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    await_child(
        resumed.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    let output = second.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        f.diagnostics()
    );
    assert_eq!(open().mux_host(1).unwrap().as_deref(), Some("north"));
    let tasks = open().tasks(1).unwrap();
    assert!(before.iter().all(|prior| {
        tasks
            .iter()
            .any(|task| task.id == prior.id && task.epoch == prior.epoch)
    }));
    let mux = tasks
        .iter()
        .find(|task| task.kind == TaskKind::Mux)
        .unwrap();
    assert_eq!(mux.host.as_deref(), Some("north"));
    assert_eq!(open().artifact(mux.id).unwrap().unwrap().host, "here");
    let audio = tasks
        .iter()
        .find(|task| task.kind == TaskKind::Audio)
        .unwrap();
    assert_eq!(audio.host.as_deref(), Some("north"));
    assert_eq!(open().artifact(audio.id).unwrap().unwrap().host, "north");
    let events = open().events(0, 500).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.body["direction"] == "relay" && event.body["host"] == "south")
    );
    assert!(
        events
            .iter()
            .any(|event| event.body["direction"] == "collect" && event.body["mode"] == "hardlink")
    );
    assert!(
        events
            .iter()
            .any(|event| event.body["direction"] == "collect" && event.body["mode"] == "upload")
    );
    let probe = f.fixture.probe(&f.fixture.output());
    assert_eq!(probe["streams"][0]["codec_name"], "av1");
    assert_eq!(probe["streams"][0]["nb_read_packets"], "750");
    await_child(
        resumed.0.as_mut().unwrap(),
        || {
            open().scratch_releases().unwrap().is_empty()
                && !Layout::new(&root.join("north")).job_dir(1).exists()
                && !Layout::new(&root.join("south")).job_dir(1).exists()
        },
        || f.diagnostics(),
    );
}

/// G12.2: hosts.toml gives the normal slots, a live change stays on top of edits of the file
/// until it is reset, and `xdis2 fleet` shows both.
#[test]
fn hosts_toml_edits_count_and_live_slots_stay_until_reset() {
    let f = FleetFixture::empty();
    let slots = || -> Vec<(String, Value, Value)> {
        let snapshot = f.command(&["fleet", "--json"]).output().unwrap();
        let snapshot: Value = serde_json::from_slice(&snapshot.stdout).unwrap();
        snapshot["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["name"] != "here")
            .map(|h| {
                (
                    h["name"].as_str().unwrap().to_owned(),
                    h["slots"].clone(),
                    h["normal_slots"].clone(),
                )
            })
            .collect()
    };
    let row = |name: &str, slots: u16, normal: Option<u16>| {
        (
            name.to_owned(),
            Value::from(slots),
            normal.map_or(Value::Null, Value::from),
        )
    };
    let mut first = f.daemon();
    assert!(
        f.command(&["fleet", "slots", "north=3"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(slots(), [row("north", 3, Some(1)), row("south", 1, None)]);
    first.crash();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    std::fs::write(&f.hosts, hosts.replace("slots = 1\n", "slots = 2\n")).unwrap();
    let _second = f.daemon();
    assert_eq!(slots(), [row("north", 3, Some(2)), row("south", 2, None)]);
    let text = f.command(&["fleet"]).output().unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("north · "), "{text}");
    assert!(text.contains("/3 slots (normally 2)"), "{text}");
    assert!(
        f.command(&["fleet", "reset", "north"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(slots(), [row("north", 2, None), row("south", 2, None)]);
    assert!(
        !f.command(&["fleet", "reset", "nowhere"])
            .status()
            .unwrap()
            .success()
    );
}

fn fleet_json(f: &FleetFixture, args: &[&str]) -> Value {
    let out = f.command(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn fleet_host(f: &FleetFixture, name: &str) -> Value {
    fleet_json(f, &["fleet", "--json"])["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|host| host["name"] == name)
        .unwrap()
        .clone()
}

/// G16.3 and G16.4: the monitor adds and removes machines, and asks before it removes one. All of
/// it also works over ssh.
#[test]
fn the_monitor_adds_and_removes_machines() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let mut text = std::fs::read_to_string(&f.hosts).unwrap();
    text.push_str("\n[[host]]\nname = \"west\"\nssh = \"west.lan\"\n");
    let xdis2 = f.command(&[]);
    let program: Vec<_> = std::iter::once(xdis2.get_program())
        .chain(xdis2.get_args())
        .collect();
    // This one has the coordinator, but does not encode.
    text.push_str(&format!(
        "\n[[host]]\nname = \"main\"\nssh = \"main.lan\"\n[host.xdis]\nmonitor = {program:?}\n"
    ));
    std::fs::write(&f.hosts, &text).unwrap();
    let down = root.join("down");
    std::fs::create_dir(&down).unwrap();
    std::fs::write(down.join("west.lan"), "").unwrap();
    let mut daemon = f.daemon();
    await_child(
        daemon.0.as_mut().unwrap(),
        || fleet_host(&f, "north")["online"] == true,
        || f.diagnostics(),
    );
    let addable = fleet_json(&f, &["fleet", "add", "--json"]);
    assert_eq!(addable, json!({"hosts": ["west", "main"]}));

    let press = |monitor: &[&str], steps: &[&str]| {
        let monitor = f.command(monitor);
        let mut command = Command::new("python3");
        command
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/monitor.py"))
            .args(steps)
            .arg("--")
            .arg(monitor.get_program())
            .args(monitor.get_args())
            .env("XDIS2_FAKE_DOWN", &down);
        for (key, value) in monitor.get_envs() {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        let out = command.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}\n{}", f.diagnostics());
    };
    for monitor in [&["monitor"][..], &["monitor", "--on", "main"]] {
        press(monitor, &["=north", "a=west", "\r=ssh does not work yet"]);
        // `here` is the first machine, and `north` the second.
        press(monitor, &["=north", "\x1b[Cx=Remove north?"]);
        assert_eq!(std::fs::read_to_string(&f.hosts).unwrap(), text);
    }
    let remote = ["monitor", "--on", "main"];
    press(&remote, &["=north", "\x1b[C+=north slots 1 → 2 (monitor)"]);
    assert_eq!(fleet_host(&f, "north")["slots"], 2);
    let removed = "north has left the fleet";
    press(
        &remote,
        &["=north", "\x1b[Cx=Remove north?", &format!("y={removed}")],
    );
    let addable = fleet_json(&f, &["fleet", "add", "--json"]);
    assert_eq!(addable, json!({"hosts": ["north", "west", "main"]}));
}

/// G20.4: a language without a model is told before the start.
#[test]
fn plan_says_which_subtitles_have_no_reader() {
    let f = Fixture::new();
    let (source, out) = (f.root().join("library"), f.root().join("out"));
    let args = [
        "plan",
        source.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "-p",
        "test",
    ];
    let said = |env: &[(&str, &str)]| {
        let out = f.run(&args, env);
        assert!(out.status.success());
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(!said(&[]).contains("model"));
    let said = said(&[("XDIS2_FAKE_NO_READER", "eng")]);
    assert!(
        said.contains("eng: no model reads subtitle track 1 of 1 file"),
        "{said}"
    );
}

/// G14.5: numbers of slots are measured during an encode, and nothing stays changed without --apply.
#[test]
fn tune_measures_slots_and_puts_them_back() {
    let f = FleetFixture::empty();
    let episode = f.fixture.root().join("library").join(EPISODE);
    let media = std::fs::read_to_string(&episode).unwrap();
    let longer = media.replace("\"packets\":375", "\"packets\":6000");
    assert_ne!(media, longer);
    std::fs::write(&episode, longer).unwrap();
    f.fixture.add();
    let _daemon = f.daemon_with(|daemon| {
        // Long enough that two chunks run side by side for a while, also on a slow machine.
        daemon
            .env("XDIS2_FAKE_DELAY", "0.4")
            .env("XDIS2_FAKE_STEPS", "25");
    });
    let mut client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    fleet_json(&f, &["fleet", "drain", "south", "--json"]);
    let tune = |more: &[&str]| {
        let mut args = vec!["fleet", "tune", "north", "--json"];
        args.extend([
            "--slots",
            "2,1",
            "--for",
            "2s",
            "--settle",
            "0s",
            "--patience",
            "100s",
        ]);
        args.extend(more);
        let out = f.command(&args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}\n{}", f.diagnostics());
        let tuned: Value = serde_json::from_slice(&out.stdout).unwrap();
        let tried = tuned["tried"].as_array().unwrap();
        let slots: Vec<_> = tried.iter().map(|row| &row["slots"]).collect();
        assert_eq!(slots, [&json!(1), &json!(2)]);
        assert!(
            tried.iter().all(|row| row["fps"].as_f64().unwrap() > 0.0),
            "{tuned}"
        );
        tuned
    };
    assert_eq!(tune(&[])["applied"], false);
    let north = fleet_host(&f, "north");
    assert_eq!(north["slots"], 1);
    assert!(north.get("normal_slots").is_none(), "{north}");

    let tuned = tune(&["--apply"]);
    let north = fleet_host(&f, "north");
    assert_eq!(north["slots"], tuned["recommended"]);
    client.kill().unwrap();
    client.wait().unwrap();
}

/// G12.3, G12.4 and G14.3: one request changes several settings of several hosts or nothing, says
/// so in the log, and goes back when its time is over, also across a restart.
#[test]
fn one_command_changes_settings_for_a_while_and_logs_them() {
    let f = FleetFixture::empty();
    let mut daemon = f.daemon();
    let done = |what: &dyn Fn() -> bool| {
        let deadline = Instant::now() + PATIENCE;
        while !what() {
            assert!(Instant::now() < deadline, "{}", f.diagnostics());
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    done(&|| {
        fleet_host(&f, "north")["online"] == true && fleet_host(&f, "south")["online"] == true
    });
    let changed = fleet_json(
        &f,
        &[
            "fleet",
            "set",
            "north",
            "south",
            "slots=3",
            "min-free=1M",
            "--json",
        ],
    );
    let north = &changed["hosts"][0];
    assert_eq!(north["host"], "north");
    assert_eq!(
        (&north["before"]["slots"], &north["after"]["slots"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(north["after"]["min_free_mib"], 1);
    assert_eq!(changed["hosts"].as_array().unwrap().len(), 2);
    // One wrong host or value, and nothing changes.
    for wrong in [
        &["fleet", "set", "north", "nowhere", "slots=2"][..],
        &["fleet", "set", "north", "slots=2", "cores=4000"],
        &["fleet", "set", "north", "slots=2", "min-free=9000000G"],
    ] {
        let out = f.command(wrong).output().unwrap();
        assert!(!out.status.success(), "{wrong:?}");
    }
    assert_eq!(fleet_host(&f, "north")["slots"], 3);
    let out = f
        .command(&["fleet", "slots", "north=2", "--for", "4s"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let host = fleet_host(&f, "north");
    assert_eq!(
        (&host["slots"], &host["normal_slots"]),
        (&json!(2), &json!(1))
    );
    assert!(host["timers"]["slots"].is_i64(), "{host}");
    // The time runs out while no coordinator is there.
    daemon.crash();
    std::thread::sleep(Duration::from_secs(4));
    let _second = f.daemon();
    done(&|| fleet_host(&f, "north")["slots"] == 3);
    assert!(fleet_host(&f, "north").get("timers").is_none());
    fleet_json(&f, &["fleet", "reset", "all", "--json"]);
    let store = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
    let log: Vec<_> = store
        .events(0, 1000)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "setting" && event.body["host"] == "north")
        .filter(|event| event.body["setting"] == "slots")
        .map(|event| {
            (
                event.body["old"].as_u64().unwrap(),
                event.body["new"].as_u64().unwrap(),
                event.body["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let row = |old, new, source: &str| (old, new, source.to_owned());
    assert_eq!(
        log,
        [
            row(1, 3, "command"),
            row(3, 2, "command"),
            row(2, 3, "timer"),
            row(3, 1, "command")
        ]
    );
}

/// G14.2: a paused machine's encode stops at once and keeps its lease, also while the coordinator
/// restarts. It continues after `resume`, and `--give-back` hands it to the other machine.
#[test]
fn a_paused_host_keeps_its_chunk_until_it_resumes_or_gives_it_back() {
    let f = FleetFixture::new();
    let hold = f.fixture.root().join("go-on");
    let start = || {
        f.daemon_with(|command| {
            command.env("XDIS2_FAKE_HOLD", &hold);
        })
    };
    let mut first = start();
    assert!(
        f.command(&["fleet", "drain", "south"])
            .status()
            .unwrap()
            .success()
    );
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut client = DaemonProcess(Some(client));
    let task = || {
        xdis_store::Store::open(&f.fixture.root().join("fleet.db"))
            .unwrap()
            .tasks(1)
            .unwrap()
            .into_iter()
            .find(|task| task.kind == xdis_core::TaskKind::Encode && task.host.is_some())
    };
    let running = |host: &str| {
        task().is_some_and(|task| {
            task.host.as_deref() == Some(host) && task.state == xdis_core::TaskState::Running
        })
    };
    await_child(
        first.0.as_mut().unwrap(),
        || running("north"),
        || f.diagnostics(),
    );
    let changed = fleet_json(&f, &["fleet", "pause", "north", "--json"]);
    assert_eq!(changed["hosts"][0]["after"]["paused"], true);
    let before = task().unwrap();
    let host = fleet_host(&f, "north");
    assert_eq!(host["paused"]["chunks"], 1, "{host}");
    assert!(host["paused"]["held_mib"].as_u64().unwrap() > 0);
    std::fs::write(&hold, "").unwrap();
    first.crash();
    let mut second = start();
    let client_gone = Instant::now() + PATIENCE;
    while client.0.as_mut().unwrap().try_wait().unwrap().is_none() {
        assert!(Instant::now() < client_gone);
        std::thread::sleep(Duration::from_millis(40));
    }
    await_child(
        second.0.as_mut().unwrap(),
        || fleet_host(&f, "north")["online"] == true,
        || f.diagnostics(),
    );
    // Long enough for the encode to end if it ran.
    std::thread::sleep(Duration::from_secs(5));
    let now = task().unwrap();
    assert_eq!((now.epoch, now.state), (before.epoch, before.state));
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _client = DaemonProcess(Some(client));
    for args in [
        &["fleet", "pause", "north", "--give-back", "1s"][..],
        &["fleet", "resume", "south"],
    ] {
        assert!(f.command(args).status().unwrap().success());
    }
    await_child(
        second.0.as_mut().unwrap(),
        || running("south") || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    assert!(
        f.command(&["fleet", "resume", "north"])
            .status()
            .unwrap()
            .success()
    );
    await_child(
        second.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
}

/// G14.1: `--now` gives back the chunk beyond the new slots, without counting an attempt.
#[test]
fn fewer_slots_now_gives_a_chunk_back() {
    let f = FleetFixture::new();
    let hold = f.fixture.root().join("go-on");
    let mut daemon = f.daemon_with(|command| {
        command.env("XDIS2_FAKE_HOLD", &hold);
    });
    for args in [
        &["fleet", "drain", "south"][..],
        &["fleet", "slots", "north=2"],
    ] {
        assert!(f.command(args).status().unwrap().success());
    }
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _client = DaemonProcess(Some(client));
    let running = || fleet_host(&f, "north")["running"].as_u64().unwrap();
    await_child(
        daemon.0.as_mut().unwrap(),
        || running() == 2,
        || f.diagnostics(),
    );
    assert!(
        f.command(&["fleet", "slots", "north=1"])
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(running(), 2, "without --now a chunk is never cut short");
    assert!(
        f.command(&["fleet", "slots", "north=1", "--now"])
            .status()
            .unwrap()
            .success()
    );
    await_child(
        daemon.0.as_mut().unwrap(),
        || running() == 1,
        || f.diagnostics(),
    );
    let tasks = xdis_store::Store::open(&f.fixture.root().join("fleet.db"))
        .unwrap()
        .tasks(1)
        .unwrap();
    assert!(tasks.iter().all(|task| task.attempts == 0), "{tasks:?}");
}

/// G13.1: a host taken out of hosts.toml while it held a lease, the mux placement and checked
/// results gives all of them back at the next start, and the job finishes on the hosts left.
#[test]
fn a_host_removed_from_hosts_toml_gives_back_its_work() {
    use xdis_core::{TaskKind, TaskState};
    use xdis_store::Store;

    let f = FleetFixture::new();
    let root = f.fixture.root();
    let config = root.join("xdis2.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}\n[fleet]\nmux_host = \"south\"\n")).unwrap();
    let mut coordinator = f.daemon();
    let first_client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let db = root.join("fleet.db");
    let open = || Store::open(&db).unwrap();
    let on_south = || {
        let store = open();
        store
            .tasks(1)
            .unwrap()
            .into_iter()
            .filter(|task| {
                task.state == TaskState::Verified
                    && store
                        .artifact(task.id)
                        .unwrap()
                        .is_some_and(|artifact| artifact.host == "south")
            })
            .count()
    };
    await_child(
        coordinator.0.as_mut().unwrap(),
        || on_south() > 0,
        || f.diagnostics(),
    );
    coordinator.crash();
    first_client.wait_with_output().unwrap();
    assert_eq!(open().mux_host(1).unwrap().as_deref(), Some("south"));

    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let kept: Vec<&str> = hosts
        .split("\n[[host]]\n")
        .filter(|block| !block.starts_with("name = \"south\""))
        .collect();
    assert_eq!(kept.len(), 2);
    std::fs::write(&f.hosts, kept.join("\n[[host]]\n")).unwrap();
    let text = text.replace(r#"hosts = ["north", "south"]"#, r#"hosts = ["north"]"#);
    std::fs::write(&config, format!("{text}\n[fleet]\nmux_host = \"north\"\n")).unwrap();

    let mut resumed = f.daemon();
    let mut second = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The client ends with the job, and says why if the job failed.
    let deadline = Instant::now() + PATIENCE;
    while second.try_wait().unwrap().is_none() {
        if resumed.0.as_mut().unwrap().try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = second.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    let output = second.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        f.diagnostics()
    );
    assert_eq!(f.fixture.show()["state"], "published");
    let store = open();
    assert_eq!(store.mux_host(1).unwrap().as_deref(), Some("north"));
    // An index task belongs to one host's copy of the source: south's waits in case it returns.
    for task in store
        .tasks(1)
        .unwrap()
        .into_iter()
        .filter(|task| task.kind != TaskKind::Index)
    {
        assert_eq!(task.state, TaskState::Verified, "{task:?}");
        assert_ne!(task.host.as_deref(), Some("south"), "{task:?}");
        if matches!(task.kind, TaskKind::Encode | TaskKind::Audio) {
            assert_eq!(store.artifact(task.id).unwrap().unwrap().host, "north");
        }
    }
    let events = store.events(0, 500).unwrap();
    assert!(
        events.iter().any(|event| event.body["host"] == "south"
            && event.body["message"]
                .as_str()
                .is_some_and(|m| m.contains("no longer in hosts.toml"))),
        "{events:?}"
    );
    let probe = f.fixture.probe(&f.fixture.output());
    assert_eq!(probe["streams"][0]["nb_read_packets"], "750");
}

/// Waits until the hold file exists, so that a chunk runs as long as the test needs.
fn held_fleet(f: &FleetFixture) -> (DaemonProcess, DaemonProcess) {
    let coordinator = f.daemon_with(|command| {
        command.env("XDIS2_FAKE_HOLD", f.fixture.root().join("go-on"));
    });
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    (coordinator, DaemonProcess(Some(client)))
}

fn encodes(f: &FleetFixture) -> Vec<xdis_store::TaskRow> {
    xdis_store::Store::open(&f.fixture.root().join("fleet.db"))
        .unwrap()
        .tasks(1)
        .unwrap()
        .into_iter()
        .filter(|task| task.kind == xdis_core::TaskKind::Encode)
        .collect()
}

/// The chunk that runs on `host`.
fn running_on(f: &FleetFixture, host: &str) -> Option<xdis_store::TaskRow> {
    encodes(f).into_iter().find(|task| {
        task.host.as_deref() == Some(host) && task.state == xdis_core::TaskState::Running
    })
}

fn host_names(f: &FleetFixture) -> Vec<String> {
    fleet_json(f, &["fleet", "--json"])["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|host| host["name"].as_str().unwrap().to_owned())
        .collect()
}

/// G12.1 and G13.2: a machine written into hosts.toml joins without a restart, a mistake changes
/// nothing and is shown with its line, and running work stays.
#[test]
fn hosts_toml_counts_without_a_restart() {
    let f = FleetFixture::new();
    let full = std::fs::read_to_string(&f.hosts).unwrap();
    let (first, south) = full.split_at(full.rfind("\n[[host]]").unwrap());
    std::fs::write(&f.hosts, first).unwrap();
    let (mut coordinator, _client) = held_fleet(&f);
    let daemon = coordinator.0.as_mut().unwrap();
    await_child(
        daemon,
        || running_on(&f, "north").is_some(),
        || f.diagnostics(),
    );
    let task = running_on(&f, "north").unwrap();

    // By itself, soon after the change.
    std::fs::write(&f.hosts, &full).unwrap();
    await_child(
        daemon,
        || running_on(&f, "south").is_some(),
        || f.diagnostics(),
    );
    assert_eq!(host_names(&f), ["here", "north", "south"]);

    let wrong = full.replacen("slots = 1", "slots = 99", 1);
    std::fs::write(&f.hosts, &wrong).unwrap();
    let out = f.command(&["fleet", "reload"]).output().unwrap();
    assert!(!out.status.success());
    let line = 1 + full[..full.find("name = \"north\"").unwrap()]
        .matches('\n')
        .count()
        - 1;
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        text.contains(&format!("the [[host]] on line {line}: ")),
        "{text}"
    );
    let fleet = f.command(&["fleet"]).output().unwrap();
    let fleet = String::from_utf8(fleet.stdout).unwrap();
    assert!(
        fleet.contains("note: ") && fleet.contains("between 0 and 32"),
        "{fleet}"
    );
    assert_eq!(fleet_host(&f, "north")["slots"], 1);

    // Another order, other slots and a new connection: the chunk runs on.
    let changed = first.replace(
        "slots = 1",
        "slots = 2\nyeild = true\nkeepalive = [\"sleep\", \"600\"]",
    );
    let (here, north) = changed.split_at(changed.find("\n[[host]]").unwrap());
    std::fs::write(&f.hosts, format!("{here}{south}{north}")).unwrap();
    let out = f.command(&["fleet", "reload"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("north reconnects"));
    assert_eq!(host_names(&f), ["here", "south", "north"]);
    // A misspelled key is told, and the rest of the file counts.
    let notes = &fleet_json(&f, &["fleet", "--json"])["notes"];
    let told = "`yeild` in [host.xdis] of north means nothing to xdis2; is it `yield`?";
    assert_eq!(*notes, json!([format!("hosts.toml: {told}")]));
    await_child(
        daemon,
        || {
            let north = fleet_host(&f, "north");
            north["online"] == true && north["slots"] == 2
        },
        || f.diagnostics(),
    );
    std::fs::write(f.fixture.root().join("go-on"), "").unwrap();
    await_child(daemon, || f.fixture.output().is_file(), || f.diagnostics());
    let after = encodes(&f).into_iter().find(|t| t.id == task.id).unwrap();
    assert_eq!(after.epoch, task.epoch, "{after:?}");
}

/// G13.4: a removed machine finishes its chunk, hands its muxes over, and leaves only the folder
/// of the agent behind. Its other uses in hosts.toml stay.
#[test]
fn a_removed_host_finishes_its_chunk_and_is_cleaned() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let hosts = hosts.replace(
        "ssh = \"north\"\nroles = [\"xdis\"]",
        "ssh = \"north\" # the old one\nroles = [\"xs\", \"xdis\"]",
    );
    std::fs::write(&f.hosts, hosts).unwrap();
    let (mut coordinator, _client) = held_fleet(&f);
    let daemon = coordinator.0.as_mut().unwrap();
    await_child(
        daemon,
        || running_on(&f, "north").is_some() && running_on(&f, "south").is_some(),
        || f.diagnostics(),
    );
    let task = running_on(&f, "north").unwrap();
    assert!(root.join("north/xdis2/sources").is_dir());
    let refused = f.command(&["fleet", "remove", "here"]).output().unwrap();
    assert!(!refused.status.success());

    let out = f.command(&["fleet", "remove", "north"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("when its chunk is done"), "{text}");
    assert_eq!(fleet_host(&f, "north")["leaving"]["chunks"], 1);
    let written = std::fs::read_to_string(&f.hosts).unwrap();
    assert!(
        written.contains("ssh = \"north\" # the old one\nroles = [\"xs\"]\n"),
        "{written}"
    );
    assert!(written.contains("name = \"south\"") && !written.contains("/north"));

    // A restart in between changes nothing.
    coordinator.crash();
    let mut coordinator = f.daemon_with(|command| {
        command.env("XDIS2_FAKE_HOLD", root.join("go-on"));
    });
    let daemon = coordinator.0.as_mut().unwrap();
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _client = DaemonProcess(Some(client));
    assert_eq!(fleet_host(&f, "north")["leaving"]["chunks"], 1);
    std::fs::write(root.join("go-on"), "").unwrap();
    await_child(daemon, || f.fixture.output().is_file(), || f.diagnostics());
    let after = encodes(&f).into_iter().find(|t| t.id == task.id).unwrap();
    assert_eq!(
        (after.epoch, after.host.as_deref()),
        (task.epoch, Some("north"))
    );
    await_child(
        daemon,
        || {
            f.diagnostics()
                .contains("what xdis2 made on north is deleted: ")
        },
        || f.diagnostics(),
    );
    assert_eq!(host_names(&f), ["here", "south"]);
    let left: Vec<_> = std::fs::read_dir(root.join("north/xdis2"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["agent"]);
}

/// G13.4 with `--now`: the machine is out within seconds, its chunk runs elsewhere, and it can
/// come back.
#[test]
fn a_host_removed_now_gives_its_chunk_back_at_once() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let before = std::fs::read_to_string(&f.hosts).unwrap();
    let (mut coordinator, _client) = held_fleet(&f);
    let daemon = coordinator.0.as_mut().unwrap();
    await_child(
        daemon,
        || running_on(&f, "north").is_some() && running_on(&f, "south").is_some(),
        || f.diagnostics(),
    );
    // Its chunk is held, so this ends only when it does not wait for it.
    let out = f
        .command(&["fleet", "remove", "north", "--now"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    // On a slow machine the clean-up can outlast the command, which then says so.
    assert!(
        out.status.success() && (text.contains("freed") || text.contains("its files are")),
        "{text}\n{}",
        f.diagnostics()
    );
    assert_eq!(host_names(&f), ["here", "south"]);
    await_child(
        daemon,
        || {
            f.diagnostics()
                .contains("what xdis2 made on north is deleted: ")
        },
        || f.diagnostics(),
    );
    assert!(!root.join("north/xdis2/sources").exists());
    assert!(
        encodes(&f)
            .iter()
            .all(|task| task.host.as_deref() != Some("north"))
    );

    std::fs::write(&f.hosts, before).unwrap();
    await_child(
        daemon,
        || running_on(&f, "north").is_some(),
        || f.diagnostics(),
    );
    std::fs::write(root.join("go-on"), "").unwrap();
    await_child(daemon, || f.fixture.output().is_file(), || f.diagnostics());
}

/// G13.4: a machine that is away when it is removed is cleaned when it can be reached again, also
/// after a restart. And one with a new scratch folder changes over when it has no work.
#[test]
fn a_host_that_is_away_is_cleaned_when_it_returns() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let down = root.join("down");
    std::fs::create_dir(&down).unwrap();
    std::fs::write(down.join("south"), "").unwrap();
    let sources = root.join("south/xdis2/sources/abc");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("source.mkv"), vec![0; 5 << 20]).unwrap();
    let start = || {
        f.daemon_with(|command| {
            command.env("XDIS2_FAKE_DOWN", &down);
        })
    };
    let mut first = start();
    let out = f.command(&["fleet", "remove", "south"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success() && text.contains("when it can be reached"),
        "{text}"
    );
    assert_eq!(host_names(&f), ["here", "north"]);
    first.crash();
    let mut second = start();
    let daemon = second.0.as_mut().unwrap();
    assert_eq!(host_names(&f), ["here", "north"]);
    assert!(sources.exists());

    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let old = root.join("north").display().to_string();
    std::fs::write(&f.hosts, hosts.replace(&old, &format!("{old}-new"))).unwrap();
    await_child(
        daemon,
        || root.join("north-new/xdis2/agent").exists() && fleet_host(&f, "north")["online"] == true,
        || f.diagnostics(),
    );
    assert!(
        f.diagnostics()
            .contains("north works in its new scratch folder")
    );

    std::fs::remove_file(down.join("south")).unwrap();
    await_child(daemon, || !sources.exists(), || f.diagnostics());
    await_child(
        daemon,
        || fleet_json(&f, &["fleet", "--json"])["notes"].is_null(),
        || f.diagnostics(),
    );
    let log = f.diagnostics();
    // The source, and the scripts and fonts that the agent just put there.
    assert!(log.contains("deleted: 5."), "{log}");
}

/// G23.3 and G23.4: a full disk holds back the finished file and nothing fails; it is told once,
/// also over a restart, and once when it is over.
#[test]
fn a_full_disk_only_delays_publishing() {
    let f = FleetFixture::new();
    let full = f.fixture.root().join("full");
    std::fs::write(&full, "").unwrap();
    let daemon = || {
        f.daemon_with(|daemon| {
            daemon.env("XDIS2_TEST_FULL", &full);
        })
    };
    let notices = || {
        let store = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
        let events = store.events(0, 1000).unwrap();
        let notices = events.into_iter().filter(|e| e.kind == "notification");
        notices
            .map(|event| event.body["kind"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let mut coordinator = daemon();
    let start = || {
        f.command(&["job", "run", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut client = start();
    await_child(
        &mut client,
        || notices() == ["attention"],
        || f.diagnostics(),
    );
    assert_eq!(f.fixture.show()["state"], "muxing");
    coordinator.crash();
    let _ = client.wait();
    let _second = daemon();
    let mut client = start();
    std::thread::sleep(Duration::from_secs(4));
    assert!(client.try_wait().unwrap().is_none(), "{}", f.diagnostics());
    assert_eq!(notices(), ["attention"]);
    assert!(!f.fixture.output().exists());

    std::fs::remove_file(&full).unwrap();
    assert!(client.wait().unwrap().success(), "{}", f.diagnostics());
    assert_eq!(f.fixture.show()["state"], "published");
    assert_eq!(notices(), ["attention", "attention-over"]);
    let encodes = f.fixture.log();
    assert_eq!(
        encodes.iter().filter(|l| l.contains(": encode")).count(),
        3,
        "{encodes:?}"
    );
}

/// G24: what the machines did for a title is still known after it, also the energy of the one
/// that has a meter.
#[test]
fn a_report_says_who_did_what() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        r#"
[[sensor]]
host = "north"
command = ["/usr/bin/printf", "%s", '{"label":"Wall","value":3600,"unit":"W"}']
"#,
    );
    std::fs::write(config, text).unwrap();
    let hold = root.join("release");
    let _daemon = f.daemon_with(|daemon| {
        daemon.env("XDIS2_FAKE_HOLD", &hold);
    });
    let mut client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    await_child(
        &mut client,
        || {
            let log = f.fixture.log();
            ["north: encode", "south: encode"]
                .iter()
                .all(|start| log.iter().any(|line| line.starts_with(start)))
        },
        || f.diagnostics(),
    );
    let title = f.fixture.show()["title"].as_str().unwrap().to_owned();
    // The chunks are held until the meter was read and counted, however long that takes.
    await_child(
        &mut client,
        || {
            let out = f.command(&["report", &title, "--json"]).output().unwrap();
            serde_json::from_slice::<Value>(&out.stdout).is_ok_and(|json| {
                json["machines"].as_array().is_some_and(|machines| {
                    machines.iter().any(|machine| {
                        machine["host"] == "north"
                            && machine["kwh"].as_f64().is_some_and(|kwh| kwh >= 0.001)
                    })
                })
            })
        },
        || f.diagnostics(),
    );
    std::fs::write(&hold, "").unwrap();
    assert!(client.wait().unwrap().success(), "{}", f.diagnostics());

    let report = |more: &[&str]| {
        let out = f
            .command(&[&["report", &title], more].concat())
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{error}");
        String::from_utf8(out.stdout).unwrap()
    };
    let json: Value = serde_json::from_str(&report(&["--json", "--price", "0.5"])).unwrap();
    assert_eq!(
        (&json["published"], &json["total"]["chunks"]),
        (&json!(1), &json!(3)),
        "{json}"
    );
    let machines = json["machines"].as_array().unwrap();
    let on = |host: &str| {
        machines
            .iter()
            .find(|machine| machine["host"] == host)
            .unwrap()
    };
    for host in ["north", "south"] {
        assert!(on(host)["frames"].as_u64().unwrap() > 0, "{json}");
        assert!(on(host)["copied_bytes"].as_u64().unwrap() > 0, "{json}");
    }
    // 3600 W for some seconds is as many thousandths of a kilowatt hour.
    let kwh = on("north")["kwh"].as_f64().unwrap();
    assert!((0.001..0.2).contains(&kwh), "{json}");
    assert_eq!(on("north")["cost"].as_f64().unwrap(), kwh * 0.5);
    let text = report(&[]);
    assert!(
        text.contains("1 of 1 episode published") && text.contains("Machines"),
        "{text}"
    );
    assert!(report(&["--html"]).starts_with("<!DOCTYPE html>"));
    let speed = f.command(&["report", "--speed"]).output().unwrap();
    let speed = String::from_utf8(speed.stdout).unwrap();
    assert!(
        speed.contains("north") && speed.contains("south"),
        "{speed}"
    );
    let here = on("here");
    assert_eq!(here["idle_ms"], 0, "the queue may not use it: {json}");
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Publishes the fixture's episode, and adds a profile to encode it again with.
fn published_with_another_profile() -> (FleetFixture, String) {
    let f = FleetFixture::new();
    let config = f.fixture.root().join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("\n[profile.better]\nvideo = { chunk_seconds = 5, crf = 18 }\nsubtitles = { mode = \"none\" }\n");
    std::fs::write(config, text).unwrap();
    assert_eq!(f.fixture.job_run(&[]).status.code(), Some(0));
    let old = std::fs::read_to_string(f.fixture.output()).unwrap();
    (f, old)
}

fn add_again(f: &FleetFixture, more: &[&str]) -> Output {
    let root = f.fixture.root();
    let (source, out) = (root.join("library"), root.join("out"));
    let (source, out) = (source.to_str().unwrap(), out.to_str().unwrap());
    let args = ["job", "add", source, "-o", out, "-p", "better", "-q", "tv"];
    f.fixture.run(&[&args[..], more].concat(), &[])
}

/// G22.2: a better encode takes the name of the published file only when it is done, the old one
/// is kept, and a file that is not xdis2's own any more stays.
#[test]
fn a_better_encode_takes_the_place_of_the_published_one() {
    let (f, old) = published_with_another_profile();
    let root = f.fixture.root();
    let output = f.fixture.output();
    let keep = root.join("replaced");
    let replace = ["--replace", "--keep-old", keep.to_str().unwrap()];
    assert_ne!(add_again(&f, &[]).status.code(), Some(0));
    for _ in 0..2 {
        let added = add_again(&f, &replace);
        assert_eq!(added.status.code(), Some(0), "{}", err(&added));
    }
    let store = || xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    assert_eq!(store().jobs(None).unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(&output).unwrap(), old);

    let _daemon = f.daemon();
    let run = |job: &str| f.command(&["job", "run", job]).output().unwrap();
    let ran = run("2");
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}{}",
        err(&ran),
        f.diagnostics()
    );
    let new = std::fs::read_to_string(&output).unwrap();
    assert_ne!(new, old);
    let kept = keep.join(output.file_name().unwrap());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), old);
    let jobs = store().jobs(None).unwrap();
    assert_eq!(
        jobs.iter().map(|job| job.state).collect::<Vec<_>>(),
        [
            xdis_core::JobState::Withdrawn,
            xdis_core::JobState::Published
        ]
    );
    assert!(f.fixture.run(&["verify"], &[]).status.success());

    // Back to the first settings, but the file is touched before the new one is there.
    let root_text = |name: &str| root.join(name).display().to_string();
    let (source, out) = (root_text("library"), root_text("out"));
    let again = [
        "job",
        "add",
        &source,
        "-o",
        &out,
        "-p",
        "test",
        "-q",
        "tv",
        "--replace",
    ];
    let added = f.fixture.run(&again, &[]);
    assert_eq!(added.status.code(), Some(0), "{}", err(&added));
    std::fs::write(&output, "mine now").unwrap();
    let ran = run("3");
    assert_ne!(ran.status.code(), Some(0));
    assert!(err(&ran).contains("it stays"), "{}", err(&ran));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "mine now");
}

/// A crash at any point of a replacement leaves the old file or the new one, and the next start
/// finishes it.
#[test]
fn an_interrupted_replacement_is_finished() {
    use xdis_core::JobState;
    use xdis_fleet::{publish, replace};
    for moved in [false, true] {
        let (f, old) = published_with_another_profile();
        let root = f.fixture.root();
        let output = f.fixture.output();
        let keep = root.join("replaced");
        let added = add_again(&f, &["--replace", "--keep-old", keep.to_str().unwrap()]);
        assert_eq!(added.status.code(), Some(0), "{}", err(&added));
        let mut store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
        for state in [JobState::Open, JobState::Muxing] {
            store.set_job_state(2, state, None).unwrap();
        }
        let mux = root.join("mux.mkv");
        std::fs::write(&mux, "new").unwrap();
        let spec = store.job(2).unwrap().spec;
        let replaced = store.replaced(2).unwrap();
        let ready = publish::prepare(2, &spec, &mux, replaced.as_ref(), &|| true);
        let Ok(publish::Prepared {
            intent,
            old: Some(before),
        }) = ready
        else {
            panic!("nothing to replace");
        };
        store.begin_publish(&intent).unwrap();
        if moved {
            replace::put_away(&output, &before).unwrap();
            assert!(!output.exists());
        }
        assert_eq!(
            publish::recover(&mut store, 2).unwrap(),
            Some(output.clone())
        );
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "new");
        let kept = keep.join(output.file_name().unwrap());
        assert_eq!(std::fs::read_to_string(kept).unwrap(), old);
        assert_eq!(store.job(1).unwrap().state, JobState::Withdrawn);
        assert_eq!(store.job(2).unwrap().state, JobState::Published);
    }
}

/// G20.1: another look of the subtitles makes a new join. The picture and the sound come from the
/// published file, and no other machine gets the source.
#[test]
fn a_new_look_of_the_subtitles_encodes_nothing() {
    let (f, _) = published_with_another_profile();
    let root = f.fixture.root();
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("\n[profile.styled]\nvideo = { chunk_seconds = 5 }\nsubtitles = { mode = \"tesseract\", style = \"roboto\" }\n");
    std::fs::write(config, text).unwrap();
    let count = |what: &str| {
        let log = f.fixture.log();
        log.iter().filter(|line| line.contains(what)).count()
    };
    let (encodes, sounds) = (count("encode"), count("audio"));
    let text = |name: &str| root.join(name).display().to_string();
    let (source, out, keep) = (text("library"), text("out"), text("replaced"));
    let add = [
        "job",
        "add",
        &source,
        "-o",
        &out,
        "-p",
        "styled",
        "-q",
        "tv",
        "--replace",
        "--keep-old",
        &keep,
    ];
    let added = f.fixture.run(&add, &[]);
    assert_eq!(added.status.code(), Some(0), "{}", err(&added));
    let _daemon = f.daemon();
    let ran = f.command(&["job", "run", "2"]).output().unwrap();
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}{}",
        err(&ran),
        f.diagnostics()
    );
    assert_eq!((count("encode"), count("audio")), (encodes, sounds));
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let events = store.events(0, 1000).unwrap();
    assert!(
        events.iter().all(|event| event.kind != "transfer"),
        "{events:?}"
    );
    let made: Value = serde_json::from_slice(&std::fs::read(f.fixture.output()).unwrap()).unwrap();
    let of = |kind: &str| {
        let streams = made["streams"].as_array().unwrap().iter();
        streams
            .filter(|stream| stream["codec_type"] == kind)
            .map(|stream| stream["codec_name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(of("video"), ["av1"]);
    assert_eq!(of("audio"), ["opus"]);
    assert_eq!(of("subtitle"), ["ass", "ass"]);
    assert_eq!(of("attachment").len(), 2);
}

/// G20.2: the subtitles are read again and nothing else, the old file is kept, and the title is
/// afterwards as it was. A reading that misses lines changes nothing.
#[test]
fn subtitles_are_read_again_without_an_encode() {
    let (f, old) = published_with_another_profile();
    let root = f.fixture.root();
    let output = f.fixture.output();
    let count = |what: &str| {
        let log = f.fixture.log();
        log.iter().filter(|line| line.contains(what)).count()
    };
    let (encodes, sounds, readings) = (count("encode"), count("audio"), count("ocr"));
    let keep = root.join("replaced");
    let redo = |more: &[&str]| {
        let args = ["redo", "subtitles", "1", "--no-xq", "--keep-old"];
        f.fixture
            .run(&[&args[..], &[keep.to_str().unwrap()], more].concat(), &[])
    };
    let store = || xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let before = store().job(1).unwrap();
    let ask = |args: &[&str]| {
        let told = f.fixture.run(&[&["job"], args].concat(), &[]);
        assert_eq!(told.status.code(), Some(0), "{}", err(&told));
        String::from_utf8(told.stdout).unwrap()
    };
    // G20.3: a line that is put right is used by the next reading.
    let doubts = ask(&["doubts", "1"]);
    assert!(doubts.contains("00:00:01.000  hello") && doubts.contains("other reader: he11o"));
    assert!(ask(&["doubts", "1", "--html"]).contains("data:image/png;base64,UE5H"));
    assert!(ask(&["show", "1"]).contains("doubtful    2 of 2"));
    let far = f.fixture.run(&["job", "correct", "1", "0:09", "x"], &[]);
    assert_ne!(far.status.code(), Some(0));
    ask(&["correct", "1", "0:01", "Hello,", "you"]);
    assert!(ask(&["show", "1"]).contains("doubtful    1 of 2"));
    let asked = redo(&[]);
    assert_eq!(asked.status.code(), Some(0), "{}", err(&asked));
    assert_ne!(redo(&[]).status.code(), Some(0), "it is on its way already");

    let run = |longer: Option<&str>| {
        let args = [
            "job",
            "run",
            "2",
            "--local",
            "--slots",
            "2",
            "--min-free-mib",
            "0",
            "--scratch",
        ];
        let scratch = root.join("scratch");
        let env: Vec<_> = longer
            .map(|on| ("XDIS2_FAKE_LONGER_TEXT", on))
            .into_iter()
            .collect();
        f.fixture
            .run(&[&args[..], &[scratch.to_str().unwrap()]].concat(), &env)
    };
    let short = run(Some("1"));
    assert_ne!(short.status.code(), Some(0));
    assert!(err(&short).contains("1 lines for 9"), "{}", err(&short));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), old);

    let ran = run(None);
    assert_eq!(ran.status.code(), Some(0), "{}", err(&ran));
    assert_eq!((count("encode"), count("audio")), (encodes, sounds));
    assert!(count("ocr") > readings);
    assert!(
        std::fs::read_to_string(&output)
            .unwrap()
            .contains(r"Hello,\nyou\n")
    );
    let kept = keep.join(output.file_name().unwrap());
    assert_eq!(std::fs::read_to_string(kept).unwrap(), old);
    let job = store().job(2).unwrap();
    assert_eq!(job.state, xdis_core::JobState::Published);
    assert_eq!(job.identity, before.identity);
    assert!(f.fixture.run(&["verify"], &[]).status.success());
}

/// G19.1: samples of one file with several settings, on the whole fleet. The table says what each
/// setting does, the choice goes into the settings file, and the ledger is left without the jobs.
#[test]
fn settings_are_compared_on_samples() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let _daemon = f.daemon();
    let source = root.join("library").join(EPISODE);
    let out = root.join("looks");
    let compare = |more: &[&str]| {
        let mut command = f.command(&["compare", "-p", "test", "--seconds", "2"]);
        command.env("XDG_CACHE_HOME", root.join("cache"));
        command.args(more).arg("-o").arg(&out).arg(&source);
        command
    };
    let mut asked = compare(&["--crf", "20,40", "--film-grain", "8", "--save", "best"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut asked.stdin.take().unwrap(), b"2\n").unwrap();
    let told = asked.wait_with_output().unwrap();
    let text = String::from_utf8(told.stdout.clone()).unwrap();
    assert_eq!(
        told.status.code(),
        Some(0),
        "{text}{}{}",
        err(&told),
        f.diagnostics()
    );
    assert!(text.contains(" 95.0 ") && text.contains(" 90.0 "), "{text}");
    assert!(text.contains("choose the grain with your eyes"), "{text}");
    let config = xdis_core::Config::load(&root.join("xdis2.toml")).unwrap();
    let video = config.settings(Some("best"), None).unwrap().video;
    assert_eq!((video.crf, video.chunk_seconds), (40, 5));
    assert_eq!(
        video.svt_av1_params.as_deref(),
        Some("keyint=10s:film-grain=8")
    );

    let files: Vec<_> = std::fs::read_dir(&out).unwrap().collect();
    assert_eq!(files.len(), 4);
    let dark = std::fs::read_to_string(out.join("1-dark.mkv")).unwrap();
    let dark: Value = serde_json::from_str(&dark).unwrap();
    assert_eq!(dark["chapters"].as_array().unwrap().len(), 2);
    assert_eq!(dark["chapters"][0]["tags"]["title"], "CRF 20, film grain 8");
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let samples = store.jobs(None).unwrap();
    let samples: Vec<_> = samples
        .iter()
        .filter(|job| job.queue == "samples")
        .collect();
    assert_eq!(samples.len(), 8);
    for job in samples {
        assert_eq!(job.state, xdis_core::JobState::Withdrawn);
    }
    assert_eq!(
        std::fs::read_dir(root.join("cache/xcalibur/xdis2"))
            .unwrap()
            .count(),
        1
    );
}

/// G19.2 and G19.3: samples say how large a title will be, and find the CRF for a score. A later
/// file of the title gets the same one without a new search.
#[test]
fn a_title_is_estimated_and_aimed_at_a_score() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let _daemon = f.daemon();
    let library = root.join("library");
    let run = |args: &[&str]| {
        let mut command = f.command(args);
        command.env("XDG_CACHE_HOME", root.join("cache"));
        let done = command
            .args(["-p", "test", "-o"])
            .arg(root.join("aimed"))
            .arg(&library)
            .output()
            .unwrap();
        assert_eq!(
            done.status.code(),
            Some(0),
            "{}{}",
            err(&done),
            f.diagnostics()
        );
        (
            String::from_utf8(done.stdout.clone()).unwrap(),
            err(&done).to_string(),
        )
    };
    let (told, _) = run(&["plan", "--estimate"]);
    assert!(
        told.contains("expected: ") && told.contains(" together"),
        "{told}"
    );
    assert!(!root.join("aimed").exists());

    // The stand-in encoder has 100 - crf / 4.
    let (_, said) = run(&["job", "add", "--vmaf", "92.6"]);
    assert!(said.contains("CRF 29, VMAF 92.8"), "{said}");
    let crf = || {
        let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
        let jobs = store.jobs(None).unwrap();
        let mine = jobs
            .iter()
            .filter(|job| job.spec.output.starts_with(root.join("aimed")));
        mine.map(|job| job.spec.settings.video.crf)
            .collect::<Vec<_>>()
    };
    assert_eq!(crf(), [29]);
    let (_, said) = run(&["job", "add", "--vmaf", "92.6"]);
    assert!(said.contains("CRF 29, as job"), "{said}");
    assert_eq!(crf(), [29]);

    let mut small = f.command(&["job", "add", "--max-size", "1M"]);
    assert_eq!(small.arg(&library).output().unwrap().status.code(), Some(2));
}

/// G21.1: bars that are there all through the file go, and copied picture subtitles move with the
/// picture. Without the setting nothing changes.
#[test]
fn black_bars_are_cropped() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let source = root.join("library").join(EPISODE);
    let text = std::fs::read_to_string(&source).unwrap();
    let mut media: Value = serde_json::from_str(&text).unwrap();
    media["streams"][0]["test_picture"] = serde_json::json!([1920, 800, 0, 140]);
    std::fs::write(&source, media.to_string()).unwrap();
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        "\n[profile.cropped]\nvideo = { chunk_seconds = 5, crop = \"auto\" }\n\
         subtitles = { mode = \"copy\" }\n",
    );
    std::fs::write(config, text).unwrap();
    let title = |command: &[&str], profile: &str| {
        let mut command = f.command(command);
        command
            .args(["-p", profile, "-o"])
            .arg(root.join("cropped"));
        let done = command.arg(root.join("library")).output().unwrap();
        assert_eq!(done.status.code(), Some(0), "{}", err(&done));
        String::from_utf8(done.stdout).unwrap()
    };
    let told = title(&["plan"], "cropped");
    assert!(
        told.contains("cropped to 1920x800 from 1920x1080"),
        "{told}"
    );
    assert!(!title(&["plan"], "test").contains("cropped to"));

    let _daemon = f.daemon();
    title(&["job", "add"], "cropped");
    let ran = f.command(&["job", "run", "2"]).output().unwrap();
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}{}",
        err(&ran),
        f.diagnostics()
    );
    let made = std::fs::read_dir(root.join("cropped")).unwrap();
    let made: Vec<_> = made.map(|entry| entry.unwrap().path()).collect();
    let made: Value = serde_json::from_slice(&std::fs::read(&made[0]).unwrap()).unwrap();
    assert_eq!(made["streams"][0]["height"], 800);
    assert_eq!(made["streams"][2]["codec_name"], "hdmv_pgs_subtitle");
    assert_eq!(made["streams"][2]["tags"]["title"], "SDH");
}

/// G21.3: the profile's height counts for the whole picture, and a smaller source stays as it is.
#[test]
fn a_picture_is_scaled_and_denoised() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        "\n[profile.small]\nvideo = { chunk_seconds = 5, height = 720, denoise = \"light\" }\n\
         \n[profile.large]\nvideo = { chunk_seconds = 5, height = 2160 }\n",
    );
    std::fs::write(config, text).unwrap();
    let title = |command: &[&str], profile: &str| {
        let mut command = f.command(command);
        command.args(["-p", profile, "-o"]).arg(root.join("made"));
        let done = command.arg(root.join("library")).output().unwrap();
        assert_eq!(done.status.code(), Some(0), "{}", err(&done));
        String::from_utf8(done.stdout).unwrap()
    };
    let told = title(&["plan"], "small");
    assert!(told.contains("scaled to 1280x720, denoised"), "{told}");
    assert!(!title(&["plan"], "large").contains("scaled"));

    let _daemon = f.daemon();
    title(&["job", "add"], "small");
    let ran = f.command(&["job", "run", "2"]).output().unwrap();
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}{}",
        err(&ran),
        f.diagnostics()
    );
    let mut made = std::fs::read_dir(root.join("made")).unwrap();
    let made = std::fs::read(made.next().unwrap().unwrap().path()).unwrap();
    let made: Value = serde_json::from_slice(&made).unwrap();
    assert_eq!(made["streams"][0]["height"], 720);
}

/// G15.5: a machine has its own number of encoder threads.
#[test]
fn a_machine_has_its_own_encoder_threads() {
    let f = FleetFixture::new();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    // The first is `north`.
    std::fs::write(
        &f.hosts,
        hosts.replacen("slots = 1\n", "slots = 1\nlp = 6\n", 1),
    )
    .unwrap();
    let _daemon = f.daemon();
    let ran = f.command(&["job", "run", "1"]).output().unwrap();
    let told = || format!("{}{}", err(&ran), f.diagnostics());
    assert_eq!(ran.status.code(), Some(0), "{}", told());
    let log = f.fixture.log();
    let encodes = || log.iter().filter(|line| line.contains(": encode"));
    assert!(encodes().any(|line| line.starts_with("north")), "{log:?}");
    for line in encodes() {
        assert_eq!(
            line.ends_with(" lp=6"),
            line.starts_with("north"),
            "{log:?}"
        );
    }
}

/// G21.5: a profile's own script filters the encoder's frames, and one that changes their number is
/// refused before the start.
#[test]
fn a_script_of_the_users_own_filters_the_picture() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let script = root.join("mine.vpy");
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!(
        "\n[profile.mine]\nvideo = {{ chunk_seconds = 5, script = {script:?} }}\n"
    ));
    std::fs::write(config, text).unwrap();
    let title = |command: &[&str]| {
        let mut command = f.command(command);
        command.args(["-p", "mine", "-o"]).arg(root.join("made"));
        command.arg(root.join("library")).output().unwrap()
    };
    let told = |done: &Output| {
        let out = String::from_utf8_lossy(&done.stdout);
        format!("{out}{}", err(done))
    };
    for (text, why) in [
        ("clip = clip[::2]\n", "375 frames of 1920x1080"),
        ("clip = broken\n", "name 'broken' is not defined"),
    ] {
        std::fs::write(&script, text).unwrap();
        let done = title(&["plan"]);
        assert_eq!(done.status.code(), Some(1), "{}", told(&done));
        assert!(told(&done).contains(why), "{}", told(&done));
    }
    std::fs::write(&script, "clip = clip.std.Invert()  # invert\n").unwrap();
    let done = title(&["plan"]);
    assert!(told(&done).contains("filtered by"), "{}", told(&done));

    let _daemon = f.daemon();
    let added = title(&["job", "add"]);
    assert!(added.status.success(), "{}", err(&added));
    // The job has its own copy of the text.
    std::fs::remove_file(&script).unwrap();
    let ran = f.command(&["job", "run", "2"]).output().unwrap();
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}{}",
        err(&ran),
        f.diagnostics()
    );
    let log = f.fixture.log();
    let count = |word: &str| log.iter().filter(|line| line.contains(word)).count();
    assert_eq!(count("inverted"), 3, "{log:?}");
}

/// Text that does not shrink on the way: 16 bytes for each of `words`.
fn noise(words: usize) -> String {
    let mut word = 1_u64;
    std::iter::repeat_with(|| {
        word = word.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        format!("{word:016x}")
    })
    .take(words)
    .collect()
}

/// G25.4: a limit in hosts.toml slows a source on its way to a worker, and lifting it counts for
/// the copy that runs. At 64 KiB a second this one would need more than a minute.
#[test]
fn a_running_copy_follows_a_new_bandwidth() {
    let f = FleetFixture::empty();
    let source = f.fixture.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    media["noise"] = json!(noise(5 << 16));
    std::fs::write(&source, media.to_string()).unwrap();
    f.fixture.add();
    let text = std::fs::read_to_string(&f.hosts).unwrap();
    std::fs::write(
        &f.hosts,
        text.replace("slots = 1\n", "slots = 1\nbandwidth = \"64K\"\n"),
    )
    .unwrap();
    let mut coordinator = f.daemon();
    let mut client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let copying = || {
        let snapshot = fleet_json(&f, &["fleet", "--json"]);
        !f.fixture.log().iter().any(|line| line.contains("index"))
            && snapshot["jobs"][0]["state"] != "added"
    };
    await_child(coordinator.0.as_mut().unwrap(), copying, || f.diagnostics());
    std::thread::sleep(Duration::from_secs(3));
    assert!(copying(), "the limit was not kept: {}", f.diagnostics());
    assert_eq!(fleet_host(&f, "north")["bandwidth"], "64K");
    let refused = f
        .command(&["fleet", "set", "here", "bandwidth=1M"])
        .output()
        .unwrap();
    assert!(!refused.status.success());

    let lifted = Instant::now();
    let changed = fleet_json(&f, &["fleet", "set", "all", "bandwidth=off", "--json"]);
    let north = changed["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|host| host["host"] == "north")
        .unwrap();
    assert_eq!(north["before"]["bandwidth"], "64K");
    assert!(north["after"].get("bandwidth").is_none(), "{north}");
    await_child(
        coordinator.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    assert!(lifted.elapsed() < Duration::from_secs(50));
    assert!(client.wait().unwrap().success());
    let north = fleet_host(&f, "north");
    assert_eq!(north["normal_bandwidth"], "64K");
}

/// A long queue copies sources to a worker almost without a pause. Those of published episodes are
/// deleted during a copy too, or its disk gets full.
#[test]
fn a_worker_makes_room_while_a_source_is_copied_to_it() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let mut coordinator = f.daemon_with(|daemon| {
        daemon.env("XDIS2_FAKE_DELAY", "0");
    });
    // One worker, so the first source is there when the second one comes.
    let drained = f.command(&["fleet", "drain", "south"]).status().unwrap();
    assert!(drained.success());
    run_fleet_job(&f, &mut coordinator);
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let cached = |store: &xdis_store::Store| -> Vec<String> {
        let sources = store.sources().unwrap();
        let north = sources.into_iter().filter(|source| source.host == "north");
        north.map(|source| source.key).collect()
    };
    let [old] = &cached(&store)[..] else {
        panic!("{}", f.diagnostics());
    };

    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let slow = hosts.replace("slots = 1\n", "slots = 1\nbandwidth = \"256K\"\n");
    std::fs::write(&f.hosts, &slow).unwrap();
    await_child(
        coordinator.0.as_mut().unwrap(),
        || fleet_host(&f, "north")["bandwidth"] == "256K",
        || f.diagnostics(),
    );
    let first = root.join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&first).unwrap()).unwrap();
    // More than a minute at that speed.
    media["noise"] = json!(noise(1 << 20));
    let second = first.with_file_name(EPISODE.replace("S01E02", "S01E03"));
    std::fs::write(&second, media.to_string()).unwrap();
    f.fixture.add();
    let mut client = f
        .command(&["job", "run", "2"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // The part file of the copy.
    let copying = || !files_named(&root.join("north"), ".source.mkv").is_empty();
    await_child(coordinator.0.as_mut().unwrap(), copying, || f.diagnostics());
    assert_eq!(
        cached(&store),
        std::slice::from_ref(old),
        "{}",
        f.diagnostics()
    );

    // No disk has that much, so there is always too little.
    let short = slow.replace(
        "slots = 1\n",
        "slots = 1\nmin_scratch_free_mib = 999999999\n",
    );
    std::fs::write(&f.hosts, &short).unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    while cached(&store).contains(old) && copying() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        copying() && !cached(&store).contains(old),
        "nothing was deleted during the copy: {}",
        f.diagnostics()
    );

    // The copy was not disturbed.
    std::fs::write(&f.hosts, short.replace("bandwidth = \"256K\"\n", "")).unwrap();
    await_child(
        coordinator.0.as_mut().unwrap(),
        || cached(&store).iter().any(|key| key != old),
        || f.diagnostics(),
    );
    client.kill().unwrap();
    client.wait().unwrap();
    assert!(first.is_file() && second.is_file());
}

/// G22.1: a file that changed or went away is found, and `--decode` finds one that does not play,
/// also when a worker is away.
#[test]
fn verify_finds_changed_missing_and_damaged_files() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    assert_eq!(f.fixture.job_run(&[]).status.code(), Some(0));
    let output = f.fixture.output();
    let down = root.join("down");
    std::fs::create_dir(&down).unwrap();
    std::fs::write(down.join("south"), "").unwrap();
    let path = std::env::join_paths(
        std::iter::once(root.join("tools"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let verify = |args: &[&str]| {
        let out = f
            .command(&[&["verify"], args].concat())
            .env("XDIS2_FAKE_DOWN", &down)
            .env("PATH", &path)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let (code, text, _) = verify(&[]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("1 of 1 files are as they were"), "{text}");
    let (code, text, errors) = verify(&["1", "--decode", "--json"]);
    assert_eq!(code, Some(0), "{text}{errors}");
    assert!(errors.contains("south takes no part"), "{errors}");
    assert!(text.contains("played on"), "{text}");
    assert!(f.fixture.log().iter().any(|line| line.ends_with("decode")));
    assert_ne!(verify(&["no such title"]).0, Some(0));

    // The same bytes as were published, of which the last frames do not play.
    let whole = std::fs::read_to_string(&output).unwrap();
    let mut media: Value = serde_json::from_str(&whole).unwrap();
    media["streams"][0]["test_lost"] = json!(2);
    std::fs::write(&output, media.to_string()).unwrap();
    let (code, text, _) = verify(&[]);
    assert!(code != Some(0) && text.contains("changed: "), "{text}");
    let (size, hash) = xdis_pipeline::files::hash_file(&output).unwrap();
    xdis_store::Store::open(&root.join("fleet.db"))
        .unwrap()
        .conn()
        .execute(
            "UPDATE jobs SET published_size = ?1, published_xxh3 = ?2",
            (size as i64, hash),
        )
        .unwrap();
    assert_eq!(verify(&[]).0, Some(0));
    let (code, text, _) = verify(&["--decode"]);
    assert!(code != Some(0) && text.contains("frames play"), "{text}");

    std::fs::remove_file(&output).unwrap();
    let (code, text, _) = verify(&[]);
    assert!(code != Some(0) && text.contains("missing: "), "{text}");
}

/// G23.1: the coordinator copies the ledger, and a restored copy learns of what was published
/// after it was made.
#[test]
fn a_restored_ledger_finds_files_published_after_the_copy() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let backups = root.join("backups");
    let copies = || {
        std::fs::read_dir(&backups)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "db"))
            .count()
    };
    let mut coordinator = f.daemon();
    await_child(
        coordinator.0.as_mut().unwrap(),
        || copies() == 1,
        || f.diagnostics(),
    );
    let out = f.command(&["ledger", "restore"]).output().unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("stop the coordinator first")
    );
    coordinator.crash();
    assert_eq!(f.fixture.job_run(&[]).status.code(), Some(0));

    let out = f.command(&["ledger", "restore"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("job 1 is published"), "{text}");
    assert_eq!(f.fixture.show()["state"], "published");
    let out = f.command(&["verify"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));

    // A file that is not the published one is not taken over.
    std::fs::write(f.fixture.output(), "something else").unwrap();
    let out = f.command(&["ledger", "restore"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("not the file that was published"), "{text}");
    assert_eq!(f.fixture.show()["state"], "added");
}

/// G13.3: a machine goes from "ssh works" to its place in the fleet with one command, and
/// hosts.toml changes only when every check has passed.
#[test]
fn one_command_adds_a_machine() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let runtime = root.join("fake-runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::write(runtime.join("pinned"), "fixture runtime").unwrap();
    let config = root.join("xdis2.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let tools = format!("[tools]\nruntime = {:?}\n", runtime.to_str().unwrap());
    std::fs::write(&config, text.replace("[tools]\n", &tools)).unwrap();
    let text = std::fs::read_to_string(&f.hosts).unwrap();
    let hosts = format!("# mine\n{}", &text[..text.rfind("\n[[host]]").unwrap()]);
    std::fs::write(&f.hosts, &hosts).unwrap();
    let mut coordinator = f.daemon();
    let down = root.join("down");
    std::fs::create_dir(&down).unwrap();
    std::fs::write(down.join("south.lan"), "").unwrap();
    let disk = std::env::var_os("XDIS2_TEST_DISK").map(PathBuf::from);
    let scratch = disk.unwrap_or_else(|| root.to_owned()).join("work");
    let scratch = scratch.display().to_string();
    let add = || {
        f.command(&["fleet", "add", "south", "--ssh", "south.lan"])
            .args(["--slots", "3", "--scratch", &scratch])
            .env("XDIS2_FAKE_DOWN", &down)
            .output()
            .unwrap()
    };
    let out = add();
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success() && error.contains("ssh does not work yet"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&f.hosts).unwrap(), hosts);

    std::fs::remove_file(down.join("south.lan")).unwrap();
    let out = add();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for step in [
        "ssh: ",
        "settings: slots 3",
        "(installed)",
        "encode: ",
        "south joins the fleet",
    ] {
        assert!(text.contains(step), "{step}: {text}");
    }
    assert!(root.join("home/.local/bin/xdis2").is_file());
    let now = std::fs::read_to_string(&f.hosts).unwrap();
    assert!(now.starts_with(&hosts), "{now}");
    await_child(
        coordinator.0.as_mut().unwrap(),
        || {
            let south = fleet_host(&f, "south");
            south["online"] == true && south["slots"] == 3
        },
        || f.diagnostics(),
    );
    assert!(!add().status.success());
}

/// G18.2: from nothing but ssh and the tools to a fleet of two, by a few answers.
#[test]
fn setup_asks_and_makes_a_fleet() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let runtime = root.join("fake-runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::write(runtime.join("pinned"), "fixture runtime").unwrap();
    let config = root.join("xdis2.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let tools = format!("[tools]\nruntime = {:?}\n", runtime.to_str().unwrap());
    std::fs::write(&config, text.replace("[tools]\n", &tools)).unwrap();
    std::fs::remove_file(&f.hosts).unwrap();
    let setup = |args: &[&str], answers: &str| {
        let mut child = f
            .command(&["setup"])
            .args(args)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // It may have ended before it read them all.
        let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), answers.as_bytes());
        let done = child.wait_with_output().unwrap();
        let text = String::from_utf8(done.stdout.clone()).unwrap();
        (done.status.code(), format!("{text}{}", err(&done)))
    };
    // No answers, and nothing is written.
    let (code, said) = setup(&[], "");
    assert!(code != Some(0) && said.contains("--yes"), "{said}");
    assert!(!f.hosts.exists());

    let scratch = root.join("work").display().to_string();
    let answers = format!("all\nmain\n99\n2\n1G\n{scratch}\n3\nsouth\n");
    let (code, said) = setup(&[], &answers);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("a number from 1 to 32") && said.contains("cannot be the name"));
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    assert!(
        hosts.contains("name = \"main\"") && hosts.contains("ssh = \"south\""),
        "{hosts}"
    );
    let made = xdis_core::Config::load(&config).unwrap();
    assert_eq!(made.settings(Some("default"), None).unwrap().video.crf, 18);
    assert_eq!(made.fleet.coordinator_scratch, Some(root.join("work")));
    let coordinator = f.daemon();
    assert_eq!(host_names(&f), ["main", "south"]);
    drop(coordinator);

    // Again: there is nothing left to do.
    let before = std::fs::read_to_string(&config).unwrap();
    let (code, said) = setup(&["--yes", "south"], "");
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("in the fleet already"), "{said}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
    assert_eq!(std::fs::read_to_string(&f.hosts).unwrap(), hosts);
}

/// G22.3: a file is queued once it has stopped growing, and a refused one is told once.
#[test]
fn a_watched_folder_queues_its_new_files() {
    use std::os::unix::net::UnixStream;

    let f = Fixture::new();
    let root = f.root();
    let xq_dir = root.join("xq");
    let mut xq = DaemonProcess(Some(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "isolated_xq_daemon"])
            .env("XDIS2_TEST_XQ_DAEMON", "1")
            .env("XCAL_XQ_DIR", &xq_dir)
            .env("XDG_CONFIG_HOME", root.join("xq-config"))
            .env("XCAL_HOSTS", root.join("hosts.toml"))
            .env_remove("LISTEN_FDS")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    await_child(
        xq.0.as_mut().unwrap(),
        || UnixStream::connect(xq_dir.join("xq.sock")).is_ok(),
        || "xq never listened".into(),
    );
    let call = |args: &[&str]| {
        let out = f
            .command(args)
            .env("XCAL_XQ_DIR", &xq_dir)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), said)
    };
    let incoming = root.join("incoming");
    let settings = root.join("xdis2.toml");
    let before = std::fs::read_to_string(&settings).unwrap();
    let watch = |output: &Path| {
        let text = format!(
            "{before}\n[[watch]]\nfolder = {incoming:?}\noutput = {output:?}\nprofile = \"test\"\nqueue = \"tv\"\n"
        );
        std::fs::write(&settings, text).unwrap();
    };
    let once = |settle: &str| call(&["watch", "--once", "--settle", settle]);

    let (code, said) = once("0s");
    assert!(code != Some(0) && said.contains("[[watch]]"), "{said}");
    watch(&root.join("out"));
    let (code, said) = once("0s");
    assert!(code != Some(0) && said.contains("incoming"), "{said}");
    std::fs::create_dir(&incoming).unwrap();
    // The jobs stay in the queue.
    assert_eq!(call(&["queue", "new", "tv"]).0, Some(0));
    assert_eq!(call(&["queue", "pause", "tv"]).0, Some(0));
    watch(&incoming.join("done"));
    let (code, said) = once("0s");
    assert!(code != Some(0) && said.contains("encoded again"), "{said}");
    watch(&root.join("out"));

    let jobs = || {
        let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
        store.jobs(None).unwrap()
    };
    let episode = incoming.join(EPISODE);
    let media = std::fs::read(root.join("library").join(EPISODE)).unwrap();
    std::fs::write(&episode, &media[..20]).unwrap();
    assert_eq!(once("1h").0, Some(0));
    // It has grown, so the time starts again.
    std::fs::write(&episode, &media).unwrap();
    std::fs::write(incoming.join("Broken.S01E09.mkv"), "no video").unwrap();
    assert_eq!(once("1s").0, Some(0));
    assert_eq!(jobs().len(), 0);
    std::thread::sleep(Duration::from_millis(1100));
    let (code, said) = once("1s");
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Broken.S01E09.mkv was not queued"), "{said}");
    assert_eq!(jobs().len(), 1);
    assert_eq!(jobs()[0].queue, "tv");
    assert_eq!(jobs()[0].title, "The Test Show");

    let (code, said) = once("0s");
    assert_eq!((code, said.as_str()), (Some(0), ""));
    std::fs::write(incoming.join("Broken.S01E09.mkv"), "still no video").unwrap();
    assert!(once("0s").1.contains("Broken.S01E09.mkv was not queued"));
    assert_eq!(jobs().len(), 1);
}

/// G17.1: the schedule counts in the machine's own time zone, under a change by hand.
#[test]
fn a_machine_follows_its_schedule() {
    use x_time::jiff::{ToSpan, tz::TimeZone};

    let f = FleetFixture::new();
    // Far from every machine that runs this, or not: the times are the zone's. It is one where the
    // day does not end soon, or the text would say "from tomorrow 00:01", and where no clock change
    // is near. At least one of the two always is.
    let (zone, now) = ["Pacific/Auckland", "Europe/Berlin"]
        .into_iter()
        .map(|zone| {
            (
                zone,
                x_time::now().with_time_zone(TimeZone::get(zone).unwrap()),
            )
        })
        .find(|(_, now)| (6..22).contains(&now.hour()))
        .unwrap();
    let clock = |at: x_time::jiff::Zoned| format!("{:02}:{:02}", at.hour(), at.minute());
    let from = clock(now.checked_sub(2.hours()).unwrap());
    // At least a minute, for a slow machine to see the first state.
    let to = clock(now.checked_add(2.minutes()).unwrap());
    let text = std::fs::read_to_string(&f.hosts).unwrap();
    let at = text.find("slots = 1\n").unwrap() + "slots = 1\n".len();
    let schedule = format!(
        "time_zone = \"{zone}\"\nyield = true\n[[host.xdis.schedule]]\nfrom = \"{from}\"\nto = \"{to}\"\nslots = 2\n"
    );
    let name = text[..at].rsplit("name = \"").next().unwrap();
    let name = name.split('"').next().unwrap().to_owned();
    // The schedule is a table of its own, so it goes after the machine's other settings.
    let end = text[at..].find("[[host]]").map_or(text.len(), |n| at + n);
    let edited = format!("{}{schedule}{}", &text[..end], &text[end..]);
    std::fs::write(&f.hosts, edited).unwrap();

    let _coordinator = f.daemon();
    let deadline = Instant::now() + PATIENCE;
    while fleet_host(&f, &name)["online"] != true {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(100));
    }
    let host = fleet_host(&f, &name);
    assert_eq!(host["slots"], 2, "{host}");
    assert_eq!(host["rules"], json!({"slots": "schedule"}));
    assert_eq!(host["next"]["text"], format!("from {to}: slots 1"));
    let out = f.command(&["fleet"]).output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(shown.contains("slots by schedule"), "{shown}");
    assert!(shown.contains(&format!("from {to}: slots 1")), "{shown}");

    fleet_json(&f, &["fleet", "set", &name, "slots=3", "--json"]);
    let host = fleet_host(&f, &name);
    assert_eq!(
        (&host["slots"], &host["normal_slots"]),
        (&json!(3), &json!(2))
    );
    assert!(
        host.get("rules").is_none() && host.get("next").is_none(),
        "{host}"
    );
    fleet_json(&f, &["fleet", "reset", &name, "--json"]);
    assert_eq!(fleet_host(&f, &name)["rules"]["slots"], "schedule");

    let deadline = Instant::now() + Duration::from_secs(120) + PATIENCE;
    while fleet_host(&f, &name)["slots"] != 1 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_secs(1));
    }
    let store = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
    assert!(store.events(0, 1000).unwrap().iter().any(|event| {
        event.kind == "setting"
            && event.body["host"] == name.as_str()
            && event.body["source"] == "schedule"
            && event.body["new"] == 1
    }));
}

/// G17.2: a machine steps back while somebody uses it, says why, and obeys `resume`.
#[test]
fn a_machine_steps_back_for_other_programs() {
    let f = FleetFixture::empty();
    let text = std::fs::read_to_string(&f.hosts).unwrap();
    // `south` is the last one in the file.
    let rule = "[host.xdis.busy]\nprograms = [\"blender\"]\nquiet = \"1s\"\npause = true\n";
    std::fs::write(&f.hosts, format!("{text}{rule}")).unwrap();
    let proc = f.fixture.root().join("proc");
    let _coordinator = f.daemon_with(|daemon| {
        daemon.env("XCAL_XDIS2_PROC", &proc);
    });
    let wait = |what: &str, met: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let fleet = fleet_json(&f, &["fleet", "--json"]);
            if met(&fleet) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: {fleet}\n{}",
                f.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let south = |fleet: &Value| {
        let hosts = fleet["hosts"].as_array().unwrap();
        hosts.iter().find(|h| h["name"] == "south").unwrap().clone()
    };
    wait("a machine without /proc", &|fleet| {
        fleet["notes"].to_string().contains("south does not say")
    });
    let blender = proc.join("77");
    let start = || {
        std::fs::create_dir_all(&blender).unwrap();
        let stat = "77 (blender) S 1 77 77 0 -1 0 0 0 0 0 5 0 0 0 20 0 1 0";
        std::fs::write(blender.join("stat"), stat).unwrap();
        std::fs::write(blender.join("cmdline"), "/usr/bin/blender\0scene").unwrap();
    };
    start();
    std::fs::write(proc.join("stat"), "cpu  9 0 9 9 0 0 0 0 0 0\n").unwrap();
    wait("blender", &|fleet| south(fleet)["paused"].is_object());
    let host = fleet_host(&f, "south");
    assert_eq!(host["busy"], "blender is running");
    assert!(fleet_host(&f, "north").get("paused").is_none());
    let out = f.command(&["fleet"]).output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        shown.contains("stepped back: blender is running"),
        "{shown}"
    );

    fleet_json(&f, &["fleet", "resume", "south", "--json"]);
    std::thread::sleep(Duration::from_secs(7));
    assert!(fleet_host(&f, "south").get("paused").is_none());
    // After a quiet time the rule counts again.
    std::fs::remove_dir_all(&blender).unwrap();
    wait("blender gone", &|fleet| {
        let stats = &south(fleet)["stats"];
        stats["others"].is_object() && stats["others"]["program"].is_null()
    });
    std::thread::sleep(Duration::from_secs(3));
    start();
    wait("blender again", &|fleet| south(fleet)["paused"].is_object());
    std::fs::remove_dir_all(&blender).unwrap();
    wait("quiet", &|fleet| south(fleet).get("paused").is_none());
    let store = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
    let log = format!("{:?}", store.events(0, 1000).unwrap());
    assert!(log.contains("south steps back: blender is running") && log.contains("south goes on"));
}

/// G15.4, with stand-ins for systemd and the kernel's files: running and later tasks go into the
/// control group, and a machine whose user has none says what it does instead.
#[test]
fn a_machine_is_held_to_a_share_of_its_processor() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let (bin, proc, groups) = (root.join("systemd"), root.join("proc"), root.join("groups"));
    for folder in [&bin, &proc, &groups] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(root.join("lingers"), "yes").unwrap();
    let script = r#"#!/bin/sh
root=$(dirname "$(dirname "$0")")
case "$(basename "$0") $*" in
  loginctl*) cat "$root/lingers" ;;
  *ControlGroup*) echo /user.slice/xdis2.slice ;;
  *CPUQuota=*%*)
    mkdir -p "$root/groups/user.slice/xdis2.slice"
    all="$*"
    quota=${all##*CPUQuota=}
    echo "${quota%\%}000 100000" > "$root/groups/user.slice/xdis2.slice/cpu.max" ;;
  *CPUQuota=*) echo "max 100000" > "$root/groups/user.slice/xdis2.slice/cpu.max" ;;
  busctl*StartTransientUnit*)
    while [ "$1" != au ]; do shift; done
    shift 2
    while [ $# -gt 1 ]; do
      mkdir -p "$root/proc/$1"
      echo "0::/user.slice/xdis2.slice/one.scope" > "$root/proc/$1/cgroup"
      shift
    done ;;
esac
"#;
    for name in ["systemctl", "busctl", "loginctl"] {
        let program = bin.join(name);
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        await_executable(&program);
    }
    // G17.3: `south` says how hot it is, and `north` does not.
    let heat = root.join("heat");
    std::fs::write(&heat, r#"{"label":"air","value":70,"unit":"°C"}"#).unwrap();
    let config = root.join("xdis2.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!(
        "\n[[sensor]]\nhost = \"south\"\ncommand = [\"cat\", {heat:?}]\n"
    ));
    std::fs::write(&config, text).unwrap();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let hosts = hosts.replace("slots = 1\n", "slots = 1\nmax_temp = 80\n");
    std::fs::write(&f.hosts, hosts).unwrap();
    let path = std::env::var("PATH").unwrap();
    let _coordinator = f.daemon_with(|daemon| {
        daemon
            .env("XCAL_XDIS2_PROC", &proc)
            .env("XCAL_XDIS2_CGROUP", &groups)
            .env("XDIS2_FAKE_DELAY", "3")
            .env("PATH", format!("{}:{path}", bin.display()));
    });
    let wait = |met: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let north = fleet_host(&f, "north");
            if met(&north) {
                return;
            }
            assert!(Instant::now() < deadline, "{north}\n{}", f.diagnostics());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let held = || std::fs::read_dir(&proc).unwrap().count();
    wait(&|north| north["online"] == true);
    // It takes the three chunks one after the other.
    fleet_json(&f, &["fleet", "drain", "south", "here", "--json"]);
    let added = f
        .command(&["job", "add", "-p", "test", "-o"])
        .arg(root.join("out"))
        .arg(root.join("library"))
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", err(&added));
    let mut client = f.command(&["job", "run", "1"]);
    let mut client = client
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait(&|north| north["running"].as_u64() > Some(0));
    assert_eq!(held(), 0);

    fleet_json(&f, &["fleet", "set", "north", "cpu=50%", "--json"]);
    wait(&|north| north["share"]["by"] == "control group");
    // The one that tries it, and the tasks that ran already.
    let before = held();
    assert!(before >= 2, "{before}");
    let threads = std::thread::available_parallelism().unwrap().get();
    let limit = std::fs::read_to_string(groups.join("user.slice/xdis2.slice/cpu.max")).unwrap();
    assert_eq!(limit, format!("{}000 100000\n", threads * 50));
    let out = f.command(&["fleet"]).output().unwrap();
    let shown = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        shown.contains("cpu 50% by control group (normally 100%)"),
        "{shown}"
    );
    wait(&|_| held() > before);

    // A slow machine may miss a reading, so south's can come late.
    let deadline = Instant::now() + PATIENCE;
    loop {
        let notes = fleet_json(&f, &["fleet", "--json"])["notes"].to_string();
        if notes.contains("north reports no temperature") && !notes.contains("south reports") {
            break;
        }
        assert!(Instant::now() < deadline, "{notes}\n{}", f.diagnostics());
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::write(&heat, r#"{"label":"air","value":99,"unit":"°C"}"#).unwrap();
    let deadline = Instant::now() + PATIENCE;
    let south = loop {
        let south = fleet_host(&f, "south");
        if south["cpu"].is_number() {
            break south;
        }
        assert!(Instant::now() < deadline, "{south}\n{}", f.diagnostics());
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(south["cpu"].as_u64() < Some(100), "{south}");
    assert_eq!(south["rules"]["cpu"], "heat and power");
    let held = south["held"].as_str().unwrap();
    assert!(held.contains("80 °C is the most"), "{held}");
    // Nobody measures it any more.
    std::fs::remove_file(&heat).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while fleet_host(&f, "south")["cpu"].is_number() {
        assert!(Instant::now() < deadline, "{}", f.diagnostics());
        std::thread::sleep(Duration::from_millis(500));
    }

    fleet_json(&f, &["fleet", "reset", "north", "--json"]);
    wait(&|north| north.get("share").is_none() && north.get("cpu").is_none());
    let limit = std::fs::read_to_string(groups.join("user.slice/xdis2.slice/cpu.max")).unwrap();
    assert_eq!(limit, "max 100000\n");

    std::fs::write(root.join("lingers"), "no").unwrap();
    fleet_json(&f, &["fleet", "set", "north", "cpu=50%", "--json"]);
    if cfg!(target_os = "linux") {
        wait(&|north| {
            north["share"]["why"]
                .as_str()
                .is_some_and(|why| why.contains("enable-linger"))
        });
    } else {
        // Nothing holds tasks to some of the cores here.
        wait(&|north| north.get("cpu").is_none());
    }
    client.kill().unwrap();
    client.wait().unwrap();
}

/// The same program as another build: with another hash, and it still runs.
fn other_build(to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_xdis2"), to).unwrap();
    if cfg!(target_os = "macos") {
        // A changed file needs a new signature, which is change enough.
        let signed = Command::new("codesign")
            .args(["--force", "--sign", "-", "--identifier", "another-build"])
            .arg(to)
            .output()
            .unwrap();
        assert!(signed.status.success(), "{signed:?}");
    } else {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(to).unwrap();
        file.write_all(b"another build").unwrap();
    }
    await_executable(to);
}

/// G13.6: another build is reported, and replaced while a chunk runs on under it.
#[test]
fn an_upgrade_replaces_the_program_under_a_running_chunk() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let program = root.join("north-bin/xdis2");
    other_build(&program);
    let old = std::fs::read(&program).unwrap();
    let own = std::fs::read(env!("CARGO_BIN_EXE_xdis2")).unwrap();
    assert!(old != own);
    let text = std::fs::read_to_string(&f.hosts).unwrap();
    let named = format!("agent = {:?}", env!("CARGO_BIN_EXE_xdis2"));
    let text = text.replacen(
        &named,
        &format!("agent = {:?}", program.to_str().unwrap()),
        1,
    );
    std::fs::write(&f.hosts, text).unwrap();
    let (mut coordinator, _client) = held_fleet(&f);
    let daemon = coordinator.0.as_mut().unwrap();
    await_child(
        daemon,
        || running_on(&f, "north").is_some(),
        || f.diagnostics(),
    );
    let task = running_on(&f, "north").unwrap();
    let notes = || fleet_json(&f, &["fleet", "--json"])["notes"].to_string();
    // It needs what both machines say of themselves, and one of them may still be connecting.
    await_child(
        daemon,
        || notes().contains("runs on north; `xdis2 fleet upgrade`"),
        || format!("{}\n{}", notes(), f.diagnostics()),
    );

    let upgrade = |args: &[&str]| {
        let out = f
            .command(&["fleet", "upgrade"])
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}\n{errors}");
        text
    };
    let text = upgrade(&[]);
    assert!(
        text.contains("is replaced") && text.contains("south: up to date"),
        "{text}"
    );
    assert!(std::fs::read(&program).unwrap() == own);
    await_child(daemon, || notes() == "null", || f.diagnostics());
    std::fs::write(root.join("go-on"), "").unwrap();
    await_child(daemon, || f.fixture.output().is_file(), || f.diagnostics());
    let after = encodes(&f).into_iter().find(|t| t.id == task.id).unwrap();
    assert_eq!(after.epoch, task.epoch, "{after:?}");

    upgrade(&["north", "--rollback"]);
    assert!(std::fs::read(&program).unwrap() == old);
    // Nothing that is not an xdis2 is installed.
    let wrong = f
        .command(&["fleet", "upgrade", "north", "--from", "/bin/echo"])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(std::fs::read(&program).unwrap() == old);
}

#[test]
fn one_host_indexes_and_the_other_copies_it() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let hold = root.join("release");
    let mut coordinator = f.daemon_with(|daemon| {
        daemon
            .env("XDIS2_FAKE_INDEX_DELAY", "1")
            .env("XDIS2_FAKE_HOLD", &hold);
    });
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    release_when_both_encode(&f, &hold, coordinator.0.as_mut().unwrap());
    await_child(
        coordinator.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    assert!(client.wait_with_output().unwrap().status.success());
    let log = f.fixture.log();
    let indexes = log.iter().filter(|line| line.ends_with("index")).count();
    assert_eq!(indexes, 1, "{log:?}");
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let tasks = store.tasks(1).unwrap();
    let hosts: std::collections::BTreeSet<_> = tasks
        .iter()
        .filter(|task| task.kind == xdis_core::TaskKind::Encode)
        .filter_map(|task| task.host.clone())
        .collect();
    assert_eq!(
        hosts.len(),
        2,
        "both hosts encoded from one index: {}",
        f.diagnostics()
    );
    let copies: Vec<_> = store
        .events(0, 500)
        .unwrap()
        .into_iter()
        .filter(|event| event.body["direction"] == "index")
        .collect();
    assert_eq!(copies.len(), 1);
    assert!(copies[0].body["error"].is_null(), "{:?}", copies[0].body);
}

/// Some real sources: over half the packets have no PTS, and BestSource takes a
/// wrong rate from the rest.
#[test]
fn restores_the_rate_of_a_source_with_missing_timestamps() {
    let f = Fixture::new();
    let path = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let pts: Vec<_> = (0..300)
        .map(|i| (i % 2 == 0).then(|| (f64::from(i) * 1001.0 / 24.0).round() as i64))
        .collect();
    let video = &mut media["streams"][0];
    video["codec_name"] = json!("vc1");
    video["field_order"] = json!("progressive");
    video["avg_frame_rate"] = json!("24000/1001");
    video["packets"] = json!(300);
    video["test_pts"] = json!(pts);
    video["test_inferred_rate"] = json!("19001/1000");
    std::fs::write(&path, media.to_string()).unwrap();
    std::fs::write(
        f.root().join("xdis2.toml"),
        std::fs::read_to_string(f.root().join("xdis2.toml"))
            .unwrap()
            .replace(
                "video = { chunk_seconds = 5 }",
                "track_names = \"clean\"\nvideo = { chunk_seconds = 5, pixel_format = \"yuv420p10le\", svt_av1_params = \"tune=0\", settings_tag = true }",
            ),
    )
    .unwrap();
    f.add();
    let spec = f.show()["spec"].clone();
    assert_eq!(spec["decision"]["assume_rate"], true);
    assert_eq!(spec["decision"]["frames"], 300);
    // An index that says something else is thrown away, not trusted and not fatal.
    let spec: xdis_core::Spec = serde_json::from_value(spec).unwrap();
    let index =
        xdis_pipeline::Layout::new(&f.root().join("scratch")).index_file(&spec.source_key(), 0);
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, "another file's index").unwrap();
    assert!(f.job_run(&[]).status.success());
    assert_eq!(f.log().iter().filter(|line| *line == "index").count(), 1);
    let out = f.probe(&f.output());
    assert_eq!(out["streams"][0]["pix_fmt"], "yuv420p10le");
    assert_eq!(out["streams"][0]["avg_frame_rate"], "24000/1001");
    assert_eq!(out["streams"][1]["tags"]["title"], "English 5.1");
    let tag: Value = serde_json::from_str(
        out["streams"][0]["tags"]["XDIS_ENCODE_SETTINGS"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(tag["svt_av1_params"], "tune=0");
    assert_eq!(tag["svt_av1_version"], "v9.9-fake");
}

#[test]
fn a_recipe_named_without_its_folder_still_publishes_beside_itself() {
    let f = Fixture::new();
    let here = f.root().join("recipes");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::write(
        here.join("show.toml"),
        "name = \"Show\"\ninput = [\"../library\"]\noutput = \"published\"\nprofile = \"test\"\n",
    )
    .unwrap();
    let add = f
        .command(&["job", "add", "show.toml"])
        .current_dir(&here)
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let output = PathBuf::from(f.show()["spec"]["output"].as_str().unwrap());
    // The command sees its own folder without symlinks (macOS's temporary folder is one).
    let here = here.canonicalize().unwrap();
    assert_eq!(output.parent().unwrap(), here.join("published"));
    // The job runs from another folder, as the coordinator does.
    assert!(f.job_run(&[]).status.success());
    assert!(output.is_file());
}

#[test]
fn a_reader_that_leaves_early_is_not_an_error() {
    let f = Fixture::new();
    f.add();
    let mut show = f
        .command(&["job", "show", "1", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(show.stdout.take());
    let out = show.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn counts_frames_when_each_field_has_a_packet() {
    let f = Fixture::new();
    let path = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    media["streams"][0]["packets"] = json!(750);
    media["streams"][0]["test_field_packets"] = json!(true);
    media["streams"][0]["test_inferred_rate"] = json!("60000/1001");
    std::fs::write(&path, media.to_string()).unwrap();
    f.add();
    let decision = f.show()["spec"]["decision"].clone();
    assert_eq!(
        (&decision["frames"], &decision["rate"]),
        (&json!(750), &json!("60000/1001"))
    );
    assert!(f.job_run(&[]).status.success());
}

#[test]
fn two_sources_share_a_checked_staging_transfer() {
    let f = FleetFixture::new();
    let original = f.fixture.root().join("library").join(EPISODE);
    let second = original.with_file_name(EPISODE.replace("S01E02", "S01E03"));
    let mut contents = std::fs::read(&original).unwrap();
    contents.push(b'\n');
    std::fs::write(&second, contents).unwrap();
    f.fixture.add();
    let mut coordinator = f.daemon();
    for args in [
        ["fleet", "drain", "north"],
        ["fleet", "drain", "south"],
        ["fleet", "slots", "north=3"],
    ] {
        assert!(f.command(&args).status().unwrap().success());
    }
    let clients = ["1", "2"].map(|job| {
        f.command(&["job", "run", job])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let [mut first, second_client] = clients;
    let db = xdis_store::Store::open(&f.fixture.root().join("fleet.db")).unwrap();
    await_child(
        &mut first,
        || {
            [1, 2].into_iter().all(|id| {
                db.job(id)
                    .is_ok_and(|job| job.state == xdis_core::JobState::Open)
            })
        },
        || f.diagnostics(),
    );
    assert!(
        f.command(&["fleet", "resume", "north"])
            .status()
            .unwrap()
            .success()
    );
    await_child(
        coordinator.0.as_mut().unwrap(),
        || {
            [1, 2].into_iter().all(|id| {
                db.job(id)
                    .is_ok_and(|job| job.state == xdis_core::JobState::Published)
            })
        },
        || format!("{}\n{:?}", f.diagnostics(), db.events(0, 200).unwrap()),
    );
    for client in [first, second_client] {
        let out = client.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stderr),
            f.diagnostics()
        );
    }
    let pushes: Vec<_> = db
        .events(0, 200)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "transfer" && event.body["direction"] == "push")
        .collect();
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert!(
        pushes
            .iter()
            .all(|event| event.body["host"] == "north" && event.body["batch_files"] == 2),
        "{pushes:?}"
    );
    assert!(original.is_file() && second.is_file());
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs systemd")]
fn coordinator_accepts_an_inherited_socket_and_guards_the_ledger() {
    let f = Fixture::new();
    let root = f.root();
    let address = root.join("sock/xdis2.sock");
    std::fs::create_dir(address.parent().unwrap()).unwrap();
    std::fs::set_permissions(
        address.parent().unwrap(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    // The same descriptor and environment contract systemd supplies, with a private socket.
    let script = r#"
import os, socket, sys
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.bind(sys.argv[1])
os.chmod(sys.argv[1], 0o600)
sock.listen()
fd = sock.detach()
if fd != 3:
    os.dup2(fd, 3)
    os.close(fd)
os.set_inheritable(3, True)
os.environ.update(LISTEN_PID=str(os.getpid()), LISTEN_FDS='1')
os.execv(sys.argv[2], sys.argv[2:])
"#;
    let command = f.command(&["daemon", "--scratch"]);
    let mut process = DaemonProcess(Some(
        Command::new("python3")
            .args(["-c", script])
            .arg(&address)
            .arg(command.get_program())
            .args(command.get_args())
            .envs(
                command
                    .get_envs()
                    .filter_map(|(key, value)| value.map(|value| (key, value))),
            )
            .arg(root.join("scratch"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    await_child(
        process.0.as_mut().unwrap(),
        || std::os::unix::net::UnixStream::connect(&address).is_ok(),
        || "inherited listener did not start".into(),
    );
    let snapshot = f.command(&["fleet", "--json"]).output().unwrap();
    assert!(
        snapshot.status.success(),
        "{}",
        String::from_utf8_lossy(&snapshot.stderr)
    );
    let duplicate = Command::new(env!("CARGO_BIN_EXE_xdis2"))
        .arg("--config")
        .arg(root.join("xdis2.toml"))
        .arg("--db")
        .arg(root.join("fleet.db"))
        .arg("--socket")
        .arg(root.join("sock/other.sock"))
        .arg("daemon")
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("locked by another coordinator"));
    process.crash();
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "needs GNU mv on the worker")]
fn runtime_push_verifies_the_bundle_before_switching_the_host() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let built = root.join("built");
    let remote = root.join("remote runtime");
    std::fs::create_dir_all(built.join("bin")).unwrap();
    let ffmpeg = built.join("bin/ffmpeg");
    std::fs::write(&ffmpeg, "tools for this runtime").unwrap();
    let checksum = xdis_pipeline::files::sha256_file(&ffmpeg).unwrap();
    std::fs::write(
        built.join("SHA256SUMS"),
        format!("{checksum}  bin/ffmpeg\n"),
    )
    .unwrap();
    let push = || {
        f.command(&["runtime", "push", "north", "--from"])
            .arg(&built)
            .arg("--to")
            .arg(&remote)
            .output()
            .unwrap()
    };
    let first = push();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let version = remote.canonicalize().unwrap();
    assert_eq!(
        std::fs::read_to_string(remote.join("bin/ffmpeg")).unwrap(),
        "tools for this runtime"
    );
    let retry = push();
    assert!(
        retry.status.success(),
        "{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert_eq!(remote.canonicalize().unwrap(), version);
    let default = f
        .command(&["runtime", "push", "north", "--from"])
        .arg(&built)
        .output()
        .unwrap();
    assert!(
        default.status.success(),
        "{}",
        String::from_utf8_lossy(&default.stderr)
    );
    let manifest = f
        .command(&["runtime", "manifest", "--json"])
        .output()
        .unwrap();
    assert!(
        manifest.status.success(),
        "{}",
        String::from_utf8_lossy(&manifest.stderr)
    );
    let manifest: Value = serde_json::from_slice(&manifest.stdout).unwrap();
    assert_eq!(
        manifest["dir"],
        root.join("home/.local/share/xdis-runtime")
            .to_str()
            .unwrap()
    );
    std::fs::write(&ffmpeg, "tampered").unwrap();
    let bad = push();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("differs from its recorded checksums"));
    assert_eq!(remote.canonicalize().unwrap(), version);
}

#[test]
fn doctor_checks_the_remote_agent_and_the_returned_encode() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let runtime = root.join("fake-runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::write(runtime.join("pinned"), "fixture runtime").unwrap();
    let config = root.join("xdis2.toml");
    let current = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        current.replace(
            "[tools]\n",
            &format!("[tools]\nruntime = {:?}\n", runtime.to_str().unwrap()),
        ),
    )
    .unwrap();
    let result = f.command(&["doctor", "north", "--json"]).output().unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let reports: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reports[0]["host"], "north");
    let checks = reports[0]["checks"].as_array().unwrap();
    assert!(checks.iter().all(|check| check["ok"] == true));
    assert_eq!(
        checks
            .iter()
            .map(|check| check["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "reachable",
            "agent",
            "runtime",
            "FFmpeg",
            "scratch",
            "push",
            "encode",
            "pull"
        ]
    );
}

/// An HDR10 source whose mastering display and light levels are in its pictures only, with a
/// Dolby Vision 8.1 layer: every chunk and the published file carry the HDR10 metadata, and the
/// plan says what happens to the RPU, which these settings leave out.
#[test]
fn an_hdr10_source_publishes_with_its_metadata() {
    let f = Fixture::new();
    let path = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let video = &mut media["streams"][0];
    video["codec_name"] = json!("hevc");
    video["field_order"] = json!("progressive");
    video["avg_frame_rate"] = json!("24000/1001");
    video["pix_fmt"] = json!("yuv420p10le");
    video["color_space"] = json!("bt2020nc");
    video["color_primaries"] = json!("bt2020");
    video["color_transfer"] = json!("smpte2084");
    video["side_data_list"] = json!([{"side_data_type": "DOVI configuration record", "dv_profile": 8,
        "rpu_present_flag": 1, "el_present_flag": 0, "bl_present_flag": 1, "dv_bl_signal_compatibility_id": 1}]);
    media["frames"] = json!([{"side_data_list": [
        {"side_data_type": "Mastering display metadata", "red_x": "34000/50000", "red_y": "16000/50000",
         "green_x": "13250/50000", "green_y": "34500/50000", "blue_x": "7500/50000", "blue_y": "3000/50000",
         "white_point_x": "15635/50000", "white_point_y": "16450/50000",
         "min_luminance": "50/10000", "max_luminance": "40000000/10000"},
        {"side_data_type": "Content light level metadata", "max_content": 1000, "max_average": 400},
        {"side_data_type": "Dolby Vision RPU Data"}]}]);
    std::fs::write(&path, media.to_string()).unwrap();
    std::fs::write(
        f.root().join("xdis2.toml"),
        std::fs::read_to_string(f.root().join("xdis2.toml"))
            .unwrap()
            .replace(
                "video = { chunk_seconds = 5 }",
                "video = { chunk_seconds = 5, settings_tag = true, dolby_vision = \"drop\" }",
            ),
    )
    .unwrap();
    let (src, out) = (f.root().join("library"), f.root().join("out"));
    let o = f.run(
        &[
            "plan",
            src.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
            "-p",
            "test",
        ],
        &[],
    );
    let plan = String::from_utf8_lossy(&o.stdout);
    assert!(
        plan.contains("HDR10") && plan.contains("drops Dolby Vision profile 8.1 RPU"),
        "{plan}"
    );
    f.add();
    let hdr = f.show()["spec"]["decision"]["hdr"].clone();
    assert_eq!(hdr["light"], json!([1000, 400]));
    assert!(f.job_run(&[]).status.success());
    let out = f.probe(&f.output());
    let v = &out["streams"][0];
    assert_eq!(
        [
            &v["color_space"],
            &v["color_primaries"],
            &v["color_transfer"]
        ],
        [&json!("bt2020nc"), &json!("bt2020"), &json!("smpte2084")]
    );
    let side = v["side_data_list"].as_array().unwrap();
    assert_eq!(side[0]["max_luminance"], "40000000/10000");
    assert_eq!(side[1]["max_content"], 1000);
    let tag: Value =
        serde_json::from_str(v["tags"]["XDIS_ENCODE_SETTINGS"].as_str().unwrap()).unwrap();
    assert_eq!(tag["hdr"], "HDR10");
    assert_eq!(tag["hdr_dropped"], json!(["Dolby Vision profile 8.1 RPU"]));
}

/// The plan keeps Dolby Vision unless it is told otherwise.
#[test]
fn a_plan_says_what_dolby_vision_becomes() {
    let f = Fixture::new();
    let path = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let video = &mut media["streams"][0];
    video["codec_name"] = json!("hevc");
    video["field_order"] = json!("progressive");
    video["pix_fmt"] = json!("yuv420p10le");
    video["color_transfer"] = json!("smpte2084");
    video["side_data_list"] = json!([{"side_data_type": "DOVI configuration record", "dv_profile": 7,
        "rpu_present_flag": 1, "el_present_flag": 1, "bl_present_flag": 1, "dv_bl_signal_compatibility_id": 6}]);
    std::fs::write(&path, media.to_string()).unwrap();
    let (src, out) = (f.root().join("library"), f.root().join("out"));
    let (src, out) = (src.to_str().unwrap(), out.to_str().unwrap());
    let o = f.run(&["plan", src, "-o", out, "-p", "test"], &[]);
    let plan = String::from_utf8_lossy(&o.stdout);
    assert!(
        plan.contains(
            "HDR10, Dolby Vision 7.6 to 10.1, drops Dolby Vision profile 7.6 enhancement layer"
        ),
        "{plan}"
    );
}

/// The real tools on a real clip: set `XDIS2_TEST_RUNTIME` to a runtime bundle and
/// `XDIS2_TEST_DOLBY_VISION` to a few seconds of HEVC with Dolby Vision 7.6, 8.1 or 8.4. FFmpeg
/// finds the metadata on every frame of the published file, whose picture is less high. A file
/// that was published without it gets it, and no chunk is encoded again.
#[test]
fn a_real_clip_keeps_its_dolby_vision() {
    let set = |name| std::env::var_os(name).map(PathBuf::from);
    let (Some(runtime), Some(clip)) = (set("XDIS2_TEST_RUNTIME"), set("XDIS2_TEST_DOLBY_VISION"))
    else {
        eprintln!("skipped: XDIS2_TEST_RUNTIME or XDIS2_TEST_DOLBY_VISION is not set");
        return;
    };
    let f = Fixture::new();
    let configure = |more: &str| {
        let text = format!(
            "[tools]\nruntime = {:?}\n\n[profile.test]\naudio = {{ mode = \"none\" }}\n\
             video = {{ chunk_seconds = 5, preset = 12, height = 720, settings_tag = true{more} }}\n",
            runtime.display().to_string()
        );
        std::fs::write(f.root().join("xdis2.toml"), text).unwrap();
    };
    let path = f.root().join("library").join(EPISODE);
    std::fs::copy(&clip, &path).unwrap();
    // How many frames have the metadata, of how many, and the header's record of it.
    let found = || -> (usize, usize, Option<Value>) {
        let entries = "frame=pts:frame_side_data=side_data_type:stream=height:stream_side_data";
        let o = Command::new(runtime.join("bin/ffprobe"))
            .args(["-v", "error", "-select_streams", "v:0", "-of", "json"])
            .args(["-show_frames", "-show_streams", "-show_entries", entries])
            .arg(f.output())
            .output()
            .unwrap();
        let out: Value = serde_json::from_slice(&o.stdout).unwrap();
        let side = |of: &Value, kind: &str| {
            let list = of["side_data_list"].as_array().cloned();
            let mut list = list.unwrap_or_default().into_iter();
            list.find(|d| d["side_data_type"] == kind)
        };
        let frames = out["frames"].as_array().unwrap();
        let with = frames
            .iter()
            .filter(|f| side(f, "Dolby Vision Metadata").is_some());
        let record = side(&out["streams"][0], "DOVI configuration record");
        (with.count(), frames.len(), record)
    };
    let kept = |frames: usize| {
        let (with, all, record) = found();
        assert_eq!((with, all), (frames, frames));
        let record = record.expect("a Dolby Vision configuration");
        let fields = (&record["dv_profile"], &record["el_present_flag"]);
        assert_eq!(fields, (&json!(10), &json!(0)));
    };

    configure(", dolby_vision = \"drop\"");
    f.add();
    let frames = f.show()["spec"]["decision"]["frames"].as_u64().unwrap() as usize;
    assert!(f.job_run(&[]).status.success());
    let (with, all, record) = found();
    assert_eq!((with, all), (0, frames));
    assert!(record.is_none());

    configure("");
    let dir = |name: &str| f.root().join(name).display().to_string();
    let (src, out, old, scratch) = (dir("library"), dir("out"), dir("old"), dir("scratch"));
    let add = ["job", "add", &src, "-o", &out, "-p", "test", "-q", "tv"];
    let add = [&add[..], &["--replace", "--keep-old", &old]].concat();
    assert!(f.run(&add, &[]).status.success());
    let run = [
        "job",
        "run",
        "2",
        "--local",
        "--min-free-mib",
        "0",
        "--scratch",
        &scratch,
    ];
    let o = f.run(&run, &[]);
    assert!(o.status.success());
    assert!(!String::from_utf8_lossy(&o.stderr).contains("chunk 0"));
    kept(frames);

    // From its chunks, in one go.
    std::fs::copy(&clip, path.with_file_name("Another.mkv")).unwrap();
    std::fs::remove_file(&path).unwrap();
    let out = dir("more");
    let add = ["job", "add", &src, "-o", &out, "-p", "test", "-q", "tv"];
    assert!(f.run(&add, &[]).status.success());
    let run = [
        "job",
        "run",
        "3",
        "--local",
        "--min-free-mib",
        "0",
        "--scratch",
        &scratch,
    ];
    assert!(f.run(&run, &[]).status.success());
    std::fs::copy(Path::new(&out).join("Another.av1.mkv"), f.output()).unwrap();
    kept(frames);
}

/// The same with the real tools: set `XDIS2_TEST_RUNTIME` to a runtime bundle (FFmpeg with
/// libx265 and libsvtav1, VapourSynth with BestSource) to run it. A 10-bit HEVC clip with its
/// HDR10 metadata in SEI only goes through two chunks and the mux, and the published file is read
/// back with that bundle's ffprobe, from the Matroska header and from the AV1 stream.
#[test]
fn a_real_hdr10_clip_keeps_its_tags_and_metadata() {
    let Some(runtime) = std::env::var_os("XDIS2_TEST_RUNTIME").map(PathBuf::from) else {
        eprintln!("skipped: XDIS2_TEST_RUNTIME is not set");
        return;
    };
    let (ffmpeg, ffprobe) = (runtime.join("bin/ffmpeg"), runtime.join("bin/ffprobe"));
    let f = Fixture::new();
    std::fs::write(
        f.root().join("xdis2.toml"),
        format!(
            "[tools]\nruntime = {:?}\n\n[profile.test]\naudio = {{ mode = \"none\" }}\n\
             video = {{ chunk_seconds = 5, preset = 10, settings_tag = true }}\n",
            runtime.display().to_string()
        ),
    )
    .unwrap();
    let path = f.root().join("library").join(EPISODE);
    let made = Command::new(&ffmpeg)
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=320x240:r=24000/1001:d=11")
        .args(["-frames:v", "240", "-pix_fmt", "yuv420p10le", "-c:v", "libx265"])
        .args([
            "-x265-params",
            "log-level=error:pools=2:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited:\
             master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=756,97",
        ])
        .args(["-color_range", "tv", "-colorspace", "bt2020nc"])
        .args(["-color_primaries", "bt2020", "-color_trc", "smpte2084"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    f.add();
    let o = f.job_run(&[]);
    assert!(o.status.success());

    let probe = |entries: &str, frames: bool| -> Value {
        let mut c = Command::new(&ffprobe);
        c.args(["-v", "error", "-select_streams", "v:0", "-of", "json"]);
        if frames {
            c.args(["-read_intervals", "%+#1", "-show_frames"]);
        }
        let o = c
            .args(["-show_entries", entries])
            .arg(f.output())
            .output()
            .unwrap();
        serde_json::from_slice(&o.stdout).unwrap()
    };
    let header = probe(
        "stream=color_range,color_space,color_primaries,color_transfer:stream_side_data",
        false,
    );
    let v = &header["streams"][0];
    assert_eq!(
        [
            &v["color_range"],
            &v["color_space"],
            &v["color_primaries"],
            &v["color_transfer"]
        ],
        [
            &json!("tv"),
            &json!("bt2020nc"),
            &json!("bt2020"),
            &json!("smpte2084")
        ],
        "{header}"
    );
    let record = |list: &Value, kind: &str| -> xdis_core::SideData {
        let found = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["side_data_type"] == kind)
            .unwrap_or_else(|| panic!("no {kind} in {list}"));
        serde_json::from_value(found.clone()).unwrap()
    };
    let want = xdis_core::Hdr {
        transfer: "smpte2084".into(),
        mastering: Some([
            13250, 34500, 7500, 3000, 34000, 16000, 15635, 16450, 10_000_000, 1,
        ]),
        light: Some([756, 97]),
    };
    let side = &v["side_data_list"];
    let problems = want.check(
        Some(&record(side, xdis_core::SideData::MASTERING)),
        Some(&record(side, xdis_core::SideData::LIGHT)),
    );
    assert!(problems.is_empty(), "header: {problems:?}");
    // The AV1 stream's own metadata OBUs, which players that ignore Matroska's header read.
    let frame = probe("frame=side_data_list", true);
    let side = &frame["frames"][0]["side_data_list"];
    let problems = want.check(
        Some(&record(side, xdis_core::SideData::MASTERING)),
        Some(&record(side, xdis_core::SideData::LIGHT)),
    );
    assert!(problems.is_empty(), "stream: {problems:?}");
}

/// G21.7 with the real tools (`XDIS2_TEST_RUNTIME`): an 8-bit BT.709 clip's primaries and
/// transfer, which its Y4M chunks lose, are in the published file's header and AV1 stream.
#[test]
fn a_real_sdr_clip_keeps_its_colour_tags() {
    let Some(runtime) = std::env::var_os("XDIS2_TEST_RUNTIME").map(PathBuf::from) else {
        eprintln!("skipped: XDIS2_TEST_RUNTIME is not set");
        return;
    };
    let f = Fixture::new();
    std::fs::write(
        f.root().join("xdis2.toml"),
        format!(
            "[tools]\nruntime = {:?}\n\n[profile.test]\naudio = {{ mode = \"none\" }}\n\
             video = {{ chunk_seconds = 5, preset = 10 }}\n",
            runtime.display().to_string()
        ),
    )
    .unwrap();
    let path = f.root().join("library").join(EPISODE);
    let made = Command::new(runtime.join("bin/ffmpeg"))
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=320x240:r=24000/1001:d=11")
        .args([
            "-frames:v",
            "240",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-vf",
        ])
        // The output options alone would lose to the frames' unknown values, as G21.7 found.
        .arg("setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    f.add();
    assert!(f.job_run(&[]).status.success());
    for frames in [false, true] {
        let mut c = Command::new(runtime.join("bin/ffprobe"));
        c.args(["-v", "error", "-select_streams", "v:0", "-of", "json"]);
        let entries = "color_range,color_space,color_primaries,color_transfer";
        if frames {
            c.args(["-read_intervals", "%+#1", "-show_frames", "-show_entries"])
                .arg(format!("frame={entries}"));
        } else {
            c.arg("-show_entries").arg(format!("stream={entries}"));
        }
        let o: Value = serde_json::from_slice(&c.arg(f.output()).output().unwrap().stdout).unwrap();
        let v = &o[if frames { "frames" } else { "streams" }][0];
        assert_eq!(
            [
                &v["color_range"],
                &v["color_space"],
                &v["color_primaries"],
                &v["color_transfer"]
            ],
            [
                &json!("tv"),
                &json!("bt709"),
                &json!("bt709"),
                &json!("bt709")
            ],
            "{o}"
        );
    }
    // And its colours, which the wrong matrix moves by up to 40 steps (G21.8). The averages are
    // made here: FFmpeg's scaler shifts chroma by where a file says that its samples are.
    let mean = |file: &Path| -> Vec<f64> {
        let o = Command::new(runtime.join("bin/ffmpeg"))
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(file)
            .args(["-frames:v", "24", "-pix_fmt", "yuv420p10le"])
            .args(["-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let (bytes, _) = o.stdout.as_chunks::<2>();
        let mut means = Vec::new();
        let frame = 320 * 240 * 3 / 2;
        assert_eq!(bytes.len(), 24 * frame);
        for (start, width, height, block) in [
            (0, 320, 240, 40),
            (320 * 240, 160, 120, 20),
            (320 * 240 * 5 / 4, 160, 120, 20),
        ] {
            for (top, left) in
                (0..height / block).flat_map(|y| (0..width / block).map(move |x| (y, x)))
            {
                let mut sum = 0.0;
                for at in (0..24).flat_map(|n| (0..block * block).map(move |i| (n, i))) {
                    let (n, i) = at;
                    let (y, x) = (top * block + i / block, left * block + i % block);
                    sum += f64::from(u16::from_le_bytes(bytes[n * frame + start + y * width + x]));
                }
                means.push(sum / (24 * block * block) as f64 / 4.0);
            }
        }
        means
    };
    let (was, is) = (mean(&path), mean(&f.output()));
    let worst = was
        .iter()
        .zip(&is)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(worst < 3.0, "off by {worst:.1}: {was:.0?} became {is:.0?}");
}

/// A fleet with a progressive source, so pieces can be cut from it. Its remote hosts have no
/// `library`, so they take chunks as pieces by default (G27.3).
fn piece_fleet() -> FleetFixture {
    let f = FleetFixture::empty();
    let source = f.fixture.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    media["streams"][0]["field_order"] = json!("progressive");
    std::fs::write(&source, media.to_string()).unwrap();
    f.fixture.add();
    f
}

fn run_fleet_job(f: &FleetFixture, coordinator: &mut DaemonProcess) {
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    await_child(
        coordinator.0.as_mut().unwrap(),
        || f.fixture.output().is_file(),
        || f.diagnostics(),
    );
    assert!(client.wait_with_output().unwrap().status.success());
}

fn files_named(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files_named(&path, name));
            } else if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().contains(name))
            {
                found.push(path);
            }
        }
    }
    found
}

/// G27.2: the remote hosts get only the pieces of the chunks they encode, cut by the
/// coordinator, one ahead per slot; no whole source goes to them, and every piece is deleted.
#[test]
fn piece_hosts_get_pieces_and_never_the_source() {
    let f = piece_fleet();
    let root = f.fixture.root();
    let mut coordinator = f.daemon();
    run_fleet_job(&f, &mut coordinator);
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let encodes: Vec<_> = store
        .tasks(1)
        .unwrap()
        .into_iter()
        .filter(|task| task.kind == xdis_core::TaskKind::Encode)
        .collect();
    assert_eq!(encodes.len(), 3);
    for task in &encodes {
        assert!(
            matches!(task.host.as_deref(), Some("north" | "south")),
            "{task:?}"
        );
        assert_eq!(task.attempts, 0, "{task:?}");
    }
    let events = store.events(0, 1000).unwrap();
    let directions: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "transfer")
        .map(|e| e.body["direction"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        directions.iter().filter(|d| *d == "piece").count(),
        3,
        "{directions:?}"
    );
    assert!(!directions.iter().any(|d| d == "push"), "{directions:?}");
    let cuts = f
        .fixture
        .log()
        .into_iter()
        .filter(|l| l.starts_with("cut "))
        .count();
    assert_eq!(cuts, 3);
    for host in ["north", "south"] {
        assert_eq!(
            files_named(&root.join(host), "source.mkv"),
            Vec::<PathBuf>::new()
        );
        let pieces = root.join(host).join("xdis2/pieces");
        assert_eq!(
            files_named(&pieces, ".mkv"),
            Vec::<PathBuf>::new(),
            "{host}"
        );
    }
    assert_eq!(
        files_named(&root.join("fleet-scratch/xdis2/pieces"), ".mkv").len(),
        0
    );
    assert!(store.pieces().unwrap().is_empty());
    assert!(store.whole_only().unwrap().is_empty());
}

/// G27.3: `fleet set north staging=whole` sends north the whole source while south keeps
/// getting pieces; `fleet` shows the change on top of hosts.toml, and `reset` ends it.
#[test]
fn a_live_change_sends_one_host_whole_sources() {
    let f = piece_fleet();
    let root = f.fixture.root();
    let mut coordinator = f.daemon();
    let fleet = |args: &[&str]| {
        let out = f.command(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let listed = fleet(&["fleet"]);
    assert!(
        listed.contains("north · ") && listed.contains(" · pieces"),
        "{listed}"
    );
    fleet(&["fleet", "set", "north", "staging=whole"]);
    let listed = fleet(&["fleet"]);
    let north = listed.lines().find(|l| l.starts_with("north ")).unwrap();
    assert!(
        north.contains("whole sources (normally pieces)"),
        "{listed}"
    );
    let refused = f
        .command(&["fleet", "set", "north", "staging=most"])
        .output()
        .unwrap();
    assert!(!refused.status.success());

    run_fleet_job(&f, &mut coordinator);
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let transfers: Vec<_> = store
        .events(0, 1000)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "transfer")
        .map(|e| {
            (
                e.body["host"].as_str().unwrap_or_default().to_owned(),
                e.body["direction"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(
        transfers.contains(&("north".into(), "push".into())),
        "{transfers:?}"
    );
    assert!(
        !transfers.contains(&("north".into(), "piece".into())),
        "{transfers:?}"
    );
    assert!(
        !transfers.contains(&("south".into(), "push".into())),
        "{transfers:?}"
    );
    assert!(
        store
            .tasks(1)
            .unwrap()
            .iter()
            .any(|t| t.host.as_deref() == Some("south") && t.kind == xdis_core::TaskKind::Encode)
    );

    fleet(&["fleet", "reset", "north"]);
    let listed = fleet(&["fleet"]);
    let north = listed.lines().find(|l| l.starts_with("north ")).unwrap();
    assert!(
        north.contains(" · pieces") && !north.contains("normally"),
        "{listed}"
    );
}

/// G27.2: a piece that fails its check turns the job to whole sources, without using up an
/// attempt; the hosts are staged as before, and the job publishes.
#[test]
fn a_piece_that_fails_its_check_sends_whole_sources() {
    let f = piece_fleet();
    let root = f.fixture.root();
    let mut coordinator = f.daemon_with(|daemon| {
        daemon.env("XDIS2_FAKE_BAD_PIECE", "1");
    });
    run_fleet_job(&f, &mut coordinator);
    let store = xdis_store::Store::open(&root.join("fleet.db")).unwrap();
    let why = store.whole_only().unwrap();
    assert!(
        why.get(&1)
            .is_some_and(|m| m.contains("its last frames differ")),
        "{why:?}"
    );
    for task in store.tasks(1).unwrap() {
        if task.kind == xdis_core::TaskKind::Encode {
            assert_eq!(task.attempts, 0, "{task:?}");
            assert!(task.failure.is_none(), "{task:?}");
        }
    }
    let events = store.events(0, 1000).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == "transfer" && e.body["direction"] == "push")
    );
    assert!(store.pieces().unwrap().is_empty());
}

/// G27.2: a piece that arrived before the coordinator crashed is kept and encoded after it
/// restarts, not cut and sent again.
#[test]
fn a_checked_piece_outlives_a_coordinator_restart() {
    let f = piece_fleet();
    let root = f.fixture.root();
    let db = root.join("fleet.db");
    let waiting = || -> Option<i64> {
        let store = xdis_store::Store::open_read_only(&db).ok()?;
        store.pieces().ok()?.into_iter().find_map(|piece| {
            let task = store.task(piece.task).ok()?;
            (task.state == xdis_core::TaskState::Planned).then_some(piece.task)
        })
    };
    // While both machines are held in an encode, the piece of the third chunk has to wait.
    let hold = root.join("release");
    let start = || {
        f.daemon_with(|daemon| {
            daemon.env("XDIS2_FAKE_HOLD", &hold);
        })
    };
    let mut first = start();
    let mut client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let both = || {
        let encodes = f.fixture.log();
        encodes.iter().filter(|l| l.contains(": encode ")).count() == 2 && waiting().is_some()
    };
    await_child(&mut client, both, || f.diagnostics());
    let kept = waiting().unwrap();
    first.crash();
    let _ = client.wait();

    let mut restarted = start();
    std::fs::write(&hold, "").unwrap();
    run_fleet_job(&f, &mut restarted);
    let store = xdis_store::Store::open(&db).unwrap();
    let chunk = store.task(kept).unwrap().ordinal;
    let cut = format!("cut {chunk:05}.partial.mkv ");
    let log = f.fixture.log();
    assert_eq!(
        log.iter().filter(|l| l.starts_with(&cut)).count(),
        1,
        "{log:?}"
    );
    assert!(store.pieces().unwrap().is_empty());
}

/// Two jobs with the same source, as with two profiles: a piece that waits for the first, which
/// stopped, does not keep the second from its own piece of the same chunk.
#[test]
fn jobs_with_the_same_source_do_not_wait_for_each_others_pieces() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let source = root.join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    media["streams"][0]["field_order"] = json!("progressive");
    std::fs::write(&source, media.to_string()).unwrap();
    let twin = root.join("library").join(EPISODE.replace("E02", "E03"));
    std::fs::copy(&source, &twin).unwrap();
    let modified = source.metadata().unwrap().modified().unwrap();
    let times = std::fs::FileTimes::new().set_modified(modified);
    let file = std::fs::File::options().write(true).open(&twin).unwrap();
    file.set_times(times).unwrap();
    f.fixture.add();
    let store = || xdis_store::Store::open_read_only(&root.join("fleet.db")).unwrap();
    let key = |job| store().job(job).unwrap().spec.source_key();
    assert_eq!(key(1), key(2));
    // One worker: with two, the second job's piece would go to the other one.
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let (one, _) = hosts.split_at(hosts.rfind("\n[[host]]").unwrap());
    std::fs::write(&f.hosts, one).unwrap();
    // Its chunk is held, so that the next piece has to wait for as long as it takes.
    let hold = root.join("go-on");
    let mut coordinator = f.daemon_with(|command| {
        command.env("XDIS2_FAKE_HOLD", &hold);
    });
    let run = |job: &str| {
        let client = f
            .command(&["job", "run", job])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        DaemonProcess(Some(client))
    };
    let mut first = run("1");
    let waiting =
        || {
            store().pieces().unwrap().into_iter().any(|piece| {
                store().task(piece.task).unwrap().state == xdis_core::TaskState::Planned
            })
        };
    let daemon = coordinator.0.as_mut().unwrap();
    await_child(daemon, waiting, || f.diagnostics());
    first.crash();
    let _second = run("2");
    std::fs::write(&hold, "").unwrap();
    await_child(
        daemon,
        || store().job(2).unwrap().state == xdis_core::JobState::Published,
        || f.diagnostics(),
    );
}

/// G27.1 on the fake tools: a QTGMC job sends whole sources; a progressive one's chunk is cut
/// from a keyframe a GOP before it, found where its timestamps say, and encoded from the piece.
#[test]
fn a_piece_is_cut_found_and_encoded() {
    let f = Fixture::new();
    let fake_log = f.root().join("fake.log");
    let fake = [("XDIS2_FAKE_LOG", fake_log.to_str().unwrap())];
    let scratch = f.root().join("pieces");
    let piece = |chunk: &str| {
        f.run(
            &[
                "job",
                "piece",
                "1",
                chunk,
                "--scratch",
                scratch.to_str().unwrap(),
            ],
            &fake,
        )
    };
    f.add();
    let o = piece("1");
    assert_eq!(o.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("capability: no pieces: QTGMC"),
        "{o:?}"
    );

    let f = Fixture::new();
    let fake_log = f.root().join("fake.log");
    let fake = [("XDIS2_FAKE_LOG", fake_log.to_str().unwrap())];
    let scratch = f.root().join("pieces");
    let source = f.root().join("library").join(EPISODE);
    let mut media: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    media["streams"][0]["field_order"] = json!("progressive");
    std::fs::write(&source, media.to_string()).unwrap();
    f.add();
    // 375 frames at 29.97 in chunks of 150, with keyframes every 48: chunk 1 is frames 150 to
    // 299, its piece starts at keyframe 96, and no keyframe is two after it, so it runs to the end.
    let o = f.run(
        &[
            "job",
            "piece",
            "1",
            "1",
            "--scratch",
            scratch.to_str().unwrap(),
        ],
        &fake,
    );
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["fingerprint"]["expected"], 54, "{v}");
    assert_eq!(v["fingerprint"]["count"], 150);
    let logged = std::fs::read_to_string(&fake_log).unwrap();
    assert!(
        logged.contains("cut 00001.partial.mkv frames 96 to 374"),
        "{logged}"
    );
    assert!(logged.contains("encode 00001.partial.mkv"), "{logged}");
    let chunk: Value =
        serde_json::from_slice(&std::fs::read(v["path"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(chunk["streams"][0]["packets"], 150);
    let task_log = scratch.join("xdis2/jobs/1/logs/encode-00001.log");
    assert!(
        std::fs::read_to_string(task_log)
            .unwrap()
            .contains("xdis2: piece: chunk 1 is at frame 54 of 279 (expected at 54)")
    );
}

/// G27.1 with the real tools (`XDIS2_TEST_RUNTIME`): a chunk encoded from its piece, an open-GOP
/// x264 clip with B-frames cut at keyframes, is byte for byte the chunk encoded from the whole
/// file. A piece missing a frame, and a fingerprint that is not the chunk's, are refused before
/// a frame is encoded.
#[test]
fn a_real_piece_encodes_to_the_same_chunk_as_the_whole_file() {
    let Some(runtime) = std::env::var_os("XDIS2_TEST_RUNTIME").map(PathBuf::from) else {
        eprintln!("skipped: XDIS2_TEST_RUNTIME is not set");
        return;
    };
    let f = Fixture::new();
    std::fs::write(
        f.root().join("xdis2.toml"),
        format!(
            "[tools]\nruntime = {:?}\n\n[profile.test]\naudio = {{ mode = \"none\" }}\n\
             video = {{ chunk_seconds = 5, preset = 12 }}\n",
            runtime.display().to_string()
        ),
    )
    .unwrap();
    let ffmpeg = runtime.join("bin/ffmpeg");
    let path = f.root().join("library").join(EPISODE);
    let made = Command::new(&ffmpeg)
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=320x240:r=24000/1001:d=31")
        .args(["-frames:v", "720", "-pix_fmt", "yuv420p", "-c:v", "libx264"])
        // Open GOPs of two seconds, with B-frames that refer across a keyframe.
        .args([
            "-x264-params",
            "keyint=48:min-keyint=48:scenecut=0:open-gop=1:bframes=3",
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    f.add();
    let piece = |scratch: &str, more: &[&str]| -> (Output, Value) {
        let dir = f.root().join(scratch);
        let mut args = vec!["job", "piece", "1", "3", "--scratch", dir.to_str().unwrap()];
        args.extend_from_slice(more);
        let o = f.run(&args, &[]);
        let v = serde_json::from_slice(&o.stdout).unwrap_or(Value::Null);
        (o, v)
    };
    let (o, whole) = piece("whole", &["--whole"]);
    assert!(o.status.success());
    let (o, cut) = piece("piece", &[]);
    assert!(o.status.success());
    // Each packet's timestamps, size and hash: the files differ in Matroska's random segment ID.
    let packets = |v: &Value| {
        let o = Command::new(&ffmpeg)
            .args(["-nostdin", "-v", "error", "-i", v["path"].as_str().unwrap()])
            .args(["-map", "0:v:0", "-c", "copy", "-f", "framemd5", "-"])
            .output()
            .unwrap();
        assert!(o.status.success());
        String::from_utf8(o.stdout).unwrap()
    };
    let (a, b) = (packets(&cut), packets(&whole));
    assert_eq!(a.lines().filter(|l| !l.starts_with('#')).count(), 120);
    assert_eq!(a, b);
    let source = std::fs::metadata(&path).unwrap().len();
    let size = cut["piece_size"].as_u64().unwrap();
    // Chunk 3 is 5 of the 30 seconds, with a GOP before it and two keyframes after.
    assert!(size < source / 2, "a piece of {size} bytes, of {source}");

    // The piece again, losslessly, without its 100th frame: the chunk's head is found, and its
    // tail is a frame late.
    let fp = f.root().join("fingerprint.json");
    std::fs::write(&fp, cut["fingerprint"].to_string()).unwrap();
    let short = f.root().join("short.mkv");
    let made = Command::new(&ffmpeg)
        .args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(cut["piece"].as_str().unwrap())
        .args([
            "-vf",
            "select=not(eq(n\\,100)),setpts=N/FRAME_RATE/TB",
            "-c:v",
            "ffv1",
        ])
        .arg(&short)
        .status()
        .unwrap();
    assert!(made.success());
    let refused = |piece: &Path, fp: &Path, why: &str| {
        let o = piece_from(&f, piece, fp);
        assert!(!o.status.success());
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            err.contains("capability: piece: ") && err.contains(why),
            "{err}"
        );
        let chunk = f.root().join("refused/xdis2/jobs/1/chunks/00003.mkv");
        assert!(!chunk.exists() && !chunk.with_extension("partial.mkv").exists());
    };
    refused(&short, &fp, "a frame is missing or repeated");

    // A fingerprint whose first frame is the chunk's second.
    let mut wrong = cut["fingerprint"].clone();
    wrong["head"][0] = wrong["head"][1].clone();
    let wrong_fp = f.root().join("wrong.json");
    std::fs::write(&wrong_fp, wrong.to_string()).unwrap();
    refused(
        Path::new(cut["piece"].as_str().unwrap()),
        &wrong_fp,
        "its first frames are not in",
    );
}

fn piece_from(f: &Fixture, piece: &Path, fp: &Path) -> Output {
    let dir = f.root().join("refused");
    f.run(
        &[
            "job",
            "piece",
            "1",
            "3",
            "--scratch",
            dir.to_str().unwrap(),
            "--piece",
            piece.to_str().unwrap(),
            "--fingerprint",
            fp.to_str().unwrap(),
        ],
        &[],
    )
}

/// Its own xq for one stand-in machine.
fn xq_at(root: &Path, dir: &Path) -> DaemonProcess {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "isolated_xq_daemon"])
        .env("XDIS2_TEST_XQ_DAEMON", "1")
        .env("XCAL_XQ_DIR", dir)
        .env("XDG_CONFIG_HOME", root.join("xq-config"))
        .env("XCAL_HOSTS", root.join("hosts.toml"))
        .env_remove("LISTEN_FDS")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut xq = DaemonProcess(Some(child));
    await_child(
        xq.0.as_mut().unwrap(),
        || std::os::unix::net::UnixStream::connect(dir.join("xq.sock")).is_ok(),
        || "xq never listened".into(),
    );
    xq
}

/// A coordinator that no child process of the test stands for ends with this.
struct StopCoordinator(PathBuf);
impl Drop for StopCoordinator {
    fn drop(&mut self) {
        use std::io::{BufRead, Write};
        if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&self.0) {
            use xdis_wire::FleetRequest;
            let version = xdis_wire::VERSION;
            for request in [FleetRequest::Hello { version }, FleetRequest::HandOver] {
                let request = serde_json::to_string(&request).unwrap();
                let _ = writeln!(stream, "{request}");
            }
            let _ = std::io::BufReader::new(stream).lines().nth(1);
        }
    }
}

/// G23.2: north takes the ledger, the checked chunks and the queue from "here", while the last
/// chunk is encoded; no chunk is encoded twice, and "here" does nothing more.
#[test]
fn the_coordinator_moves_to_another_machine_while_a_chunk_runs() {
    let f = FleetFixture::empty();
    let root = f.fixture.root();
    let program = env!("CARGO_BIN_EXE_xdis2");
    let north = root.join("north-home");
    std::fs::create_dir_all(&north).unwrap();
    let settings = std::fs::read_to_string(root.join("xdis2.toml")).unwrap();
    let with = |scratch: &Path| format!("{settings}\n[fleet]\ncoordinator_scratch = {scratch:?}\n");
    std::fs::write(root.join("xdis2.toml"), with(&root.join("fleet-scratch"))).unwrap();
    std::fs::write(north.join("xdis2.toml"), with(&north.join("elsewhere"))).unwrap();
    let hosts = std::fs::read_to_string(&f.hosts).unwrap();
    let local = "[[host]]\nname = \"here\"\nroles = [\"xdis\"]\n";
    let there = hosts
        .replace(
            local,
            &format!(
                "[[host]]\nname = \"here\"\nssh = \"here\"\nroles = [\"xdis\"]\n[host.xdis]\n\
                 scratch = {:?}\nslots = 1\nagent = {program:?}\nxs = {program:?}\n",
                root.join("fleet-scratch")
            ),
        )
        .replace("ssh = \"north\"\n", "");
    assert_ne!(there, hosts);
    std::fs::write(north.join("hosts.toml"), there).unwrap();
    // North's own xdis2 has its own files; as an agent it gets everything from the coordinator.
    let own = north.join("xdis2");
    let quoted = |name: &str| format!("'{}'", north.join(name).display());
    std::fs::write(
        &own,
        format!(
            "#!/bin/sh\nif [ \"$1\" = agent ] || [ \"$1\" = serve ]; then exec '{program}' \"$@\"; fi\n\
             export XCAL_HOSTS={} XCAL_XQ_DIR={}\n\
             set -- --config {} --db {} --socket {} \"$@\"\n\
             case \"$*\" in *'coordinator take') ;; *) exec '{program}' \"$@\";; esac\n\
             if [ -e {} ]; then exit 255; fi\n\
             '{program}' \"$@\" > {}\n\
             exit 255\n",
            quoted("hosts.toml"),
            quoted("xq"),
            quoted("xdis2.toml"),
            quoted("fleet.db"),
            quoted("sock/xdis2.sock"),
            quoted("away"),
            quoted("answer"),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
    await_executable(&own);
    let (before, after) = hosts.split_once("name = \"north\"").unwrap();
    let after = after.replacen(
        &format!("agent = {program:?}"),
        &format!("agent = {own:?}"),
        1,
    );
    std::fs::write(&f.hosts, format!("{before}name = \"north\"{after}")).unwrap();

    let _coordinators = [
        StopCoordinator(root.join("sock/xdis2.sock")),
        StopCoordinator(north.join("sock/xdis2.sock")),
    ];
    let _here_xq = xq_at(root, &root.join("xq"));
    let _north_xq = xq_at(root, &north.join("xq"));
    let hold = root.join("release");
    let set = |command: &mut Command| {
        command
            .env("XCAL_XQ_DIR", root.join("xq"))
            .env("XDIS2_FAKE_HOLD", &hold)
            .env("XDIS2_FAKE_HOLD_ONLY", "00002")
            .env("XDIS2_FAKE_DELAY", "0.1");
    };
    let call = |args: &[&str]| {
        let mut command = f.command(args);
        set(&mut command);
        let out = command.output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        eprintln!("$ xdis2 {}\n{said}", args.join(" "));
        (out.status.success(), said)
    };
    let mut daemon = f.daemon_with(set);
    let library = root.join("library");
    let out = root.join("out");
    let (library, out) = (library.to_str().unwrap(), out.to_str().unwrap());
    let (added, said) = call(&["add", library, "-o", out, "-p", "test", "-q", "tv"]);
    assert!(added, "{said}");
    let chunks = |state: xdis_core::TaskState| {
        let store = xdis_store::Store::open_read_only(&root.join("fleet.db")).unwrap();
        let tasks = store.tasks(1).unwrap();
        tasks
            .iter()
            .filter(|t| t.kind == xdis_core::TaskKind::Encode && t.state == state)
            .count()
    };
    let encodes = || {
        let log = f.fixture.log();
        let mut encodes: Vec<_> = log
            .iter()
            .filter_map(|line| line.split_once("encode "))
            .map(|(_, rest)| rest.to_owned())
            .collect();
        encodes.sort();
        encodes
    };
    await_child(
        daemon.0.as_mut().unwrap(),
        || chunks(xdis_core::TaskState::Verified) == 2 && encodes().len() == 3,
        || f.diagnostics(),
    );

    let (could, said) = call(&["coordinator", "move", "north"]);
    assert!(!could && said.contains("coordinator_scratch"), "{said}");
    std::fs::write(north.join("xdis2.toml"), with(&root.join("north"))).unwrap();
    let (could, said) = call(&["coordinator", "move", "north", "--check"]);
    assert!(could && said.contains("1 unfinished jobs"), "{said}");
    assert!(daemon.0.as_mut().unwrap().try_wait().unwrap().is_none());
    // The connection breaks before north has taken anything: all stays as it was.
    std::fs::write(north.join("away"), "").unwrap();
    let (moved, said) = call(&["coordinator", "move", "north"]);
    assert!(
        !moved && said.contains("stays here, and runs again"),
        "{said}"
    );
    assert!(daemon.0.as_mut().unwrap().wait().unwrap().success());
    assert!(call(&["job", "list"]).0);
    assert!(!north.join("fleet.db").exists());
    std::fs::remove_file(north.join("away")).unwrap();
    // This time it breaks after that, so the answer is lost and is asked for again.
    let (moved, said) = call(&["coordinator", "move", "north"]);
    assert!(moved, "{said}\n{}", f.diagnostics());
    assert!(said.contains("north is the coordinator now"), "{said}");
    let answer = std::fs::read_to_string(north.join("answer")).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["taken"], true);
    assert_eq!(answer["notes"], json!([]));

    // Neither a job nor a coordinator starts here again.
    let (opened, said) = call(&["job", "list"]);
    assert!(!opened && said.contains("north"), "{said}");
    let (opened, said) = call(&["ledger", "restore"]);
    assert!(!opened && said.contains("north"), "{said}");
    let (kept, said) = call(&["coordinator", "keep", "--force"]);
    assert!(!kept && said.contains("north has the ledger"), "{said}");
    // Saying it again only says that it is done.
    let (moved, said) = call(&["coordinator", "move", "north"]);
    assert!(
        moved && said.contains("north is the coordinator now"),
        "{said}"
    );

    std::fs::write(&hold, "").unwrap();
    let ledger = || xdis_store::Store::open_read_only(&north.join("fleet.db")).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while ledger().job(1).unwrap().state != xdis_core::JobState::Published {
        assert!(
            Instant::now() < deadline,
            "{:?}\n{:?}\n{:?}",
            ledger().job(1).unwrap(),
            ledger().tasks(1).unwrap(),
            f.fixture.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(f.fixture.output().is_file());
    assert_eq!(encodes().len(), 3, "{:?}", f.fixture.log());
    assert!(ledger().job(1).unwrap().xq_id.is_some());
}

/// G25.3: the coordinator sends a source to north only, and south copies it from there. When
/// south cannot reach north, it comes from the coordinator after all.
#[test]
fn a_worker_copies_the_source_from_another_worker() {
    for (address, reached) in [("north", true), ("gone", false)] {
        let f = FleetFixture::new();
        let root = f.fixture.root();
        let hosts = std::fs::read_to_string(&f.hosts).unwrap();
        let north = "ssh = \"north\"\nroles = [\"xdis\"]\n[host.xdis]\n";
        assert!(hosts.contains(north));
        let named = format!("{north}peer = {address:?}\n");
        std::fs::write(&f.hosts, hosts.replace(north, &named)).unwrap();
        let down = root.join("down");
        std::fs::create_dir(&down).unwrap();
        std::fs::write(down.join("gone"), "").unwrap();
        // South comes when north has the source; else it may be the first to get it.
        std::fs::write(down.join("south"), "").unwrap();
        let hold = root.join("release");
        let mut coordinator = f.daemon_with(|daemon| {
            daemon
                .env("XDIS2_FAKE_HOLD", &hold)
                .env("XDIS2_FAKE_DOWN", &down);
        });
        let mut client = f
            .command(&["job", "run", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let db = root.join("fleet.db");
        let north_has_it = || {
            xdis_store::Store::open_read_only(&db)
                .and_then(|store| store.sources())
                .is_ok_and(|rows| rows.iter().any(|row| row.host == "north"))
        };
        await_child(&mut client, north_has_it, || f.diagnostics());
        std::fs::remove_file(down.join("south")).unwrap();
        release_when_both_encode(&f, &hold, &mut client);
        let published = || f.fixture.output().is_file();
        await_child(coordinator.0.as_mut().unwrap(), published, || {
            f.diagnostics()
        });
        assert!(client.wait().unwrap().success());
        let store = xdis_store::Store::open_read_only(&db).unwrap();
        let mut pushes: Vec<_> = store
            .events(0, 1_000)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "transfer" && event.body["direction"] == "push")
            .map(|event| {
                let text = |name: &str| event.body[name].as_str().map(str::to_owned);
                (text("host").unwrap(), text("from"), text("error"))
            })
            .collect();
        pushes.sort();
        let push = |host: &str, from: Option<&str>| (host.to_owned(), from.map(Into::into), None);
        if reached {
            assert_eq!(pushes, [push("north", None), push("south", Some("north"))]);
        } else {
            assert_eq!(pushes.len(), 3, "{pushes:?}");
            assert!(pushes.contains(&push("north", None)) && pushes.contains(&push("south", None)));
            let failed = pushes.iter().find_map(|(host, _, error)| {
                let error = error.as_ref()?;
                (host == "south").then_some(error)
            });
            assert!(failed.unwrap().contains("from north"), "{pushes:?}");
        }
    }
}

/// G22.4: two discs' `title_tNN.mkv` files get their episodes from the database's list.
#[test]
fn files_of_a_disc_are_named_from_a_list_of_episodes() {
    use std::io::{BufRead, Write};

    let f = Fixture::new();
    let root = f.root();
    let media: Value =
        serde_json::from_slice(&std::fs::read(root.join("library").join(EPISODE)).unwrap())
            .unwrap();
    for (disc, file, minutes) in [
        ("d1", "title_t00.mkv", 95.5),
        ("d1", "title_t01.mkv", 47.0),
        ("d1", "title_t02.mkv", 48.5),
        ("d2", "title_t00.mkv", 6.0),
        ("d2", "title_t01.mkv", 47.5),
    ] {
        let mut media = media.clone();
        media["duration"] = json!(minutes * 60.0);
        std::fs::create_dir_all(root.join(disc)).unwrap();
        std::fs::write(root.join(disc).join(file), media.to_string()).unwrap();
    }
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let asked = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
        let request = lines.next().unwrap().unwrap();
        while !lines.next().unwrap().unwrap().is_empty() {}
        let episode = |season: u32, number: Value, name: &str| json!({"season": season, "number": number, "name": name, "runtime": 60});
        let body =
            json!({"name": "The Other Show", "premiered": "2008-01-20", "_embedded": {"episodes": [
                episode(1, json!(1), "Not This One"), episode(2, json!(4), "Down"),
                episode(2, json!(5), "What's Next?"), episode(2, Value::Null, "A Special"),
                episode(2, json!(6), "Peekaboo"), episode(2, json!(7), "Later"),
            ]}})
            .to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        request
    });
    let recipe = root.join("other.toml");
    let names = |extra: &[&str]| {
        let mut command = f.command(&["names", "--show", "the other show", "--season", "2"]);
        command.args(["--from", "4", "-p", "test", "--database", &address, "-o"]);
        command.arg(root.join("out")).arg("--recipe").arg(&recipe);
        command.arg(root.join("d1")).arg(root.join("d2"));
        command.args(extra).stdin(Stdio::null()).output().unwrap()
    };
    let out = names(&["--yes"]);
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let request = asked.join().unwrap();
    assert!(
        request.starts_with("GET /singlesearch/shows?q=the+other+show&embed=episodes "),
        "{request}"
    );
    for line in [
        "d1/title_t01.mkv  0:47  S02E04 Down",
        "title_t02.mkv  0:49  S02E05 What's Next?",
        "d2/title_t01.mkv  0:48  S02E06 Peekaboo",
        "d2/title_t00.mkv  0:06  left out",
    ] {
        assert!(said.contains(line), "{line}\n{said}");
    }

    let text = std::fs::read_to_string(&recipe).unwrap();
    let template = "output_name = \"{title}.S{season:02}E{episode:02}.{episode_name}.mkv\"\n";
    std::fs::write(&recipe, format!("{template}{text}")).unwrap();
    let plan = f.run(&["plan", "--json", recipe.to_str().unwrap()], &[]);
    let plan = String::from_utf8_lossy(&plan.stdout).into_owned();
    for name in ["E04.Down", "E05.Whats.Next", "E06.Peekaboo"] {
        let name = format!("The.Other.Show.S02{name}.mkv");
        assert!(plan.contains(&name), "{name}\n{plan}");
    }
}

/// The machine loses its connection before it hears that its chunk goes back. It is told again.
#[test]
fn a_paused_host_gives_its_chunk_back_after_a_lost_connection() {
    let f = FleetFixture::new();
    let root = f.fixture.root();
    let (hold, pids) = (root.join("go-on"), root.join("pids"));
    std::fs::create_dir(&pids).unwrap();
    let mut coordinator = f.daemon_with(|command| {
        command
            .env("XDIS2_FAKE_HOLD", &hold)
            .env("XDIS2_FAKE_AGENT_PIDS", &pids);
    });
    let coordinator = coordinator.0.as_mut().unwrap();
    fleet_json(&f, &["fleet", "drain", "south", "--json"]);
    let client = f
        .command(&["job", "run", "1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _client = DaemonProcess(Some(client));
    await_child(
        coordinator,
        || running_on(&f, "north").is_some(),
        || f.diagnostics(),
    );
    let task = running_on(&f, "north").unwrap().id;
    let agent = std::fs::read_to_string(pids.join("north.pid")).unwrap();
    let signal = |name: &str| {
        let mut kill = Command::new("kill");
        assert!(kill.args([name, agent.trim()]).status().unwrap().success());
    };
    signal("-STOP");
    let give_back = ["fleet", "pause", "north", "--give-back", "1s", "--json"];
    fleet_json(&f, &give_back);
    let store = xdis_store::Store::open_read_only(&root.join("fleet.db")).unwrap();
    let told = || format!("{:?}", store.events(0, 1000).unwrap()).contains("back to the pile");
    await_child(coordinator, told, || f.diagnostics());
    signal("-KILL");
    let is_free = || store.task(task).unwrap().host.as_deref() != Some("north");
    await_child(coordinator, is_free, || f.diagnostics());
    std::fs::write(&hold, "").unwrap();
    fleet_json(&f, &["fleet", "resume", "south", "--json"]);
    let published = || f.fixture.output().is_file();
    await_child(coordinator, published, || f.diagnostics());
    let north = fleet_host(&f, "north");
    assert!(north["paused"].is_object(), "{north}");
    assert!(north["paused"]["give_back_ms"].is_null(), "{north}");
}
