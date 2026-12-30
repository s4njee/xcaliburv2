use std::path::Path;

use super::*;

fn paragraph(block: &Block) -> &Text {
    match &block.content {
        Content::Paragraph(text) | Content::Heading(_, text) => text,
        other => panic!("not text: {other:?}"),
    }
}

fn place(block: usize, cell: usize, byte: usize) -> Position {
    Position { block, cell, byte }
}

#[test]
fn styles_and_links_cover_their_text() {
    let doc =
        Document::parse("Some **bold _both_** and `a_b` in [a *link*](x.md) or https://a.b/c_d.");
    let text = paragraph(&doc.blocks[0]);
    assert_eq!(
        text.text,
        "Some bold both and a_b in a link or https://a.b/c_d."
    );
    let styled: Vec<_> = text
        .marks
        .iter()
        .map(|(range, mark)| (&text.text[range.clone()], *mark))
        .collect();
    assert_eq!(
        styled,
        [
            ("bold both", Mark::Bold),
            ("both", Mark::Italic),
            ("a_b", Mark::Code),
            ("link", Mark::Italic)
        ]
    );
    let links: Vec<_> = text
        .links
        .iter()
        .map(|(range, address)| (&text.text[range.clone()], address.as_str()))
        .collect();
    assert_eq!(
        links,
        [("a link", "x.md"), ("https://a.b/c_d", "https://a.b/c_d")]
    );
}

#[test]
fn nested_lists_keep_their_markers_and_containers() {
    let doc = Document::parse(
        "3. three\n   - nested\n     > quoted\n\n4. four\n\n   ```sh\n   ls\n   ```\n\n- [x] done\n- [ ] open\n-\n",
    );
    let shape: Vec<_> = doc
        .blocks
        .iter()
        .map(|block| {
            let markers: Vec<_> = block.markers.iter().map(|(_, m)| m.label()).collect();
            (block.containers.len(), markers.join(" "))
        })
        .collect();
    let expected = [
        (1, "3."),
        (2, "•"),
        (3, ""),
        (1, "4."),
        (1, ""),
        (1, "☑"),
        (1, "☐"),
        (1, "•"),
    ];
    assert_eq!(
        shape,
        expected.map(|(depth, marker)| (depth, marker.to_owned()))
    );
    // The item's code block is in the same item as its text.
    assert_eq!(doc.blocks[3].containers, doc.blocks[4].containers);
    assert_ne!(doc.blocks[0].containers, doc.blocks[3].containers);
    assert!(matches!(doc.blocks[7].content, Content::Empty));
}

#[test]
fn headings_have_names_that_links_can_use() {
    let doc = Document::parse(
        "# What's *new*?\n\n## Notes\n\n## Notes\n\n<a name=\"Old\"></a>\n\ntext[^1]\n\n[^1]: More.\n",
    );
    assert_eq!(doc.anchor("whats-new"), Some(0));
    assert_eq!(doc.anchor("notes-1"), Some(2));
    assert_eq!(doc.anchor("Old"), Some(3));
    assert_eq!(doc.anchor("missing"), None);
    let (_, footnote) = &paragraph(&doc.blocks[3]).links[0];
    assert_eq!(doc.anchor(&footnote[1..]), Some(4));
    let levels: Vec<_> = doc.headings.iter().map(|h| (h.level, h.block)).collect();
    assert_eq!(levels, [(1, 0), (2, 1), (2, 2)]);
}

#[test]
fn pictures_stand_between_the_text_around_them() {
    let doc = Document::parse(
        "See ![one](a.png) ![two](b%20c.png \"t\") after.\n\n[![badge](https://x/y.svg)](https://x)\n\n# T ![logo](l.png)",
    );
    assert_eq!(paragraph(&doc.blocks[0]).text, "See");
    let Content::Pictures(pictures) = &doc.blocks[1].content else {
        panic!()
    };
    assert_eq!(
        pictures.iter().map(|p| &p.alt[..]).collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert_eq!(paragraph(&doc.blocks[2]).text, "after.");
    let Content::Pictures(badge) = &doc.blocks[3].content else {
        panic!()
    };
    assert_eq!(badge[0].link.as_deref(), Some("https://x"));
    assert_eq!(paragraph(&doc.blocks[4]).text, "T logo");
}

#[test]
fn html_is_read_for_its_text_and_pictures_only() {
    let doc = Document::parse(
        "<h1 align=\"center\">\n  <img src='logo.png' width=\"120\"><br>\n  My &amp; app\n</h1>\n<p>One <b>two</b><br/>three</p>\n<script>alert('<p>no</p>')</script>\n\n<!-- hidden\n\nstill hidden -->\n\n<details><summary>More</summary>\n\nInside **here** <kbd>Ctrl</kbd> a < b\n\n</details>\n",
    );
    let texts: Vec<_> = doc
        .blocks
        .iter()
        .flat_map(Block::texts)
        .map(|text| text.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "Picture\nMy & app",
            "One two\nthree",
            "More",
            "Inside here Ctrl a < b"
        ]
    );
    assert!(matches!(doc.blocks[0].content, Content::Heading(1, _)));
    let centered =
        Document::parse("<div align=\"center\">\n\n# Title\n\n<p>a</p>\n\nb\n\n</div>\n\nc");
    let centered: Vec<_> = centered
        .blocks
        .iter()
        .map(|block| block.is_centered)
        .collect();
    assert_eq!(centered, [true, true, true, false]);
}

#[test]
fn odd_html_does_not_stop_the_reader() {
    for source in [
        "<",
        "</",
        "<a",
        "<a href=",
        "<a href='x",
        "<a =>x",
        "<é>",
        "<b é=é/ =>x",
        "<!",
        "&;&#x110000;&#;",
        "<script>x",
    ] {
        html::pieces(source);
        Document::parse(source);
        Document::parse(&format!("<div>\n{source}\n</div>\n{source}"));
    }
}

#[test]
fn long_blocks_are_cut_into_parts_without_losing_text() {
    let code: Vec<String> = (0..250).map(|n| format!("line {n}")).collect();
    let rows: String = (0..90).map(|n| format!("| {n} | b |\n")).collect();
    let words = "**wörd** ".repeat(6000);
    let doc = Document::parse(&format!(
        "```rust\n{}\n```\n\n| A | B |\n|--:|---|\n{rows}\n{words}\n",
        code.join("\n")
    ));
    let count = |test: fn(&Content) -> bool| doc.blocks.iter().filter(|b| test(&b.content)).count();
    assert_eq!(count(|c| matches!(c, Content::Code { .. })), 3);
    assert_eq!(count(|c| matches!(c, Content::Table { .. })), 3);
    let paragraphs: Vec<_> = doc.blocks[6..].iter().map(paragraph).collect();
    assert!(paragraphs.len() > 1);
    for text in &paragraphs {
        for (range, _) in &text.marks {
            assert_eq!(&text.text[range.clone()], "wörd");
        }
    }
    assert_eq!(
        paragraphs.iter().map(|t| t.marks.len()).sum::<usize>(),
        6000
    );
    let copied = doc.copy(place(0, 0, 0), doc.end());
    assert!(copied.starts_with(&code.join("\n")));
    assert!(copied.contains("\n\nA\tB\n0\tb\n1\tb\n"));
}

#[test]
fn copy_and_find_use_the_same_positions() {
    let doc = Document::parse("# Títle\n\n- one\n  - two\n\nİstanbul STRASSE\nstrasse");
    assert_eq!(
        doc.copy(place(0, 0, 0), doc.end()),
        "Títle\n\n• one\n  • two\n\nİstanbul STRASSE strasse"
    );
    assert_eq!(doc.copy(place(1, 0, 1), place(2, 0, 2)), "ne\n  • tw");
    let found = doc.find("strasse", 10);
    assert_eq!(found.len(), 2);
    for (at, length) in found {
        let text = &doc.blocks[at.block].text(at.cell).unwrap().text;
        assert!(text[at.byte..at.byte + length].eq_ignore_ascii_case("strasse"));
    }
    assert_eq!(doc.find("tÍ", 10), [(place(0, 0, 0), 3)]);
    assert_eq!(doc.find("", 10), []);
    assert_eq!(doc.find("s", 2).len(), 2);
}

#[test]
fn text_encodings_and_front_matter() {
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("# Hé\r\n".encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(Document::from_bytes(&utf16).headings[0].text, "Hé");
    let doc = Document::from_bytes(b"\xef\xbb\xbf---\r\ntitle: x\r\n---\r\n\r\nbad \xff byte");
    let Content::Code { language, text, .. } = &doc.blocks[0].content else {
        panic!()
    };
    assert_eq!(
        (language.as_str(), text.text.as_str()),
        ("yaml", "title: x")
    );
    assert_eq!(paragraph(&doc.blocks[1]).text, "bad \u{fffd} byte");
    assert!(Document::from_bytes(b"").blocks.is_empty());
}

#[test]
fn addresses_stay_near_the_document() {
    let folder = Path::new("/home/me/docs");
    let file =
        |path: &str, anchor: Option<&str>| Target::File(path.into(), anchor.map(str::to_owned));
    assert_eq!(
        target(folder, "a%20b.md#Top"),
        file("/home/me/docs/a b.md", Some("Top"))
    );
    assert_eq!(
        target(folder, "../img/x.png?raw=1"),
        file("/home/me/img/x.png", None)
    );
    assert_eq!(target(folder, "#here"), Target::Anchor("here".into()));
    assert_eq!(
        target(folder, "https://a.b"),
        Target::Web("https://a.b".into())
    );
    for address in [
        "/etc/passwd",
        "//host/x",
        "../../../net/x",
        "file:///etc/passwd",
        "javascript:x",
        "data:x",
        "",
        "a%00b",
    ] {
        assert_eq!(target(folder, address), Target::Unsupported, "{address}");
    }
    assert_eq!(picture_file(folder, "https://a.b/c.png"), None);
}
