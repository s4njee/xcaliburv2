//! On macOS, libarchive 3.8 is compiled into xxplorer (MAC-Z1): the system's 3.7.4 can't read
//! RAR5 archives that 3.8 reads, and a clean Mac has no other. The source is the release
//! `scripts/fetch-libarchive.sh` fetches and checks; this builds it once per target directory
//! with CMake, static and read-only (no bsdtar or tests), against the system's zlib, bzip2, iconv
//! and libxml2, and the zstd and liblzma that `zstd-sys` and `lzma-sys` compile (the SDK has no
//! headers for those two). Homebrew's copies are kept out, so the app runs where Homebrew isn't
//! installed.
//!
//! Without the source, the system's library is linked and a warning says so; a release bundle
//! sets `XX_BUNDLED_LIBARCHIVE=1`, which makes that an error. Elsewhere this does nothing: Linux
//! links its own libarchive (see `src/ffi.rs`).

use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "3.8.10";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(xx_bundled_libarchive)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=XX_LIBARCHIVE_SRC");
    println!("cargo:rerun-if-env-changed=XX_BUNDLED_LIBARCHIVE");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = std::env::var_os("XX_LIBARCHIVE_SRC").map_or_else(
        || manifest.join(format!("../../third_party/libarchive-{VERSION}")),
        PathBuf::from,
    );
    let required = std::env::var_os("XX_BUNDLED_LIBARCHIVE").is_some_and(|v| v == "1");
    if !source.join("CMakeLists.txt").is_file() {
        if required {
            panic!(
                "libarchive {VERSION} isn't in {}: run scripts/fetch-libarchive.sh",
                source.display()
            );
        }
        println!(
            "cargo:warning=linking macOS's own libarchive, which can't read RAR5; \
             run xxplorer/scripts/fetch-libarchive.sh to bundle {VERSION}"
        );
        println!("cargo:rustc-link-lib=dylib=archive");
        return;
    }
    println!(
        "cargo:rerun-if-changed={}",
        source.join("CMakeLists.txt").display()
    );
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let lib = build(&source, &out);
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=archive");
    // What libarchive.a calls into: the system's compression, iconv and XML (for xar and
    // .xip) libraries. zstd and liblzma come from zstd-sys and lzma-sys, linked through them.
    for system in ["z", "bz2", "iconv", "xml2"] {
        println!("cargo:rustc-link-lib=dylib={system}");
    }
    println!("cargo:rustc-cfg=xx_bundled_libarchive");
}

/// Configure and build libarchive into `out`; the directory holding `libarchive.a`.
fn build(source: &Path, out: &Path) -> PathBuf {
    let build = out.join("libarchive-build");
    let install = out.join("libarchive");
    let lib = install.join("lib");
    if lib.join("libarchive.a").is_file() {
        return lib;
    }
    let zstd_include = std::env::var("DEP_ZSTD_INCLUDE").expect("zstd-sys's headers");
    let zstd_root = std::env::var("DEP_ZSTD_ROOT").expect("zstd-sys's library");
    let lzma_include = std::env::var("DEP_LZMA_INCLUDE").expect("lzma-sys's headers");
    let lzma_root = std::env::var("DEP_LZMA_ROOT").expect("lzma-sys's library");
    let sdk = output(Command::new("xcrun").args(["--show-sdk-path"]));
    let target = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into());
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        _ => "x86_64",
    };
    let off = [
        "ENABLE_TAR",
        "ENABLE_CPIO",
        "ENABLE_CAT",
        "ENABLE_UNZIP",
        "ENABLE_TEST",
        "ENABLE_COVERAGE",
        "ENABLE_OPENSSL",
        "ENABLE_MBEDTLS",
        "ENABLE_NETTLE",
        "ENABLE_LIBB2",
        "ENABLE_LZ4",
        "ENABLE_LZO",
        "ENABLE_EXPAT",
        "ENABLE_PCREPOSIX",
        "ENABLE_PCRE2POSIX",
        "ENABLE_ACL",
        "BUILD_SHARED_LIBS",
    ];
    let on = [
        "ENABLE_ZLIB",
        "ENABLE_BZip2",
        "ENABLE_LZMA",
        "ENABLE_ZSTD",
        "ENABLE_LIBXML2",
        "ENABLE_ICONV",
        "ENABLE_XATTR",
        "ENABLE_INSTALL",
    ];
    let mut configure = Command::new("cmake");
    configure
        .arg("-S")
        .arg(source)
        .arg("-B")
        .arg(&build)
        .arg("-G")
        .arg(if has("ninja") {
            "Ninja"
        } else {
            "Unix Makefiles"
        })
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg(format!("-DCMAKE_INSTALL_PREFIX={}", install.display()))
        .arg(format!("-DCMAKE_OSX_SYSROOT={sdk}"))
        .arg(format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={target}"))
        .arg(format!("-DCMAKE_OSX_ARCHITECTURES={arch}"))
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON")
        // Only the SDK's libraries: none of Homebrew's, which a clean Mac doesn't have.
        .arg("-DCMAKE_IGNORE_PREFIX_PATH=/opt/homebrew;/usr/local;/opt/local")
        .arg("-DCMAKE_FIND_FRAMEWORK=NEVER")
        .arg(format!("-DZSTD_INCLUDE_DIR={zstd_include}"))
        .arg(format!("-DZSTD_LIBRARY={zstd_root}/libzstd.a"))
        .arg(format!("-DLIBLZMA_INCLUDE_DIR={lzma_include}"))
        .arg(format!("-DLIBLZMA_LIBRARY={lzma_root}/liblzma.a"))
        .env("PKG_CONFIG_LIBDIR", "/nonexistent")
        .env_remove("PKG_CONFIG_PATH");
    for option in off {
        configure.arg(format!("-D{option}=OFF"));
    }
    for option in on {
        configure.arg(format!("-D{option}=ON"));
    }
    run(&mut configure);
    // CMake quietly builds without a library it can't find, and libarchive then shells out to a
    // program for that format (`lzip -d`, `xz -d`) that a clean Mac doesn't have.
    let config = std::fs::read_to_string(build.join("config.h")).expect("libarchive's config.h");
    for wanted in [
        "HAVE_LIBLZMA",
        "HAVE_LIBZSTD",
        "HAVE_LIBBZ2",
        "HAVE_LIBZ",
        "HAVE_LIBXML2",
    ] {
        assert!(
            config.contains(&format!("#define {wanted} 1")),
            "libarchive was configured without {wanted}"
        );
    }
    run(Command::new("cmake").arg("--build").arg(&build).args([
        "--target",
        "install",
        "--parallel",
    ]));
    // CMake names its install directory lib or lib64 by platform; on macOS it is lib.
    assert!(
        lib.join("libarchive.a").is_file(),
        "no libarchive.a in {}",
        lib.display()
    );
    lib
}

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").output().is_ok()
}

fn run(command: &mut Command) {
    let status = command
        .status()
        .unwrap_or_else(|e| panic!("{command:?}: {e} (CMake is needed to build libarchive)"));
    assert!(status.success(), "{command:?} failed");
}

fn output(command: &mut Command) -> String {
    let out = command.output().expect("xcrun");
    assert!(out.status.success(), "{command:?} failed");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
