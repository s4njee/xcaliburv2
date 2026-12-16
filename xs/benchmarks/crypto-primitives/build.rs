fn main() {
    println!("cargo:rerun-if-env-changed=XS_RS_STATIC_LIB_DIR");
    if let Ok(dir) = std::env::var("XS_RS_STATIC_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=static=xxhash");
    } else {
        println!("cargo:rustc-link-lib=dylib=xxhash");
    }
}
