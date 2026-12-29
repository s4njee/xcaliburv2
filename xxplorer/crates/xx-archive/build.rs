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
//!
//! Windows has no libarchive, so there the source is needed (WIN-B05). Its zlib, bzip2, zstd and
//! liblzma come from crates; XML, character sets and checksums are Windows' own.

use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = "3.8.10";
const RAR_READER: &str = "libarchive/archive_read_support_format_rar.c";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(xx_bundled_libarchive)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=windows/bzlib.h");
    println!("cargo:rerun-if-env-changed=XX_LIBARCHIVE_SRC");
    println!("cargo:rerun-if-env-changed=XX_BUNDLED_LIBARCHIVE");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    if os != "macos" && os != "windows" {
        return;
    }
    let windows = os == "windows";
    if windows && !cfg!(windows) {
        // Only checked from another system, never linked.
        return;
    }
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let source = std::env::var_os("XX_LIBARCHIVE_SRC").map_or_else(
        || manifest.join(format!("../../third_party/libarchive-{VERSION}")),
        PathBuf::from,
    );
    let required = std::env::var_os("XX_BUNDLED_LIBARCHIVE").is_some_and(|v| v == "1");
    if !source.join("CMakeLists.txt").is_file() {
        if required || windows {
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
    println!(
        "cargo:rerun-if-changed={}",
        source.join(RAR_READER).display()
    );
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let lib = if windows {
        #[cfg(windows)]
        {
            build_for_windows(&source, &out)
        }
        #[cfg(not(windows))]
        unreachable!("Cross-checking Windows skips native libarchive linking")
    } else {
        build(&source, &out)
    };
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=archive");
    println!("cargo:rustc-cfg=xx_bundled_libarchive");
    if windows {
        for system in ["advapi32", "bcrypt", "uuid", "xmllite"] {
            println!("cargo:rustc-link-lib=dylib={system}");
        }
        return;
    }
    // What libarchive.a calls into: the system's compression, iconv and XML (for xar and
    // .xip) libraries. zstd and liblzma come from zstd-sys and lzma-sys, linked through them.
    for system in ["z", "bz2", "iconv", "xml2"] {
        println!("cargo:rustc-link-lib=dylib={system}");
    }
}

/// Configure and build libarchive into `out`; the directory holding `libarchive.a`.
fn build(source: &Path, out: &Path) -> PathBuf {
    let build = out.join("libarchive-build");
    let install = out.join("libarchive");
    let lib = install.join("lib");
    let mtime = |path: &Path| path.metadata().and_then(|metadata| metadata.modified());
    if let (Ok(built), Ok(reader)) = (
        mtime(&lib.join("libarchive.a")),
        mtime(&source.join(RAR_READER)),
    ) && built >= reader
    {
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
    options(&mut configure, &["ENABLE_LIBXML2", "ENABLE_ICONV"]);
    run(&mut configure);
    check(&build, "HAVE_LIBXML2");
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

/// Configure and build libarchive with MSVC into `out`; the directory holding `archive.lib`.
#[cfg(windows)]
fn build_for_windows(source: &Path, out: &Path) -> PathBuf {
    // Use a short, separate directory from older builds whose CMake cache may contain GCC.
    let build = out.join("m");
    let lib = build.join("lib");
    let target = std::env::var("TARGET").expect("Cargo's target triple");
    let compiler = cc::windows_registry::find_tool(&target, "cl.exe").unwrap_or_else(|| {
        panic!("libarchive needs the Visual Studio C++ build tools and Windows SDK for {target}")
    });
    let bzip2 = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("windows");
    // CMake reads a backslash as the start of an escape.
    let slashes = |path: &Path| path.display().to_string().replace('\\', "/");
    let set = |name: &str| {
        let path = std::env::var(name).unwrap_or_else(|_| panic!("no {name}"));
        slashes(Path::new(&path))
    };
    let library = |root: &str, name: &str| {
        let root = PathBuf::from(set(root));
        [root.join("lib"), root.clone()]
            .iter()
            .flat_map(|folder| {
                [
                    folder.join(format!("{name}.lib")),
                    folder.join(format!("lib{name}.a")),
                ]
            })
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("no {name} library in {}", root.display()))
    };
    let mut configure = Command::new("cmake");
    configure
        .envs(compiler.get_envs())
        .arg("-S")
        .arg(source)
        .arg("-B")
        .arg(&build)
        // Ninja otherwise picks the first usable compiler on PATH, which can be MinGW GCC.
        .arg(format!("-DCMAKE_C_COMPILER={}", slashes(compiler.path())))
        .arg("-DCMAKE_C_FLAGS=/DWIN32 /D_WINDOWS /DLZMA_API_STATIC")
        // Prefer the Windows SDK backends even if CMake finds libraries from another toolchain.
        .arg("-DENABLE_LIBXML2=OFF")
        .arg("-DENABLE_ICONV=OFF")
        // CMake keeps these header checks when the libraries are disabled in an existing build.
        .args(["-U", "HAVE_LIBXML_XML*_H", "-U", "HAVE_LOCALCHARSET_H"])
        // Its own headers are fine without this, and a new compiler has new warnings.
        .arg("-DENABLE_WERROR=OFF")
        .arg(format!("-DZLIB_INCLUDE_DIR={}", set("DEP_Z_INCLUDE")))
        .arg(format!(
            "-DZLIB_LIBRARY={}",
            slashes(&library("DEP_Z_ROOT", "z"))
        ))
        .arg(format!("-DZSTD_INCLUDE_DIR={}", set("DEP_ZSTD_INCLUDE")))
        .arg(format!(
            "-DZSTD_LIBRARY={}",
            slashes(&library("DEP_ZSTD_ROOT", "zstd"))
        ))
        .arg(format!("-DLIBLZMA_INCLUDE_DIR={}", set("DEP_LZMA_INCLUDE")))
        .arg(format!(
            "-DLIBLZMA_LIBRARY={}",
            slashes(&library("DEP_LZMA_ROOT", "lzma"))
        ))
        // libbz2-rs-sys is Rust: a header is all there is, and it is linked with the program.
        .arg(format!("-DBZIP2_INCLUDE_DIR={}", slashes(&bzip2)))
        .arg(format!("-DBZIP2_LIBRARIES={}", slashes(&bzip2)));
    // The program's own C runtime, which the installer's build has inside.
    let features = std::env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    if features.split(',').any(|feature| feature == "crt-static") {
        configure.arg("-DMSVC_USE_STATIC_CRT=ON");
    }
    options(&mut configure, &["ENABLE_WIN32_XMLLITE", "ENABLE_CNG"]);
    run(&mut configure);
    check(&build, "HAVE_LIBXMLLITE");
    run(Command::new("cmake")
        .envs(compiler.get_envs())
        .arg("--build")
        .arg(&build)
        .args([
            "--target",
            "archive_static",
            "--config",
            "Release",
            "--parallel",
        ]));
    std::fs::create_dir_all(&lib).unwrap();
    let made = ["libarchive/Release", "libarchive"]
        .iter()
        .flat_map(|folder| ["archive.lib", "archive_static.lib"].map(|name| (folder, name)))
        .map(|(folder, name)| build.join(folder).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no archive library in {}", build.display()));
    std::fs::copy(made, lib.join("archive.lib")).unwrap();
    lib
}

/// What libarchive is built with everywhere, and `own` for this system.
fn options(configure: &mut Command, own: &[&str]) {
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
        "ENABLE_XATTR",
        "ENABLE_INSTALL",
    ];
    for option in off {
        configure.arg(format!("-D{option}=OFF"));
    }
    for option in on.iter().chain(own) {
        configure.arg(format!("-D{option}=ON"));
    }
}

/// CMake quietly builds without a library it can't find, and libarchive then shells out to a
/// program for that format (`lzip -d`, `xz -d`) that a clean computer doesn't have.
fn check(build: &Path, xml: &str) {
    let config = std::fs::read_to_string(build.join("config.h")).expect("libarchive's config.h");
    for wanted in [
        "HAVE_LIBLZMA",
        "HAVE_LIBZSTD",
        "HAVE_LIBBZ2",
        "HAVE_LIBZ",
        xml,
    ] {
        assert!(
            config.contains(&format!("#define {wanted} 1")),
            "libarchive was configured without {wanted}"
        );
    }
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
