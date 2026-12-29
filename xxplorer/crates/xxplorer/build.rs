//! Icons and version details for the Windows programs (WIN-B08). The manifest (high DPI, no
//! administrator rights) comes with GPUI, and `package-windows.ps1` adds long paths to it. Other
//! systems get their icons from `assets/` when xxplorer is installed.

#[cfg(windows)]
fn main() {
    use std::path::PathBuf;
    use std::{env, fs};

    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let number = |name| env::var(name).unwrap().parse::<u16>().unwrap();
    let numbers = format!(
        "{},{},{},0",
        number("CARGO_PKG_VERSION_MAJOR"),
        number("CARGO_PKG_VERSION_MINOR"),
        number("CARGO_PKG_VERSION_PATCH")
    );
    for (program, id, title) in [
        ("xxplorer", "Xxplorer", "xxplorer"),
        ("xxdu", "DiskUsage", "xxplorer Disk Usage"),
        ("xximg", "DiskImager", "xxplorer Disk Imager"),
    ] {
        let pictures: Vec<(u32, Vec<u8>)> = [16, 24, 32, 48, 64, 128, 256]
            .into_iter()
            .map(|size| {
                let file =
                    format!("../../assets/icons/hicolor/{size}x{size}/apps/dev.xxplorer.{id}.png");
                println!("cargo:rerun-if-changed={file}");
                (
                    size,
                    fs::read(&file).unwrap_or_else(|error| panic!("{file}: {error}")),
                )
            })
            .collect();
        fs::write(out.join(format!("{program}.ico")), icon(&pictures)).unwrap();
        // GPUI gives its windows the icon with number 1.
        let script = format!(
            r#"1 ICON "{program}.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "{title}"
      VALUE "ProductName", "xxplorer"
      VALUE "OriginalFilename", "{program}.exe"
      VALUE "InternalName", "{program}"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        );
        let file = out.join(format!("{program}.rc"));
        fs::write(&file, script).unwrap();
        embed_resource::compile_for(&file, [program], embed_resource::NONE)
            .manifest_required()
            .unwrap();
    }
}

/// An `.ico` file holding these PNG pictures as they are.
#[cfg(windows)]
fn icon(pictures: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut file = Vec::new();
    for short in [0, 1, pictures.len() as u16] {
        file.extend(short.to_le_bytes());
    }
    let mut at = 6 + 16 * pictures.len() as u32;
    for (size, picture) in pictures {
        // 256 is written as 0.
        let size = *size as u8;
        file.extend([size, size, 0, 0]);
        file.extend(1u16.to_le_bytes());
        file.extend(32u16.to_le_bytes());
        file.extend((picture.len() as u32).to_le_bytes());
        file.extend(at.to_le_bytes());
        at += picture.len() as u32;
    }
    for (_, picture) in pictures {
        file.extend(picture);
    }
    file
}

#[cfg(not(windows))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
