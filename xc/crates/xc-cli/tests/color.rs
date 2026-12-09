use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");

#[test]
fn color_override_and_environment_precedence_apply_to_redirected_errors() {
    for (flags, no_color, force, escape) in [
        (&["--color=always"][..], "1", "0", true),
        (&["--color=never"][..], "", "1", false),
        (&["--color=auto"][..], "1", "1", true),
        (&["--color=auto"][..], "", "0", false),
    ] {
        let output = Command::new(XC)
            .env("NO_COLOR", no_color)
            .env("CLICOLOR_FORCE", force)
            .env("CLICOLOR", "0")
            .env("TERM", "xterm")
            .env("COLORTERM", "truecolor")
            .env("XC_COLORS", "accent=#123456")
            .args(flags)
            .args(["list", "not-an-existing-xc-fixture.tar"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let text = String::from_utf8(output.stderr).unwrap();
        assert_eq!(text.contains("\x1b[1;38;2;18;52;86m"), escape, "{text}");
        assert_eq!(text.contains('\x1b'), escape, "{text}");
        assert!(output.stdout.is_empty());
    }
}
