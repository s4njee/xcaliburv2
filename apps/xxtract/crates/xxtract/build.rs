fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../assets/windows/xxtract.ico");
        println!("cargo:rerun-if-changed=../../assets/windows/xxtract.rc");
        embed_resource::compile_for(
            "../../assets/windows/xxtract.rc",
            ["xxtract"],
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("compile xxtract's Windows icon");
    }
}
