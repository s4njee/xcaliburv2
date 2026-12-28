//! What every target links: libFuzzer, and where its coverage tables start and end on Windows.

/// `libfuzzer_sys::fuzz_target!`. On Windows, Rust's own abort ends the program at once, before
/// libFuzzer can save the input, so there a panic calls C's, which libFuzzer handles.
#[macro_export]
macro_rules! fuzz_target {
    (|$bytes:ident: &[u8]| $body:expr) => {
        ::libfuzzer_sys::fuzz_target!(init: $crate::save_inputs(), |$bytes: &[u8]| $body);
    };
}

pub fn save_inputs() {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn abort() -> !;
        }
        drop(std::panic::take_hook());
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            report(panic);
            // SAFETY: it takes nothing and does not return.
            unsafe { abort() }
        }));
    }
}

/// The compiler puts a table for each crate in these sections, and the linker sorts them by what
/// follows the `$`. Clang's own runtime defines these names, and Rust comes without it. The names,
/// sections and types are those of LLVM's `sanitizer_coverage_win_sections.cpp`.
#[cfg(all(windows, target_env = "msvc"))]
mod sections {
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".SCOV$CA")]
    static mut __start___sancov_cntrs: u64 = 0;
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".SCOV$CZ")]
    static mut __stop___sancov_cntrs: u8 = 0;
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".SCOVP$A")]
    static __start___sancov_pcs: u64 = 0;
    #[unsafe(no_mangle)]
    #[unsafe(link_section = ".SCOVP$Z")]
    static __stop___sancov_pcs: u8 = 0;
}
