//! The configuration file, `XC_*` variables and other tools' variables
//! (backlog CFG-1, CFG-2, CFG-3).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

/// Variables that would change what these tests see.
const AMBIENT: &[&str] = &[
    "XC_CONFIG",
    "XC_NO_CONFIG",
    "XC_COLOR",
    "XC_PROGRESS",
    "XC_PAGER",
    "XC_THREADS",
    "XC_MEMORY_LIMIT",
    "XC_CREATE_FORMAT",
    "XC_CREATE_VERIFY",
    "XC_CREATE_MANIFEST",
    "XCAL_XC_CREATE_MANIFEST",
    "XC_COMPRESS_FORMAT",
    "XC_EXTRACT_ON_CONFLICT",
    "XC_LEVEL_ZSTD",
    "XC_LEVEL_XZ",
    "ZSTD_CLEVEL",
    "ZSTD_NBTHREADS",
    "XZ_DEFAULTS",
    "XZ_OPT",
    "PAGER",
];

struct Scratch {
    dir: tempfile::TempDir,
}

impl Scratch {
    fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap())
    }

    fn in_dir(dir: tempfile::TempDir) -> Self {
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        // Text that compresses differently at different levels.
        let mut text = String::new();
        for i in 0..20_000u32 {
            text.push_str(&format!(
                "line {i} {} {}\n",
                i.wrapping_mul(2_654_435_761) % 977,
                i % 13
            ));
        }
        fs::write(data.join("a.txt"), &text).unwrap();
        fs::write(data.join("b.txt"), "small\n").unwrap();
        for name in ["data", "data/a.txt", "data/b.txt"] {
            let path = dir.path().join(name);
            // A directory too: File::open on one gives a handle whose times can be set.
            fs::File::open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
                .unwrap();
        }
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn config(&self, text: &str) -> PathBuf {
        let path = self.path("config.toml");
        fs::write(&path, text).unwrap();
        path
    }

    /// `xc args`, with `XC_CONFIG` pointing at `config` (or at nothing).
    fn xc(&self, config: Option<&Path>, vars: &[(&str, &str)], args: &[&str]) -> Output {
        let mut command = Command::new(XC);
        command.current_dir(self.dir.path()).env("NO_COLOR", "1");
        for name in AMBIENT {
            command.env_remove(name);
        }
        // A missing XC_CONFIG file is an error; a missing default is not.
        match config {
            Some(path) => command.env("XC_CONFIG", path),
            None => command.env("XDG_CONFIG_HOME", self.path("xdg")),
        };
        command.envs(vars.iter().copied()).args(args);
        command.output().unwrap()
    }

    fn ok(&self, config: Option<&Path>, vars: &[(&str, &str)], args: &[&str]) -> Output {
        let output = self.xc(config, vars, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        output
    }

    /// Create `name` from data/ and return its bytes.
    fn create(
        &self,
        config: Option<&Path>,
        vars: &[(&str, &str)],
        name: &str,
        flags: &[&str],
    ) -> Vec<u8> {
        let _ = fs::remove_file(self.path(name));
        let mut args = vec!["create", name, "data"];
        args.extend_from_slice(flags);
        self.ok(config, vars, &args);
        fs::read(self.path(name)).unwrap()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn levels_come_from_flags_then_variables_then_the_file_then_other_tools() {
    let s = Scratch::new();
    let at = |level: &str| s.create(None, &[], "ref.tar.zst", &["--level", level]);
    let (one, three, nineteen) = (at("1"), at("3"), at("19"));
    assert_ne!(one, nineteen);
    assert_ne!(three, nineteen);
    let file = s.config("[level]\nzstd = 19\n");
    let zst =
        |vars: &[(&str, &str)], flags: &[&str]| s.create(Some(&file), vars, "a.tar.zst", flags);

    assert_eq!(zst(&[], &[]), nineteen, "the file sets the level");
    assert_eq!(
        zst(&[("XC_LEVEL_ZSTD", "1")], &[]),
        one,
        "XC_* beats the file"
    );
    assert_eq!(
        zst(&[("XC_LEVEL_ZSTD", "1")], &["--level", "19"]),
        nineteen,
        "flags beat XC_*"
    );
    assert_eq!(
        zst(&[("ZSTD_CLEVEL", "1")], &[]),
        nineteen,
        "the file beats ZSTD_CLEVEL"
    );
    assert_eq!(
        zst(&[], &["--no-config"]),
        three,
        "--no-config ignores the file"
    );
    assert_eq!(
        zst(&[("XC_NO_CONFIG", "1")], &[]),
        three,
        "so does XC_NO_CONFIG"
    );
    assert_eq!(
        s.create(None, &[("ZSTD_CLEVEL", "1")], "a.tar.zst", &[]),
        one,
        "ZSTD_CLEVEL applies without a file"
    );
    assert_eq!(
        s.create(
            None,
            &[("ZSTD_CLEVEL", "1"), ("XC_LEVEL_ZSTD", "19")],
            "a.tar.zst",
            &[]
        ),
        nineteen,
        "XC_* beats ZSTD_CLEVEL"
    );
}

#[test]
fn xz_options_set_the_xz_level() {
    let s = Scratch::new();
    let at = |level: &str| s.create(None, &[], "ref.tar.xz", &["--level", level]);
    let (zero, six) = (at("0"), at("6"));
    assert_ne!(zero, six);
    let xz = |vars: &[(&str, &str)]| s.create(None, vars, "a.tar.xz", &[]);
    assert_eq!(xz(&[("XZ_DEFAULTS", "-0")]), zero);
    assert_eq!(
        xz(&[("XZ_DEFAULTS", "-0"), ("XZ_OPT", "-6e -T0")]),
        six,
        "XZ_OPT wins, as in xz"
    );
    assert_eq!(
        xz(&[("XZ_OPT", "--memlimit=1G")]),
        six,
        "options without a preset change nothing"
    );
}

#[test]
fn xc_config_shows_every_value_and_where_it_came_from() {
    let s = Scratch::new();
    let file = s.config("progress = \"never\"\n\n[level]\nzst = 19\nxz = 9\n");
    let output = s.ok(
        Some(&file),
        &[("XC_LEVEL_XZ", "2"), ("ZSTD_NBTHREADS", "3")],
        &["--color", "never", "config"],
    );
    let text = stdout(&output);
    let line = |name: &str| {
        text.lines()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("no {name} in {text}"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let shown = file.display().to_string();
    assert!(
        text.starts_with(&format!("Configuration file {shown}\n")),
        "{text}"
    );
    assert_eq!(line("color"), "color never --color");
    assert_eq!(
        line("progress"),
        format!("progress never {shown}:1 (config file)")
    );
    assert_eq!(
        line("level.zstd"),
        format!("level.zstd 19 {shown}:4 (config file)")
    );
    assert_eq!(line("level.xz"), "level.xz 2 XC_LEVEL_XZ");
    assert_eq!(
        line("threads"),
        "threads 3 ZSTD_NBTHREADS (another tool's variable)"
    );
    assert_eq!(line("level.gzip"), "level.gzip 6 default");
    assert!(text.contains("tar.zst at level 19: "), "{text}");

    let json = s.ok(Some(&file), &[("XC_LEVEL_XZ", "2")], &["config", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["file"]["state"], "read");
    let setting = |name: &str| {
        report["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(setting("level.xz")["value"], "2");
    assert_eq!(setting("level.xz")["source"], "XC_LEVEL_XZ");
    assert_eq!(setting("level.gzip")["value"], serde_json::Value::Null);
    assert_eq!(setting("level.gzip")["default"], "6");
    assert_eq!(report["zstd"]["level"], 19);

    let path = s.ok(Some(&file), &[], &["config", "--path"]);
    assert_eq!(stdout(&path), format!("{shown}\n"));
    let missing = s.ok(None, &[], &["config"]);
    assert!(
        stdout(&missing).contains("(not found)"),
        "{}",
        stdout(&missing)
    );
    let ignored = s.ok(Some(&file), &[], &["--no-config", "config"]);
    assert!(stdout(&ignored).contains("ignored"), "{}", stdout(&ignored));
    assert!(
        stdout(&ignored).contains("level.zstd           3"),
        "{}",
        stdout(&ignored)
    );
}

#[test]
fn the_example_file_documents_every_setting_and_sets_nothing() {
    let s = Scratch::new();
    let example = stdout(&s.ok(None, &[], &["config", "--example"]));
    for name in [
        "color",
        "progress",
        "threads",
        "memory-limit",
        "[create]",
        "# manifest = false",
        "[extract]",
        "[level]",
        "zstd",
    ] {
        assert!(example.contains(name), "{name} missing from {example}");
    }
    let file = s.config(&example);
    let output = s.ok(Some(&file), &[], &["config"]);
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    assert!(
        !stdout(&output).contains("config file)"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn create_manifest_follows_defaults_and_overrides_for_named_archives() {
    let s = Scratch::new();
    let file = s.config("[create]\nmanifest = true\n");
    let plan = s.ok(Some(&file), &[], &["config", "--json"]);
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    let manifest = plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == "create.manifest")
        .unwrap();
    assert_eq!(manifest["value"], "true");
    assert!(manifest["source"].as_str().unwrap().contains("config file"));

    let off = [("XC_CREATE_MANIFEST", "false")];
    let on = [("XCAL_XC_CREATE_MANIFEST", "true")];
    for (name, config, vars, flags, creates_manifest) in [
        ("built-in", None, &[][..], &[][..], false),
        ("configured", Some(file.as_path()), &[], &[], true),
        (
            "ignore-config",
            Some(file.as_path()),
            &[],
            &["--no-config"],
            false,
        ),
        ("legacy-env", Some(file.as_path()), &off, &[], false),
        ("suite-env", None, &on, &[], true),
        ("enable", Some(file.as_path()), &off, &["--manifest"], true),
        (
            "disable",
            Some(file.as_path()),
            &on,
            &["--no-manifest"],
            false,
        ),
        (
            "last-enable",
            None,
            &[],
            &["--no-manifest", "--manifest"],
            true,
        ),
        (
            "last-disable",
            None,
            &[],
            &["--manifest", "--no-manifest"],
            false,
        ),
    ] {
        let archive = format!("{name}.tar.zst");
        let sidecar = s.path(&format!("{archive}.manifest"));
        s.create(config, vars, &archive, flags);
        assert_eq!(sidecar.exists(), creates_manifest, "{name}");
        if creates_manifest {
            let generated = s.ok(None, &[], &["manifest", &archive]);
            assert_eq!(fs::read(sidecar).unwrap(), generated.stdout, "{name}");
        }
    }

    let stream = s.ok(
        Some(&file),
        &[],
        &["create", "-", "--format", "tar", "data"],
    );
    assert_eq!(&stream.stdout[257..262], b"ustar");
    let explicit = s.xc(Some(&file), &[], &["create", "-", "data", "--manifest"]);
    assert!(!explicit.status.success(), "{explicit:?}");
    assert!(stderr(&explicit).contains("--manifest needs a named archive"));
}

#[test]
fn checksum_sidecar_keeps_its_format_with_and_without_a_manifest_default() {
    use xc_core::stream::tap::{Sha256, Tap};

    let s = Scratch::new();
    let file = s.config("[create]\nmanifest = true\n");
    for (name, config) in [
        ("legacy.tar.zst", None),
        ("both.tar.zst", Some(file.as_path())),
    ] {
        let archive = s.create(config, &[], name, &["--checksum"]);
        let mut digest = Sha256::default();
        digest.update(&archive);
        assert_eq!(
            fs::read_to_string(s.path(&format!("{name}.sha256"))).unwrap(),
            format!("{:x}  {name}\n", digest.finish())
        );
        assert_eq!(
            s.path(&format!("{name}.manifest")).exists(),
            config.is_some()
        );
        s.ok(config, &[], &["verify", name]);
    }
}

#[test]
fn unknown_settings_warn_and_invalid_values_stop() {
    let s = Scratch::new();
    let file = s.config("[levle]\nzstd = 3\n");
    let output = s.xc(Some(&file), &[], &["config"]);
    assert!(output.status.success());
    assert!(
        stderr(&output).contains(":2: unknown setting levle.zstd; did you mean level.zstd?"),
        "{}",
        stderr(&output)
    );

    let file = s.config("[level]\nzstd = 40\n");
    let output = s.xc(Some(&file), &[], &["config"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = stderr(&output);
    assert!(
        text.contains(":2: level.zstd is not a valid compression level: use a number from 0 to 22"),
        "{text}"
    );
    assert!(text.contains("--no-config"), "{text}");
    // --no-config gets past a broken file, and help still works.
    s.ok(Some(&file), &[], &["--no-config", "config"]);
    let output = s.ok(Some(&file), &[], &["help", "levels"]);
    assert!(
        stderr(&output).contains("level.zstd"),
        "{}",
        stderr(&output)
    );

    let output = s.xc(None, &[("XC_EXTRACT_ON_CONFLICT", "clobber")], &["config"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("XC_EXTRACT_ON_CONFLICT"),
        "{}",
        stderr(&output)
    );

    let output = s.xc(Some(&s.config("color = \"never\n")), &[], &["config"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("config.toml:1:"),
        "{}",
        stderr(&output)
    );

    let output = s.xc(None, &[("XC_CONFIG", "/nonexistent/xc.toml")], &["config"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "a missing XC_CONFIG is an error"
    );

    let output = s.ok(None, &[("ZSTD_CLEVEL", "fast")], &["config"]);
    assert!(
        stderr(&output).contains("ignoring ZSTD_CLEVEL"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_file_sets_create_compress_and_extract_defaults() {
    let s = Scratch::new();
    let file = s.config(
        "[create]\nformat = \"tar.zst\"\nverify = true\n\n[compress]\nformat = \"xz\"\n\n[extract]\non-conflict = \"skip\"\n",
    );
    // A name without a known suffix takes create.format.
    let output = s.ok(
        Some(&file),
        &[],
        &["--progress", "always", "create", "backup.data", "data"],
    );
    let bytes = fs::read(s.path("backup.data")).unwrap();
    assert_eq!(&bytes[..4], &[0x28, 0xb5, 0x2f, 0xfd], "zstd magic");
    assert!(
        stderr(&output).contains("verified 3 entries"),
        "{}",
        stderr(&output)
    );
    // A known suffix still wins, and --no-verify overrides create.verify.
    let output = s.ok(
        Some(&file),
        &[],
        &[
            "--progress",
            "always",
            "create",
            "plain.tar",
            "data",
            "--no-verify",
        ],
    );
    assert_eq!(&fs::read(s.path("plain.tar")).unwrap()[257..262], b"ustar");
    assert!(!stderr(&output).contains("verified"), "{}", stderr(&output));
    // Standard output is never verified, even with create.verify.
    s.ok(Some(&file), &[], &["create", "-", "data"]);

    s.ok(Some(&file), &[], &["compress", "data/b.txt"]);
    assert!(s.path("data/b.txt.xz").exists());

    fs::write(s.path("data/b.txt"), "changed\n").unwrap();
    s.ok(Some(&file), &[], &["extract", "plain.tar", "--here"]);
    assert_eq!(
        fs::read_to_string(s.path("data/b.txt")).unwrap(),
        "changed\n",
        "skipped"
    );
    let output = s.xc(
        Some(&file),
        &[],
        &["extract", "plain.tar", "--here", "--on-conflict", "ask"],
    );
    assert!(
        !output.status.success(),
        "--on-conflict ask stops without a terminal"
    );
    s.ok(
        Some(&file),
        &[],
        &[
            "extract",
            "plain.tar",
            "--here",
            "--on-conflict",
            "overwrite",
        ],
    );
    assert_eq!(fs::read_to_string(s.path("data/b.txt")).unwrap(), "small\n");
}

#[test]
fn progress_and_color_come_from_the_file() {
    let s = Scratch::new();
    let file = s.config("progress = \"always\"\ncolor = \"always\"\n");
    let output = s.ok(Some(&file), &[], &["create", "a.tar", "data"]);
    let text = stderr(&output);
    assert!(text.contains("Created"), "{text}");
    assert!(
        text.contains('\x1b'),
        "color = always beats NO_COLOR: {text}"
    );
    let output = s.ok(
        Some(&file),
        &[("XC_PROGRESS", "never"), ("XC_COLOR", "never")],
        &["create", "b.tar", "data"],
    );
    assert!(!stderr(&output).contains('\x1b'), "{}", stderr(&output));
}

#[test]
fn verbose_create_says_how_zstd_will_run() {
    let s = Scratch::new();
    let output = s.ok(
        None,
        &[],
        &[
            "-v",
            "create",
            "a.tar.zst",
            "data",
            "--threads",
            "3",
            "--memory-limit",
            "1G",
        ],
    );
    assert!(
        stderr(&output).contains("xc: zstd level 3: 3 threads, 16 MiB frames, 1 GiB budget"),
        "{}",
        stderr(&output)
    );
    let output = s.ok(
        None,
        &[("ZSTD_NBTHREADS", "1")],
        &["-v", "create", "b.tar.zst", "data"],
    );
    assert!(
        stderr(&output).contains("1 thread, 16 MiB frames"),
        "{}",
        stderr(&output)
    );
    // A tight limit shrinks the frames; the archive is still valid.
    let output = s.ok(
        None,
        &[],
        &[
            "-v",
            "create",
            "c.tar.zst",
            "data",
            "--level",
            "19",
            "--memory-limit",
            "100M",
        ],
    );
    assert!(
        stderr(&output).contains("1 thread, 4 MiB frames, 100 MiB budget"),
        "{}",
        stderr(&output)
    );
    s.ok(None, &[], &["test", "c.tar.zst"]);
    let output = s.xc(
        None,
        &[],
        &["create", "d.tar.zst", "data", "--memory-limit", "1M"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn staging_files_go_to_tmpdir() {
    // Extracting a raw stream over an existing file decodes it to a staging
    // file first, to compare it with what is there.
    let s = Scratch::new();
    s.ok(None, &[], &["compress", "data/a.txt", "-o", "a.txt.zst"]);
    fs::create_dir(s.path("out")).unwrap();
    fs::write(s.path("out/a.txt"), "old\n").unwrap();
    let args = [
        "extract",
        "a.txt.zst",
        "-C",
        "out",
        "--overwrite",
        "--skip-identical",
    ];
    let staging = s.path("staging");
    fs::create_dir(&staging).unwrap();
    let staging = staging.display().to_string();
    s.ok(None, &[("TMPDIR", &staging)], &args);
    fs::write(s.path("out/a.txt"), "old\n").unwrap();
    let output = s.xc(None, &[("TMPDIR", "/nonexistent/xc-tmpdir")], &args);
    assert!(!output.status.success(), "{output:?}");
    assert!(stderr(&output).contains("staging"), "{}", stderr(&output));
}

/// CFG-3's acceptance test: a 512 MiB memory cgroup and a large tar.zst at
/// the highest levels, with no flags. Needs a systemd user session with the
/// memory controller delegated: `cargo test --test config -- --ignored`.
#[test]
#[ignore = "slow; needs systemd-run --user and about 2 GB of disk"]
fn a_512_mib_container_stays_under_its_limit() {
    // On disk: /tmp is often tmpfs, whose pages count against the cgroup
    // and cannot be reclaimed without swap.
    let s = Scratch::in_dir(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
    let big = s.path("big");
    fs::create_dir(&big).unwrap();
    // 1.5 GB of text-like data and 512 MB of noise.
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut chunk = Vec::with_capacity(64 << 20);
    for part in 0..32 {
        chunk.clear();
        while chunk.len() < 64 << 20 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if part % 4 == 3 {
                chunk.extend_from_slice(&state.to_le_bytes());
            } else {
                chunk
                    .extend_from_slice(format!("record {} {}\n", state % 100_000, part).as_bytes());
            }
        }
        fs::write(big.join(format!("part{part:02}")), &chunk).unwrap();
    }
    for level in ["3", "19"] {
        let output = Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                "--quiet",
                "-p",
                "MemoryMax=512M",
                "-p",
                "MemorySwapMax=0",
            ])
            .arg(XC)
            .args([
                "-v",
                "--no-config",
                "create",
                "big.tar.zst",
                "big",
                "--overwrite",
                "--level",
                level,
            ])
            .current_dir(s.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "level {level}: {output:?}");
        assert!(
            stderr(&output).contains("half the 512 MiB cgroup limit"),
            "{}",
            stderr(&output)
        );
    }
}
