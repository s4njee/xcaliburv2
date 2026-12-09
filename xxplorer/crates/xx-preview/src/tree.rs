//! JSON, YAML and TOML as one kind of tree, in file order, for a collapsible view. Nodes are kept
//! in pre-order in one `Vec`, so a node's subtree is the range `i..end` and hiding a closed
//! folder is a jump. YAML is read as parser events, so an alias is shown as an alias and never
//! expanded (no "billion laughs").

use std::collections::HashSet;
use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};

/// Nodes kept; past this the tree is cut short and says so.
pub const MAX_NODES: usize = 200_000;
/// Characters kept of a string value.
const VALUE_CHARS: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Json,
    Yaml,
    Toml,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Yaml => "YAML",
            Format::Toml => "TOML",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Map,
    List,
    String,
    Number,
    Bool,
    Null,
    /// A TOML date or a YAML alias.
    Other,
}

impl NodeKind {
    pub fn is_container(self) -> bool {
        matches!(self, NodeKind::Map | NodeKind::List)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The key in a map, or the index in a list (`0`, `1`, …). Empty for the root.
    pub key: String,
    pub kind: NodeKind,
    /// A scalar's text (one line); empty for containers.
    pub value: String,
    pub depth: u16,
    /// The parent's index (`u32::MAX` for the root).
    pub parent: u32,
    /// Children (containers).
    pub children: u32,
    /// One past the last node of its subtree.
    pub end: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    /// Pre-order; node 0 is the document's root value.
    pub nodes: Vec<Node>,
    /// The file has more than [`MAX_NODES`] values.
    pub truncated: bool,
}

impl Tree {
    /// The rows to show: the root's children and below, skipping what's inside a container
    /// not in `open`.
    pub fn visible(&self, open: &HashSet<u32>) -> Vec<u32> {
        let mut out = Vec::new();
        let mut i = 1u32;
        while (i as usize) < self.nodes.len() {
            let n = &self.nodes[i as usize];
            out.push(i);
            i = if n.kind.is_container() && !open.contains(&i) {
                n.end
            } else {
                i + 1
            };
        }
        out
    }

    /// The root's kind and size, e.g. "Object with 4 keys".
    pub fn summary(&self) -> String {
        match self.nodes.first() {
            Some(n) if n.kind == NodeKind::Map => plural(n.children, "key", "keys"),
            Some(n) if n.kind == NodeKind::List => plural(n.children, "item", "items"),
            Some(n) => n.value.clone(),
            None => String::new(),
        }
    }
}

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[derive(Default)]
struct Builder {
    tree: Tree,
    open: Vec<usize>,
}

impl Builder {
    fn full(&mut self) -> bool {
        if self.tree.nodes.len() >= MAX_NODES {
            self.tree.truncated = true;
            true
        } else {
            false
        }
    }

    fn push(&mut self, key: String, kind: NodeKind, value: String) -> Option<usize> {
        if self.full() {
            return None;
        }
        if let Some(&parent) = self.open.last() {
            self.tree.nodes[parent].children += 1;
        }
        let i = self.tree.nodes.len();
        self.tree.nodes.push(Node {
            key,
            kind,
            value,
            parent: self.open.last().map_or(u32::MAX, |&p| p as u32),
            depth: self.open.len() as u16,
            children: 0,
            end: i as u32 + 1,
        });
        Some(i)
    }

    fn leaf(&mut self, key: String, kind: NodeKind, value: &str) {
        let mut v: String = value
            .chars()
            .take(VALUE_CHARS)
            .map(|c| match c {
                '\n' => '↵',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        if value.chars().nth(VALUE_CHARS).is_some() {
            v.push('…');
        }
        self.push(key, kind, v);
    }

    /// Open a container; `false` if the tree is full (its contents are skipped by callers).
    fn begin(&mut self, key: String, kind: NodeKind) -> bool {
        match self.push(key, kind, String::new()) {
            Some(i) => {
                self.open.push(i);
                true
            }
            None => false,
        }
    }

    fn end(&mut self) {
        if let Some(i) = self.open.pop() {
            self.tree.nodes[i].end = self.tree.nodes.len() as u32;
        }
    }
}

/// Parse `text` as `format`. The error is the parser's, for the preview to show.
pub fn parse(text: &str, format: Format) -> Result<Tree, String> {
    let mut b = Builder::default();
    match format {
        Format::Json => {
            let mut de = serde_json::Deserializer::from_str(text);
            Into {
                b: &mut b,
                key: String::new(),
            }
            .deserialize(&mut de)
            .map_err(|e| e.to_string())?;
            de.end().map_err(|e| e.to_string())?;
        }
        Format::Toml => {
            let doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
                e.to_string().lines().next().unwrap_or_default().to_owned()
            })?;
            toml_table(&mut b, String::new(), doc.as_table());
        }
        Format::Yaml => yaml(&mut b, text)?,
    }
    while !b.open.is_empty() {
        b.end();
    }
    Ok(b.tree)
}

// --- JSON: a serde visitor that writes straight into the builder, keeping key order.

struct Into<'a> {
    b: &'a mut Builder,
    key: String,
}

impl<'de> DeserializeSeed<'de> for Into<'_> {
    type Value = ();
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Into<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::Bool, &v.to_string());
        Ok(())
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::Number, &v.to_string());
        Ok(())
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::Number, &v.to_string());
        Ok(())
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::Number, &v.to_string());
        Ok(())
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::String, v);
        Ok(())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        self.b.leaf(self.key, NodeKind::Null, "null");
        Ok(())
    }
    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        self.visit_unit()
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let Into { b, key } = self;
        let keep = b.begin(key, NodeKind::List);
        let mut i = 0usize;
        loop {
            let more = if keep {
                seq.next_element_seed(Into {
                    b: &mut *b,
                    key: i.to_string(),
                })?
            } else {
                seq.next_element::<de::IgnoredAny>()?.map(|_| ())
            };
            if more.is_none() {
                break;
            }
            i += 1;
        }
        if keep {
            b.end();
        }
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Into { b, key } = self;
        let keep = b.begin(key, NodeKind::Map);
        while let Some(k) = map.next_key::<String>()? {
            if keep {
                map.next_value_seed(Into { b: &mut *b, key: k })?;
            } else {
                map.next_value::<de::IgnoredAny>()?;
            }
        }
        if keep {
            b.end();
        }
        Ok(())
    }
}

// --- TOML

fn toml_table(b: &mut Builder, key: String, t: &toml_edit::Table) {
    if !b.begin(key, NodeKind::Map) {
        return;
    }
    for (k, item) in t.iter() {
        toml_item(b, k.to_owned(), item);
    }
    b.end();
}

fn toml_item(b: &mut Builder, key: String, item: &toml_edit::Item) {
    use toml_edit::Item;
    match item {
        Item::None => {}
        Item::Value(v) => toml_value(b, key, v),
        Item::Table(t) => toml_table(b, key, t),
        Item::ArrayOfTables(a) => {
            if b.begin(key, NodeKind::List) {
                for (i, t) in a.iter().enumerate() {
                    toml_table(b, i.to_string(), t);
                }
                b.end();
            }
        }
    }
}

fn toml_value(b: &mut Builder, key: String, v: &toml_edit::Value) {
    use toml_edit::Value;
    match v {
        Value::String(s) => b.leaf(key, NodeKind::String, s.value()),
        Value::Integer(i) => b.leaf(key, NodeKind::Number, &i.value().to_string()),
        Value::Float(f) => b.leaf(key, NodeKind::Number, &f.value().to_string()),
        Value::Boolean(x) => b.leaf(key, NodeKind::Bool, &x.value().to_string()),
        Value::Datetime(d) => b.leaf(key, NodeKind::Other, &d.value().to_string()),
        Value::Array(a) => {
            if b.begin(key, NodeKind::List) {
                for (i, v) in a.iter().enumerate() {
                    toml_value(b, i.to_string(), v);
                }
                b.end();
            }
        }
        Value::InlineTable(t) => {
            if b.begin(key, NodeKind::Map) {
                for (k, v) in t.iter() {
                    toml_value(b, k.to_owned(), v);
                }
                b.end();
            }
        }
    }
}

// --- YAML, from parser events.

enum Frame {
    List(usize),
    /// A mapping, and the key read for the next value.
    Map(Option<String>),
    /// A container the tree had no room for: its events are skipped.
    Skipped,
}

struct Yaml<'a> {
    b: &'a mut Builder,
    frames: Vec<Frame>,
    /// Documents in the stream (counted in a first pass).
    documents: usize,
    error: Option<String>,
}

impl Yaml<'_> {
    /// The key for the next value, or `None` if this event is a mapping's key (stored).
    fn key_for(&mut self, scalar: Option<&str>) -> Option<String> {
        match self.frames.last_mut() {
            None => Some(String::new()),
            Some(Frame::Skipped) => None,
            Some(Frame::List(i)) => {
                *i += 1;
                Some((*i - 1).to_string())
            }
            Some(Frame::Map(pending)) => match pending.take() {
                Some(k) => Some(k),
                None => {
                    match scalar {
                        Some(s) => *pending = Some(s.to_owned()),
                        None => {
                            self.error
                                .get_or_insert_with(|| "Mappings used as keys aren't shown".into());
                        }
                    }
                    None
                }
            },
        }
    }

    fn open(&mut self, kind: NodeKind) {
        if matches!(self.frames.last(), Some(Frame::Skipped)) {
            self.frames.push(Frame::Skipped);
            return;
        }
        let Some(key) = self.key_for(None) else {
            self.frames.push(Frame::Skipped);
            return;
        };
        if !self.b.begin(key, kind) {
            self.frames.push(Frame::Skipped);
            return;
        }
        self.frames.push(match kind {
            NodeKind::List => Frame::List(0),
            _ => Frame::Map(None),
        });
    }

    fn close(&mut self) {
        if let Some(f) = self.frames.pop()
            && !matches!(f, Frame::Skipped)
        {
            self.b.end();
        }
    }
}

impl yaml_rust2::parser::EventReceiver for Yaml<'_> {
    fn on_event(&mut self, ev: yaml_rust2::parser::Event) {
        use yaml_rust2::parser::Event;
        use yaml_rust2::scanner::TScalarStyle;
        match ev {
            Event::DocumentStart => {
                if self.documents > 1 && self.frames.is_empty() {
                    self.b.begin(String::new(), NodeKind::List);
                    self.frames.push(Frame::List(0));
                }
            }
            Event::Scalar(text, style, _, _) => {
                if let Some(key) = self.key_for(Some(&text)) {
                    let kind = if style != TScalarStyle::Plain {
                        NodeKind::String
                    } else {
                        plain_kind(&text)
                    };
                    self.b.leaf(key, kind, &text);
                }
            }
            Event::Alias(_) => {
                if let Some(key) = self.key_for(None) {
                    self.b.leaf(key, NodeKind::Other, "(alias)");
                }
            }
            Event::SequenceStart(..) => self.open(NodeKind::List),
            Event::MappingStart(..) => self.open(NodeKind::Map),
            Event::SequenceEnd | Event::MappingEnd => self.close(),
            Event::StreamEnd => {
                while !self.frames.is_empty() {
                    self.close();
                }
            }
            _ => {}
        }
    }
}

/// A plain YAML scalar's kind, by the core schema.
fn plain_kind(s: &str) -> NodeKind {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => NodeKind::Null,
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => NodeKind::Bool,
        ".inf" | "-.inf" | "+.inf" | ".nan" | ".NaN" => NodeKind::Number,
        s if s.parse::<f64>().is_ok() && !s.starts_with('.') => NodeKind::Number,
        s if s.starts_with("0x") && i64::from_str_radix(&s[2..], 16).is_ok() => NodeKind::Number,
        s if s.starts_with("0o") && i64::from_str_radix(&s[2..], 8).is_ok() => NodeKind::Number,
        _ => NodeKind::String,
    }
}

fn yaml(b: &mut Builder, text: &str) -> Result<(), String> {
    struct Count(usize);
    impl yaml_rust2::parser::EventReceiver for Count {
        fn on_event(&mut self, ev: yaml_rust2::parser::Event) {
            if ev == yaml_rust2::parser::Event::DocumentStart {
                self.0 += 1;
            }
        }
    }
    let mut count = Count(0);
    yaml_rust2::parser::Parser::new_from_str(text)
        .load(&mut count, true)
        .map_err(|e| e.to_string())?;
    let mut y = Yaml {
        b,
        frames: Vec::new(),
        documents: count.0,
        error: None,
    };
    yaml_rust2::parser::Parser::new_from_str(text)
        .load(&mut y, true)
        .map_err(|e| e.to_string())?;
    if let Some(e) = y.error {
        return Err(e);
    }
    if y.b.tree.nodes.is_empty() {
        y.b.leaf(String::new(), NodeKind::Null, "null");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (depth, key, kind, value) of every node below the root.
    fn rows(t: &Tree) -> Vec<(u16, &str, NodeKind, &str)> {
        t.nodes[1..]
            .iter()
            .map(|n| (n.depth, n.key.as_str(), n.kind, n.value.as_str()))
            .collect()
    }

    #[test]
    fn json_keeps_order_and_kinds() {
        let t = parse(
            r#"{"z": 1, "a": [true, null, "x\ny"], "m": {"k": 2.5}, "e": {}}"#,
            Format::Json,
        )
        .unwrap();
        use NodeKind::*;
        assert_eq!(
            rows(&t),
            [
                (1, "z", Number, "1"),
                (1, "a", List, ""),
                (2, "0", Bool, "true"),
                (2, "1", Null, "null"),
                (2, "2", String, "x↵y"),
                (1, "m", Map, ""),
                (2, "k", Number, "2.5"),
                (1, "e", Map, ""),
            ]
        );
        assert_eq!(t.summary(), "4 keys");
        assert_eq!(t.nodes[2].children, 3);
        assert_eq!(t.nodes[3].parent, 2);
        assert_eq!(t.nodes[1].parent, 0);
        assert_eq!(t.nodes[0].parent, u32::MAX);
        assert_eq!(t.nodes[2].end, 6);
        // Folded: only the top level; opening "a" shows its items.
        assert_eq!(t.visible(&HashSet::new()), [1, 2, 6, 8]);
        assert_eq!(t.visible(&HashSet::from([2])), [1, 2, 3, 4, 5, 6, 8]);
        assert!(parse("{\"a\": }", Format::Json).is_err());
        assert!(parse("[1] [2]", Format::Json).is_err(), "trailing data");
        assert_eq!(parse("7", Format::Json).unwrap().summary(), "7");
    }

    #[test]
    fn toml_tables_arrays_and_dates() {
        let t = parse(
            "title = \"x\"\nwhen = 1979-05-27\n[server]\nports = [80, 443]\n[[bin]]\nname = \"a\"\n[[bin]]\nname = \"b\"\n",
            Format::Toml,
        )
        .unwrap();
        use NodeKind::*;
        assert_eq!(
            rows(&t),
            [
                (1, "title", String, "x"),
                (1, "when", Other, "1979-05-27"),
                (1, "server", Map, ""),
                (2, "ports", List, ""),
                (3, "0", Number, "80"),
                (3, "1", Number, "443"),
                (1, "bin", List, ""),
                (2, "0", Map, ""),
                (3, "name", String, "a"),
                (2, "1", Map, ""),
                (3, "name", String, "b"),
            ]
        );
        assert!(parse("a = ", Format::Toml).is_err());
    }

    #[test]
    fn yaml_documents_scalars_and_aliases() {
        let t = parse(
            "base: &b {x: 1}\nlist:\n  - 'quoted'\n  - 3\n  - ~\n  - yes\nref: *b\n",
            Format::Yaml,
        )
        .unwrap();
        use NodeKind::*;
        assert_eq!(
            rows(&t),
            [
                (1, "base", Map, ""),
                (2, "x", Number, "1"),
                (1, "list", List, ""),
                (2, "0", String, "quoted"),
                (2, "1", Number, "3"),
                (2, "2", Null, "~"),
                (2, "3", String, "yes"),
                (1, "ref", Other, "(alias)"),
            ]
        );
        // Several documents: a list of them.
        let t = parse("a: 1\n---\nb: 2\n", Format::Yaml).unwrap();
        assert_eq!(t.nodes[0].kind, List);
        assert_eq!(t.summary(), "2 items");
        assert!(parse("a: [1, 2", Format::Yaml).is_err());
        assert!(parse("? [a, b]\n: 1\n", Format::Yaml).is_err());
        assert_eq!(parse("", Format::Yaml).unwrap().nodes.len(), 1);
    }

    /// Aliases aren't expanded, so a "billion laughs" file stays small.
    #[test]
    fn yaml_aliases_are_not_expanded() {
        let mut s = String::from("a: &a [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 1..12 {
            s.push_str(&format!(
                "l{i}: &l{i} [*{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}, *{p}]\n",
                p = if i == 1 {
                    "a".to_owned()
                } else {
                    format!("l{}", i - 1)
                }
            ));
        }
        let t = parse(&s, Format::Yaml).unwrap();
        assert!(t.nodes.len() < 200);
    }

    /// Past the node limit the tree is cut, stays well formed, and says so.
    #[test]
    fn large_files_are_cut_short() {
        let big = format!(
            "[{}]",
            (0..MAX_NODES + 10)
                .map(|i| format!("[{i}]"))
                .collect::<Vec<_>>()
                .join(",")
        );
        let t = parse(&big, Format::Json).unwrap();
        assert!(t.truncated);
        assert_eq!(t.nodes.len(), MAX_NODES);
        assert_eq!(t.nodes[0].end as usize, MAX_NODES);
        for (i, n) in t.nodes.iter().enumerate() {
            assert!(n.end as usize > i && n.end as usize <= MAX_NODES);
        }
    }
}
