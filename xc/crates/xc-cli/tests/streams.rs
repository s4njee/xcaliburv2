use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use xc_core::codec::Filter;

const XC: &str = env!("CARGO_BIN_EXE_xc");
const PAYLOAD: &[u8] = b"the input bytes\n";

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn pipe(root: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(XC)
        .current_dir(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    success(child.wait_with_output().unwrap())
}

fn inferred_names(format: &[&str], suffix: &str, filter: Filter) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    let named = "sub/input.txt";
    let input = root.join(named);
    fs::write(&input, PAYLOAD).unwrap();
    success(run(root, &[&["compress", named][..], format].concat()));
    let encoded = format!("{named}{suffix}");
    assert_eq!(
        Filter::detect(&fs::read(root.join(&encoded)).unwrap()),
        filter
    );
    assert_eq!(fs::read(&input).unwrap(), PAYLOAD);
    fs::remove_file(&input).unwrap();
    let upper = format!("{named}{}", suffix.to_ascii_uppercase());
    fs::rename(root.join(&encoded), root.join(&upper)).unwrap();
    success(run(root, &["decompress", &upper, "--keep"]));
    assert!(root.join(&upper).is_file());
    assert_eq!(fs::read(&input).unwrap(), PAYLOAD);
}

#[test]
fn inferred_names_for_each_codec_next_to_the_input() {
    inferred_names(&[], ".zst", Filter::Zstd);
    inferred_names(&["--format", "gzip"], ".gz", Filter::Gzip);
    inferred_names(&["--format", "bzip2"], ".bz2", Filter::Bzip2);
    inferred_names(&["--format", "xz"], ".xz", Filter::Xz);
    inferred_names(&["--format", "zstd"], ".zst", Filter::Zstd);
}

#[cfg(feature = "experimental-bzip3")]
#[test]
fn inferred_names_for_bzip3() {
    inferred_names(&["--format", "bzip3", "--level=1"], ".bz3", Filter::Bzip3);
}

#[cfg(feature = "experimental-bzip3")]
#[test]
fn bzip3_does_not_write_an_invalid_concatenated_stream() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), b"a").unwrap();
    fs::write(root.join("b"), b"b").unwrap();
    let outcome = run(root, &["compress", "-c", "-f", "bz3", "a", "b"]);
    assert!(!outcome.status.success());
    assert!(outcome.stdout.is_empty());
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("cannot concatenate"));
}

#[test]
fn two_inputs_have_two_outputs_and_one_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("first"), PAYLOAD).unwrap();
    fs::write(root.join("second"), b"second").unwrap();
    let packed = success(run(
        root,
        &["compress", "first", "second", "--progress=always"],
    ));
    assert!(packed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&packed.stderr).ends_with("Compressed 2 files\n"));
    fs::remove_file(root.join("first")).unwrap();
    fs::remove_file(root.join("second")).unwrap();
    fs::rename(root.join("second.zst"), root.join("second.payload")).unwrap();
    let decoded = success(run(
        root,
        &[
            "decompress",
            "first.zst",
            "second.payload",
            "--progress=always",
        ],
    ));
    let stderr = String::from_utf8_lossy(&decoded.stderr);
    assert!(stderr.contains(
        "warning: unrecognized compression suffix on second.payload; using second.payload.out"
    ));
    assert_eq!(
        stderr
            .lines()
            .filter(|line| *line == "Decompressed 2 files")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(fs::read(root.join("first")).unwrap(), PAYLOAD);
    assert_eq!(
        fs::read(root.join("second.payload.out")).unwrap(),
        b"second"
    );
}

#[test]
fn stdout_concatenates_in_order_and_stdin_defaults_to_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), b"a").unwrap();
    fs::write(root.join("b"), b"b").unwrap();
    let packed = success(run(root, &["compress", "-c", "a", "b"]));
    assert!(!root.join("a.zst").exists());
    assert_eq!(Filter::detect(&packed.stdout), Filter::Zstd);
    assert_eq!(
        pipe(root, &["decompress", "-"], &packed.stdout).stdout,
        b"ab"
    );

    let packed = pipe(root, &["compress", "-"], PAYLOAD);
    assert_eq!(
        pipe(root, &["decompress", "--stdout", "-"], &packed.stdout).stdout,
        PAYLOAD
    );

    for (name, bytes) in [("a.gz", b"a"), ("b.gz", b"b")] {
        let packed = pipe(root, &["compress", "-c", "-f", "gz", "-"], bytes);
        fs::write(root.join(name), packed.stdout).unwrap();
    }
    let output = success(run(root, &["decompress", "-c", "a.gz", "b.gz"]));
    assert_eq!(output.stdout, b"ab");
}

#[test]
fn explicit_output_and_double_dash_disambiguate_legacy_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), PAYLOAD).unwrap();
    success(run(root, &["compress", "a", "legacy.gz"]));
    let old = fs::read(root.join("legacy.gz")).unwrap();
    assert!(!run(root, &["compress", "a", "legacy.gz"]).status.success());
    assert_eq!(fs::read(root.join("legacy.gz")).unwrap(), old);
    success(run(root, &["compress", "--", "a", "legacy.gz"]));
    assert!(root.join("a.zst").is_file());
    assert!(root.join("legacy.gz.zst").is_file());
    success(run(root, &["decompress", "legacy.gz", "-o", "renamed.gz"]));
    assert_eq!(fs::read(root.join("renamed.gz")).unwrap(), PAYLOAD);
    assert!(
        !run(root, &["compress", "a", "legacy.gz", "-o", "other.gz"])
            .status
            .success()
    );
}

#[test]
fn rm_removes_only_inputs_with_verified_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("good"), PAYLOAD).unwrap();
    success(run(root, &["compress", "--rm", "good"]));
    assert!(!root.join("good").exists());
    success(run(root, &["decompress", "--rm", "good.zst"]));
    assert!(!root.join("good.zst").exists());
    assert_eq!(fs::read(root.join("good")).unwrap(), PAYLOAD);

    fs::write(root.join("good.zst"), b"existing").unwrap();
    let blocked = run(root, &["compress", "--rm", "good"]);
    assert!(!blocked.status.success());
    assert_eq!(fs::read(root.join("good")).unwrap(), PAYLOAD);
    assert_eq!(fs::read(root.join("good.zst")).unwrap(), b"existing");
    let mut broken = pipe(root, &["compress", "-c", "-f", "gz", "-"], PAYLOAD).stdout;
    let checksum = broken.len() - 8;
    broken[checksum] ^= 1;
    fs::write(root.join("bad.gz"), &broken).unwrap();
    assert!(
        !run(root, &["decompress", "--rm", "bad.gz"])
            .status
            .success()
    );
    assert_eq!(fs::read(root.join("bad.gz")).unwrap(), broken);
    assert!(!root.join("bad").exists());
    assert!(
        !run(root, &["compress", "--rm", "good", "-"])
            .status
            .success()
    );
    assert!(root.join("good").is_file());

    std::os::unix::fs::symlink("good", root.join("link")).unwrap();
    assert!(!run(root, &["compress", "--rm", "link"]).status.success());
    assert!(root.join("good").is_file());
    assert!(!root.join("link.zst").exists());
}

#[test]
fn generated_outputs_may_not_clobber_an_input_even_with_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), PAYLOAD).unwrap();
    fs::write(root.join("a.zst"), b"other input").unwrap();
    let output = run(
        root,
        &["compress", "--rm", "--overwrite", "--", "a", "a.zst"],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("overlaps an input"));
    assert_eq!(fs::read(root.join("a")).unwrap(), PAYLOAD);
    assert_eq!(fs::read(root.join("a.zst")).unwrap(), b"other input");
}
