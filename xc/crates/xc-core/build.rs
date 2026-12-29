fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=XC_STATIC_PREFIX");
    #[cfg(feature = "libarchive")]
    link_archive();

    #[cfg(feature = "experimental-bzip3")]
    pkg_config::Config::new()
        .atleast_version("1.5.5")
        .statik(false)
        .probe("bzip3")
        .expect("experimental-bzip3 requires shared libbzip3 >= 1.5.5 and its bzip3.pc file");
}

#[cfg(feature = "libarchive")]
fn link_archive() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The xx-archive crate supplies the Windows static library and its native dependencies.
        return;
    }
    if !cfg!(feature = "vendored-libarchive") || cfg!(feature = "system-libarchive") {
        println!("cargo:rustc-link-lib=dylib=archive");
        return;
    }
    let prefix = std::env::var_os("XC_STATIC_PREFIX").expect(
        "run xc/scripts/build-static-deps.sh and set XC_STATIC_PREFIX to its output directory",
    );
    let lib = std::path::Path::new(&prefix).join("lib");
    println!("cargo:rustc-link-search=native={}", lib.display());

    let target = std::env::var("CARGO_CFG_TARGET_OS").expect("Cargo provides the target OS");
    let mut archives = vec!["archive", "z", "bz2", "lzma", "zstd", "lz4", "expat"];
    if target == "linux" {
        archives.push("crypto");
    }
    for name in archives {
        let path = lib.join(format!("lib{name}.a"));
        assert!(
            path.is_file(),
            "missing vendored library {}",
            path.display()
        );
        println!("cargo:rerun-if-changed={}", path.display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    if target == "macos" {
        println!("cargo:rustc-link-lib=dylib=iconv");
    }
}
