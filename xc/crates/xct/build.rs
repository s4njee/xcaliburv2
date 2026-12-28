fn main() {
    println!("cargo:rerun-if-changed=src/regex_subexpressions.c");
    println!("cargo:rerun-if-changed=src/locale_character.c");
    cc::Build::new()
        .file("src/regex_subexpressions.c")
        .file("src/locale_character.c")
        .compile("xc_system_shims");
}
