#![cfg(target_os = "linux")]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn decode(path: &Path, rotation: u8) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xview"))
        .arg("--image-worker")
        .arg(std::process::id().to_string())
        .arg(rotation.to_string())
        .arg(path)
        .output()
        .unwrap()
}

fn preview(output: &Output) -> xview_core::Preview {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    xview_core::Preview::read(output.stdout.as_slice()).unwrap()
}

#[test]
fn worker_decodes_each_image_and_applies_exif_before_user_rotation() {
    for ext in ["bmp", "gif", "jpg", "png", "tiff", "webp"] {
        let decoded = preview(&decode(&fixture(&format!("chart.{ext}")), 0));
        assert_eq!(decoded.image.dimensions(), (160, 96), "{ext}");
        assert_eq!(
            decoded.overview.first_only,
            matches!(ext, "gif" | "tiff"),
            "{ext}"
        );
        let at = |x, y| decoded.image.get_pixel(x, y).0;
        assert!(at(0, 0)[0] > 210 && at(0, 0)[2] < 50, "{ext} orientation");
        if matches!(ext, "png" | "webp") {
            assert_eq!(at(10, 10)[3], 64);
            assert_eq!(at(11, 10)[3], 0);
        }
    }
    assert_eq!(
        preview(&decode(&fixture("chart.jpg"), 1))
            .image
            .dimensions(),
        (96, 160)
    );
}

#[test]
fn worker_rejects_a_device_and_unsupported_documents() {
    for path in [
        PathBuf::from("/dev/zero"),
        fixture("field.pdf"),
        fixture("missing.png"),
    ] {
        let output = decode(&path, 0);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}
