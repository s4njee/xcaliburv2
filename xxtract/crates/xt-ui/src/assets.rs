// Ported from xxplorer crates/xx-ui/src/assets.rs @ c53afb29f2a7d11389812b5275e2858875dc9576; keep in step.

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"),
             include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = icons!(
    "add",
    "archive",
    "arrow-up",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "close",
    "comment",
    "convert",
    "delete",
    "dev.xxtract.Xxtract",
    "extract-here",
    "extract-to",
    "find",
    "folder",
    "info",
    "lock",
    "maximize",
    "minimize",
    "plus",
    "protect",
    "repair",
    "restore",
    "sfx",
    "test",
    "view",
);

const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf"),
];

pub const SANS: &str = "IBM Plex Sans";
pub const MONO: &str = "IBM Plex Mono";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(key, _)| *key == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, _)| (*key).into())
            .collect())
    }
}

pub fn load_fonts(cx: &mut App) {
    if let Err(error) = cx
        .text_system()
        .add_fonts(FONTS.iter().copied().map(Cow::Borrowed).collect())
    {
        tracing::warn!(%error, "could not load bundled IBM Plex fonts");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_valid_svg() {
        for (path, bytes) in ICONS {
            let source = std::str::from_utf8(bytes).unwrap();
            let doc = roxmltree::Document::parse(source).unwrap_or_else(|e| panic!("{path}: {e}"));
            let svg = doc.root_element();
            assert!(
                svg.has_tag_name(("http://www.w3.org/2000/svg", "svg")),
                "{path}"
            );
            assert!(svg.attribute("viewBox").is_some(), "{path}");
        }
    }

    #[test]
    fn every_inline_design_icon_is_bundled() {
        fn svg_contents(source: &str) -> impl Iterator<Item = &str> {
            source.split("<svg").skip(1).map(|svg| {
                let (_, contents) = svg.split_once('>').expect("opening SVG tag");
                contents
                    .split_once("</svg>")
                    .expect("closed SVG tag")
                    .0
                    .trim()
            })
        }

        let bundled: std::collections::HashSet<_> = ICONS
            .iter()
            .flat_map(|(_, bytes)| svg_contents(std::str::from_utf8(bytes).unwrap()))
            .collect();
        for (name, source) in [
            ("Main", include_str!("../../../design/Main.dc.html")),
            (
                "AddToArchive",
                include_str!("../../../design/AddToArchive.dc.html"),
            ),
            ("Extract", include_str!("../../../design/Extract.dc.html")),
            ("Info", include_str!("../../../design/Info.dc.html")),
            (
                "Overwrite",
                include_str!("../../../design/Overwrite.dc.html"),
            ),
            ("Password", include_str!("../../../design/Password.dc.html")),
            ("Progress", include_str!("../../../design/Progress.dc.html")),
        ] {
            for svg in svg_contents(source) {
                assert!(bundled.contains(svg), "unbundled SVG in {name}: {svg}");
            }
        }
    }

    #[test]
    fn toolbar_commands_are_embedded() {
        for name in [
            "add",
            "extract-to",
            "extract-here",
            "test",
            "view",
            "delete",
            "find",
            "info",
            "comment",
            "protect",
            "repair",
            "convert",
            "sfx",
        ] {
            assert!(Assets.load(&format!("icons/{name}.svg")).unwrap().is_some());
        }
    }
}
