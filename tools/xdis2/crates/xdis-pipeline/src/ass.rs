//! Text subtitles with a look of their own (backlog.md G20.1): ASS, with the fonts in the file.
//! It is the look of `scripts/style-subtitles.py`, which did this to finished files.

pub const FONTS: [(&str, &[u8]); 2] = [
    (
        "Roboto-Medium.ttf",
        include_bytes!("../../../assets/fonts/Roboto-Medium.ttf"),
    ),
    (
        "Roboto-MediumItalic.ttf",
        include_bytes!("../../../assets/fonts/Roboto-MediumItalic.ttf"),
    ),
];
pub const FONT_TYPE: &str = "application/x-truetype-font";

/// White with a black outline, at the size of a 1080p picture. The width follows the picture's
/// shape, or the letters would be stretched.
const HEADER: &str = "[Script Info]
ScriptType: v4.00+
PlayResX: {width}
PlayResY: 1080
WrapStyle: 0
ScaledBorderAndShadow: yes
YCbCr Matrix: TV.709

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, \
Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Roboto Medium,78,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
0,0,0,0,100,100,0,0,1,4.5,0,2,60,60,60,1

[Events]
";

/// FFmpeg's plain ASS with the look in place of its own. `None`: it has no lines.
pub fn styled(plain: &str, (width, height): (u32, u32)) -> Option<String> {
    let plain = plain.replace('\r', "");
    let (_, events) = plain.split_once("[Events]\n")?;
    events
        .lines()
        .any(|line| line.starts_with("Dialogue:"))
        .then(|| {
            let width = (1080 * width).checked_div(height).filter(|w| *w > 0);
            let header = HEADER.replace("{width}", &width.unwrap_or(1920).to_string());
            header + events
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_stay_and_the_look_changes() {
        let lines = "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                     Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\i1}Hello,{\\i0} you\n";
        let plain =
            format!("[Script Info]\r\n[V4+ Styles]\nStyle: Default,Arial,16\n\n[Events]\n{lines}");
        let made = styled(&plain, (1920, 1080)).unwrap();
        assert!(made.ends_with(lines) && made.contains("Roboto Medium,78"));
        assert!(!made.contains("Arial"));
        assert_eq!(styled("[Events]\nFormat: Layer\n", (1920, 1080)), None);
    }
}
