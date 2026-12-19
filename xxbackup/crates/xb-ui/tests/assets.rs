use gpui::AssetSource;
use resvg::{tiny_skia, usvg};
use roxmltree::Document;
use std::{collections::BTreeSet, fs, path::Path};
use xb_ui::{
    APP_ID,
    assets::{Assets, Icon},
};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

#[test]
fn every_icon_is_bundled_and_renders_at_toolbar_size() {
    let files: BTreeSet<_> = fs::read_dir(Path::new(ROOT).join("assets/icons"))
        .unwrap()
        .map(|entry| Path::new("icons").join(entry.unwrap().file_name()))
        .collect();
    let listed: BTreeSet<_> = Assets
        .list("icons/")
        .unwrap()
        .iter()
        .map(|path| std::path::PathBuf::from(path.as_ref()))
        .collect();
    assert_eq!(files, listed);
    assert_eq!(files.len(), Icon::ALL.len());
    assert!(Assets.load("icons/missing.svg").unwrap().is_none());

    for &icon in Icon::ALL {
        let path = icon.path();
        let bytes = Assets.load(path).unwrap().unwrap();
        let doc = Document::parse(str::from_utf8(&bytes).unwrap()).unwrap();
        let root = doc.root_element();
        assert!(
            root.has_tag_name(("http://www.w3.org/2000/svg", "svg")),
            "{path}"
        );
        if icon != Icon::App {
            for (attr, expected) in [
                ("viewBox", "0 0 16 16"),
                ("fill", "none"),
                ("stroke", "currentColor"),
                ("stroke-width", "1.75"),
                ("stroke-linecap", "round"),
                ("stroke-linejoin", "round"),
            ] {
                assert_eq!(root.attribute(attr), Some(expected), "{path}: {attr}");
            }
        }
        let tree = usvg::Tree::from_data(&bytes, &Default::default()).unwrap();
        let size = tree.size();
        let scale = tiny_skia::Transform::from_scale(16. / size.width(), 16. / size.height());
        let mut pixels = tiny_skia::Pixmap::new(16, 16).unwrap();
        resvg::render(&tree, scale, &mut pixels.as_mut());
        assert!(
            pixels.pixels().iter().any(|p| p.alpha() > 0),
            "blank {path}"
        );
    }
}

#[test]
fn every_artboard_action_has_an_icon() {
    // The canvas uses text and Unicode glyphs. Keep its labels out of runtime code.
    let mut sidebar = BTreeSet::new();
    let mut count = 0;
    for entry in fs::read_dir(Path::new(ROOT).join("design")).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".dc.html") {
            continue;
        }
        count += 1;
        let html = fs::read_to_string(&path).unwrap();
        assert!(
            html.contains("href=\"theme/xxplorer-dark.css\""),
            "{path:?}"
        );
        for component in html
            .split("component-from-global-scope=\"Blackbird.")
            .skip(1)
        {
            let (tag, body) = component.split_once('>').unwrap();
            let (kind, attrs) = tag.split_once('"').unwrap();
            let label = match kind {
                "SidebarItem" | "IconButton" => attrs
                    .split_once("label=\"")
                    .unwrap()
                    .1
                    .split('"')
                    .next()
                    .unwrap(),
                "Button" => body.split_once("</x-import>").unwrap().0.trim(),
                "TextField" if attrs.contains("glyph=\"⌕\"") => "Search",
                _ => continue,
            };
            if kind == "SidebarItem" {
                sidebar.insert(label.to_owned());
            }
            let icon = match label {
                "Overview" => Icon::Overview,
                "Plans" => Icon::Plans,
                "Snapshots" => Icon::Snapshots,
                "Repositories" => Icon::Repositories,
                "Jobs" => Icon::Jobs,
                "Hosts" => Icon::Hosts,
                "Reports" | "Open drill report" => Icon::Reports,
                "Settings" => Icon::Settings,
                "Search" => Icon::Search,
                "Back up now" => Icon::Backup,
                "Restore"
                | "Restore…"
                | "Restore 3 items…"
                | "Restore this version…"
                | "{{ goLabel }}" => Icon::Restore,
                "Minimize" => Icon::Minimize,
                "Maximize" => Icon::Maximize,
                "Close" | "Remove source" | "Cancel" | "Cancel backup" => Icon::Close,
                "Diff with previous" | "Compare" => Icon::Diff,
                "Mount" => Icon::Mount,
                "Download as…" => Icon::Download,
                "Copy path" => Icon::Copy,
                "Check all" | "Check now" | "Run check on office-serve" => Icon::Check,
                "Replicate…" => Icon::Replicate,
                "Add repository…" | "Add destination…" => Icon::Add,
                "Prune…" => Icon::Prune,
                "Unlock" => Icon::Unlock,
                "Add key…" => Icon::Key,
                "Print recovery kit" => Icon::Print,
                "Rotate…" => Icon::Rotate,
                "Add folder…" => Icon::Folder,
                "Add database…" => Icon::Database,
                "Add command output…" => Icon::Terminal,
                "View TOML" => Icon::File,
                "Dry run" => Icon::DryRun,
                "Save plan" => Icon::Save,
                "Run in background" => Icon::Background,
                _ => panic!("missing icon for {label} in {path:?}"),
            };
            assert!(Assets.load(icon.path()).unwrap().is_some());
        }
    }
    assert!(count >= 6);
    assert_eq!(sidebar.len(), 9);
}

#[test]
fn launcher_and_appstream_agree_with_the_desktop_binary() {
    let assets = Path::new(ROOT).join("assets");
    let desktop = format!("{APP_ID}.desktop");
    let launcher = fs::read_to_string(assets.join(&desktop)).unwrap();
    let xml = fs::read_to_string(assets.join(format!("{APP_ID}.metainfo.xml"))).unwrap();
    let doc = Document::parse(&xml).unwrap();
    let text = |tag: &str| {
        doc.descendants()
            .find(|n| n.has_tag_name(tag))
            .unwrap()
            .text()
            .unwrap()
    };
    assert_eq!(text("id"), APP_ID);
    assert_eq!(text("launchable"), desktop);
    assert_eq!(text("binary"), "xxbackup-desktop");
    assert!(
        launcher
            .lines()
            .any(|line| line == format!("Exec={}", text("binary")))
    );
    assert!(
        launcher
            .lines()
            .any(|line| line == format!("Icon={APP_ID}"))
    );
    assert_eq!(Icon::App.path(), format!("icons/{APP_ID}.svg"));
}
