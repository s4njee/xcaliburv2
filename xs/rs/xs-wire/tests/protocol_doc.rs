//! `xs/docs/protocol.md` names every frame, bit and record there is, with its number (Q-13).

use std::collections::BTreeMap;

const DOC: &str = include_str!("../../../docs/protocol.md");
const CODE: &str = include_str!("../src/consts.rs");

/// The constants of one module of `consts.rs`: bits by their place, the rest by value.
fn constants(module: &str) -> BTreeMap<u64, String> {
    let start = format!("pub mod {module} {{\n");
    let body = CODE.split_once(&start).unwrap_or_else(|| panic!("no module {module}")).1.split_once("\n}").unwrap().0;
    let mut found = BTreeMap::new();
    for line in body.lines() {
        let Some(rest) = line.trim().strip_prefix("pub const ") else { continue };
        let (name, value) = rest.split_once(':').unwrap();
        let value = value.split_once("= ").unwrap().1.trim_end_matches(';');
        // `1` is the first bit of a word (a `u64`), and a value elsewhere.
        let number = match value.strip_prefix("1 << ") {
            Some(bit) => bit.parse().unwrap(),
            None if rest.contains(": u64") => value.parse::<u64>().unwrap().trailing_zeros().into(),
            None => value.parse().unwrap(),
        };
        assert_eq!(found.insert(number, name.to_string()), None, "{module}: {number} is used twice");
    }
    assert!(!found.is_empty(), "{module}");
    found
}

/// The first two columns of the table under a heading, or after a line that starts so.
fn table(after: &str) -> BTreeMap<u64, String> {
    let rest = DOC.split_once(after).unwrap_or_else(|| panic!("no {after:?}")).1;
    let mut found = BTreeMap::new();
    for line in rest.lines().skip_while(|line| !line.starts_with('|')).take_while(|line| line.starts_with('|')).skip(2) {
        let mut cells = line.trim_matches('|').split('|').map(str::trim);
        let number = cells.next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(found.insert(number, cells.next().unwrap().to_string()), None, "{line}");
    }
    found
}

#[test]
fn the_tables_are_the_constants() {
    for (heading, module) in [
        ("\n### Frame types\n", "frame_type"),
        ("\n### Features\n", "feature"),
        ("\n### Extended features\n", "extended"),
        ("\n### DIR flags\n", "dir_flag"),
        ("\n### MSG kinds\n", "msg_kind"),
        ("\n**DATA:**", "record"),
    ] {
        assert_eq!(table(heading), constants(module), "{module}: xs/docs/protocol.md and consts.rs differ");
    }
}

#[test]
fn the_options_of_hello_are_listed_in_order() {
    let list = |mark: &str| -> Vec<&str> {
        let text = DOC.split_once(mark).unwrap().1.split_once("<!-- end -->").unwrap().0;
        text.split(", ").map(|name| name.trim_matches('`')).collect()
    };
    assert_eq!(list("<!-- flags -->"), xs_wire::BOOL_OPTIONS);
    assert_eq!(list("<!-- ints -->"), xs_wire::INT_OPTIONS);
}
