//! Synthetic CFR video with HDR10+ that does not start until after the header
//! probe. The encoder must preserve the varying side data through both chunks.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn ok(cmd: &mut Command) -> Output {
    let result = cmd.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn hdr10plus_sei(nits: u32, max_red: u32) -> Vec<u8> {
    // SMPTE ST 2094-40 app 4, one window and no optional peak-luminance grids
    // or tone-mapping curve. Numbers are synthetic, not from a media fixture.
    let mut bits = Vec::new();
    let mut put = |n: usize, value: u32| {
        bits.extend((0..n).rev().map(|i| ((value >> i) & 1) as u8));
    };
    for (width, val) in [
        (8, 1),
        (2, 1),
        (27, nits),
        (1, 0),
        (17, max_red),
        (17, 2_000),
        (17, 1_000),
        (17, 1000),
        (4, 1),
        (7, 99),
        (17, 1500),
        (10, 0),
        (1, 0),
        (1, 0),
        (1, 0),
    ] {
        put(width, val);
    }
    bits.resize(bits.len().next_multiple_of(8), 0);
    let payload: Vec<_> = [0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04]
        .into_iter()
        .chain(
            bits.as_chunks::<8>().0.iter()
                .map(|b| b.iter().fold(0, |a, bit| (a << 1) | bit)),
        )
        .collect();
    let mut sei = vec![0, 0, 0, 1, 39 << 1, 1];
    let mut zeroes = 0;
    for b in [4, payload.len() as u8].into_iter().chain(payload).chain([0x80]) {
        if zeroes == 2 && b <= 3 {
            sei.push(3);
            zeroes = 0;
        }
        sei.push(b);
        zeroes = if b == 0 { zeroes + 1 } else { 0 };
    }
    sei
}

fn fixture(dir: &Path, dynamic: bool) -> std::path::PathBuf {
    let encoded = dir.join("plain.hevc");
    ok(Command::new("ffmpeg").args([
        "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=160x96:r=24:d=0.5",
        "-pix_fmt", "yuv420p10le", "-colorspace", "bt2020nc", "-color_primaries", "bt2020",
        "-color_trc", "smpte2084", "-color_range", "tv", "-c:v", "libx265", "-preset", "ultrafast",
        "-x265-params", "pools=1:frame-threads=1:keyint=24:bframes=0:repeat-headers=1:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)L(10000000,50):max-cll=1000,400",
        "-f", "hevc",
    ]).arg(&encoded));
    let base = fs::read(encoded).unwrap();
    let starts: Vec<_> = base
        .windows(3)
        .enumerate()
        .filter(|(_, b)| *b == [0, 0, 1])
        .map(|(i, _)| i)
        .chain([base.len()])
        .collect();
    let mut changed = Vec::new();
    let mut i = 0;
    for w in starts.windows(2) {
        let nal = &base[(w[0] + 3)..w[1]];
        let is_picture = (nal[0] >> 1) & 63 <= 31;
        if dynamic && is_picture && i >= 3 {
            // Vary the first of the three repeated maxscl fields, too.
            changed.extend(hdr10plus_sei(400 + (i % 3) * 100, 4000 + i * 80));
        }
        changed.extend([0, 0, 1]);
        changed.extend(nal);
        if is_picture {
            i += 1;
        }
    }
    assert_eq!(i, 12);
    let hevc = dir.join("source.hevc");
    fs::write(&hevc, changed).unwrap();
    let source = dir.join("source.mkv");
    ok(Command::new("ffmpeg")
        .args(["-v", "error", "-fflags", "+genpts", "-i"])
        .arg(&hevc)
        .args(["-map", "0:v:0", "-c", "copy"])
        .arg(&source));
    source
}

fn side_rows(file: &Path, kind: &str) -> Vec<Vec<String>> {
    let result = ok(Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=key_frame:frame_side_data",
            "-of",
            "flat",
        ])
        .arg(file));
    let mut frames: Vec<Vec<String>> = Vec::new();
    let mut active = false;
    for row in String::from_utf8(result.stdout).unwrap().lines() {
        let (index, rest) = row
            .strip_prefix("frames.frame.")
            .unwrap()
            .split_once('.')
            .unwrap();
        let index: usize = index.parse().unwrap();
        if index == frames.len() {
            frames.push(Vec::new());
            active = false;
        }
        if let Some(field) = rest
            .strip_prefix("side_data_list.side_data.")
            .and_then(|s| s.split_once('.'))
            .map(|(_, field)| field)
        {
            if let Some(name) = field.strip_prefix("side_data_type=") {
                active = name.trim_matches('"') == kind;
            } else if active {
                frames[index].push(field.to_owned());
            }
        }
    }
    frames
}

fn xdis(dir: &Path, source: &Path, out: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xdis"));
    cmd.arg("--db")
        .arg(dir.join("ledger.db"))
        .args(["av1", "--method", "whole", "--preset", "8", "--zones"])
        .arg(dir.join("zones.toml"))
        .arg("--output")
        .arg(out)
        .arg(source);
    cmd
}

#[test]
#[ignore = "requires FFmpeg with libx265, libsvtav1 and HDR10+-capable libaom"]
fn hdr_static_and_varying_hdr10plus_survive_and_missing_metadata_blocks_publication() {
    for dynamic in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let src = fixture(dir.path(), dynamic);
        let output = dir.path().join("out");
        let expected = side_rows(&src, "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)");
        assert_eq!(expected.len(), 12);
        assert!(expected[..3].iter().all(Vec::is_empty));
        if dynamic {
            assert!(expected[3..].iter().all(|f| !f.is_empty()));
            assert_ne!(expected[3], expected[4]);
        }
        fs::write(
            dir.path().join("zones.toml"),
            "[[zone]]\nstart_frame=5\nend_frame=12\n",
        )
        .unwrap();
        let result = ok(&mut xdis(dir.path(), &src, &output));
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains(if dynamic {
            "with libaom-av1"
        } else {
            "with libsvtav1"
        }));
        assert!(log.contains("chunk 1 verified on local"), "{log}");
        let video = output.join("source.av1.mkv");
        assert_eq!(
            side_rows(&video, "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)"),
            expected
        );
        if !dynamic {
            continue;
        }
        let wrapper = dir.path().join("strip-at-mux");
        fs::write(&wrapper, r#"#!/bin/sh
set -eu
ffmpeg "$@"
for arg do target=$arg; done
case "$target" in
  */.xdis-av1-*)
    ffmpeg -v error -i "$target" -map 0 -c copy -bsf:v filter_units=remove_types=5 -f matroska "$target.stripped"
    mv -f -- "$target.stripped" "$target"
    ;;
esac
"#).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let bad_out = dir.path().join("bad-out");
        let result = xdis(dir.path(), &src, &bad_out)
            .arg("--ffmpeg")
            .arg(wrapper)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains("Verifying: "), "{log}");
        assert!(log.contains("HDR10+ metadata differs at source frame 3"), "{log}");
        assert!(!bad_out.join("source.av1.mkv").exists());
    }
}
