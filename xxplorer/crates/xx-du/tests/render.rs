//! The treemap renderer (plan-ncdu.md §5.3–5.4): golden images of small fixed trees, cushioned
//! and flat, dark and light; band-parallel rendering matching single-threaded; header strips
//! keeping children below them; and the palettes' contrast and distinctness.
//!
//! Regenerate the golden images after an intended change with `XX_DU_BLESS=1 cargo test -p
//! xx-du --test render`, and look at them before committing.
#![cfg(unix)]

use std::path::PathBuf;

use xx_du::treemap::{LayoutOptions, MapPalette, Rect, Style, layout, render};
use xx_du::{Class, ROOT, SizeMode, Tree, ncdu};

/// A fixed tree, from an ncdu export (no filesystem, so sizes and times never vary).
fn fixture() -> Tree {
    let file = |name: &str, size: u64, mtime: u64| {
        format!(r#"{{"name":"{name}","asize":{size},"dsize":{size},"mtime":{mtime}}}"#)
    };
    let dir = |name: &str, items: Vec<String>| {
        format!(
            r#"[{{"name":"{name}","asize":4096,"dsize":4096}},{}]"#,
            items.join(",")
        )
    };
    let mut small = Vec::new();
    for i in 0..40u64 {
        small.push(file(
            &format!("n{i}.txt"),
            2_000 + i * 900,
            1_500_000_000 + i * 1000,
        ));
    }
    let root = dir(
        "/data",
        vec![
            dir(
                "videos",
                vec![
                    file("film.mkv", 60_000_000, 1_700_000_000),
                    file("clip.mp4", 9_000_000, 1_600_000_000),
                ],
            ),
            dir(
                "music",
                vec![
                    file("a.flac", 14_000_000, 1_400_000_000),
                    file("b.flac", 11_000_000, 1_400_000_000),
                ],
            ),
            dir(
                "docs",
                vec![
                    file("report.pdf", 4_000_000, 1_650_000_000),
                    dir("notes", small),
                ],
            ),
            file("disk.iso", 22_000_000, 1_300_000_000),
            file("src.tar.zst", 6_000_000, 1_690_000_000),
        ],
    );
    let json = format!(r#"[1,2,{{"progname":"test"}},{root}]"#);
    ncdu::import(json.as_bytes()).expect("fixture parses")
}

fn golden(name: &str, w: u32, h: u32, bgra: &[u8]) {
    let rgba: Vec<u8> = bgra
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[b, g, r, a]| [*r, *g, *b, *a])
        .collect();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.png"));
    if std::env::var_os("XX_DU_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbaImage::from_raw(w, h, rgba)
            .unwrap()
            .save(&path)
            .unwrap();
        return;
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (bless with XX_DU_BLESS=1)", path.display()))
        .to_rgba8();
    assert_eq!((want.width(), want.height()), (w, h), "{name}: size");
    // A channel may differ by 2 (float rounding on another CPU); nothing more.
    let worst = want
        .as_raw()
        .iter()
        .zip(&rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 2,
        "{name}: differs from the golden image by up to {worst}"
    );
}

fn draw(tree: &Tree, w: u32, h: u32, style: &Style, scale: f64) -> Vec<u8> {
    let l = layout(
        tree,
        ROOT,
        Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
        SizeMode::Apparent,
        &LayoutOptions::default(),
    );
    let colours: Vec<_> = l
        .tiles
        .iter()
        .map(|t| style.palette.class(t.class))
        .collect();
    let (pw, ph) = (
        (f64::from(w) * scale) as usize,
        (f64::from(h) * scale) as usize,
    );
    render(&l, &colours, style, pw, ph, scale, 4)
}

#[test]
fn golden_images() {
    let tree = fixture();
    let dark = MapPalette::new(true, [0x0a, 0x0a, 0x0a]);
    let light = MapPalette::new(false, [0xd2, 0xd3, 0xd8]);
    for (name, style, w, h, scale) in [
        (
            "cushions-dark",
            Style {
                cushions: true,
                palette: dark,
            },
            320,
            200,
            1.0,
        ),
        (
            "cushions-dark-2x",
            Style {
                cushions: true,
                palette: dark,
            },
            160,
            100,
            2.0,
        ),
        (
            "flat-light",
            Style {
                cushions: false,
                palette: light,
            },
            320,
            200,
            1.0,
        ),
    ] {
        let img = draw(&tree, w, h, &style, scale);
        let (pw, ph) = ((f64::from(w) * scale) as u32, (f64::from(h) * scale) as u32);
        golden(name, pw, ph, &img);
    }
}

#[test]
fn bands_match_one_thread_and_headers_hold_their_children() {
    let tree = fixture();
    let style = Style {
        cushions: true,
        palette: MapPalette::new(true, [0x0a, 0x0a, 0x0a]),
    };
    let l = layout(
        &tree,
        ROOT,
        Rect::new(0.0, 0.0, 400.0, 300.0),
        SizeMode::Apparent,
        &LayoutOptions::default(),
    );
    let colours: Vec<_> = l
        .tiles
        .iter()
        .map(|t| style.palette.class(t.class))
        .collect();
    let one = render(&l, &colours, &style, 400, 300, 1.0, 1);
    for threads in [2, 7, 64] {
        assert!(
            one == render(&l, &colours, &style, 400, 300, 1.0, threads),
            "{threads} threads"
        );
    }
    // Folders big enough get a header; their children sit below it.
    let headers: Vec<_> = l
        .tiles
        .iter()
        .enumerate()
        .filter(|(_, t)| t.header)
        .collect();
    assert!(
        !headers.is_empty(),
        "the fixture's folders get headers at 400×300"
    );
    for (i, h) in headers {
        for t in l.tiles[i + 1..]
            .iter()
            .filter(|t| tree.parent(t.node) == Some(h.node))
        {
            assert!(
                t.rect.y >= h.rect.y + l.header_h,
                "a child above its folder's header"
            );
        }
    }
    // The root never gets one (the breadcrumb names it).
    assert!(!l.tiles[0].header);
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let lum = |c: [u8; 3]| {
        let ch = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.039_28 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// CIE76 ΔE between two sRGB colours.
fn delta_e(a: [u8; 3], b: [u8; 3]) -> f32 {
    let lab = |c: [u8; 3]| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
        let f = |t: f32| {
            if t > 0.008_856 {
                t.cbrt()
            } else {
                7.787 * t + 16.0 / 116.0
            }
        };
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.950_47;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.088_83;
        [
            116.0 * f(y) - 16.0,
            500.0 * (f(x) - f(y)),
            200.0 * (f(y) - f(z)),
        ]
    };
    let (p, q) = (lab(a), lab(b));
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
}

/// §5.3: every class colour and both ends of the age ramp are at least 3:1 against the map
/// backgrounds of their themes (WCAG's minimum for graphics), and the classes are told apart.
/// xx-ui checks the same against the backgrounds its themes actually resolve to.
#[test]
fn palettes_read_on_their_backgrounds_and_apart() {
    for (dark, backgrounds) in [
        (
            true,
            vec![[0x0a, 0x0a, 0x0a], [0, 0, 0], [0x17, 0x17, 0x17]],
        ),
        (
            false,
            vec![[0xff, 0xff, 0xff], [0xd2, 0xd3, 0xd8], [0xfa, 0xfa, 0xfa]],
        ),
    ] {
        for bg in backgrounds {
            let p = MapPalette::new(dark, bg);
            for c in Class::ALL {
                let r = contrast(p.class(c), bg);
                assert!(r >= 3.0, "{c:?} on {bg:02x?} (dark {dark}): {r:.2}:1");
            }
            for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let r = contrast(p.age(t), bg);
                assert!(r >= 3.0, "age {t} on {bg:02x?}: {r:.2}:1");
            }
        }
        let p = MapPalette::new(dark, [0, 0, 0]);
        for (i, a) in Class::ALL.iter().enumerate() {
            for b in &Class::ALL[i + 1..] {
                let d = delta_e(p.class(*a), p.class(*b));
                assert!(
                    d >= 12.0,
                    "{a:?} and {b:?} too alike (dark {dark}): ΔE {d:.1}"
                );
            }
        }
    }
}
