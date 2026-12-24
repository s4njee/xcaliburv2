//! `xc list -0` and `--format`: lines for scripts (SCR-2).

use std::io::{self, Write};
use std::str::FromStr;
use xc_core::browse::{EntryInfo, EntryKind, Method};

/// What `--format` can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Path,
    Kind,
    Size,
    Packed,
    Mode,
    Modified,
    Mtime,
    Crc32,
    Method,
    User,
    Group,
    Uid,
    Gid,
    Link,
    Comment,
}

const FIELDS: [(&str, Field); 15] = [
    ("path", Field::Path),
    ("kind", Field::Kind),
    ("size", Field::Size),
    ("packed", Field::Packed),
    ("mode", Field::Mode),
    ("modified", Field::Modified),
    ("mtime", Field::Mtime),
    ("crc32", Field::Crc32),
    ("method", Field::Method),
    ("user", Field::User),
    ("group", Field::Group),
    ("uid", Field::Uid),
    ("gid", Field::Gid),
    ("link", Field::Link),
    ("comment", Field::Comment),
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Field(Field),
}

/// A `--format` such as `{path}\t{size}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template(Vec<Part>);

impl FromStr for Template {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut plain = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => plain.push(match chars.next() {
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some('0') => '\0',
                    Some('\\') => '\\',
                    Some(other) => return Err(format!("\\{other} is not \\t, \\n, \\0 or \\\\")),
                    None => return Err("a \\ at the end; write \\\\ for one".into()),
                }),
                '{' | '}' if chars.peek() == Some(&c) => {
                    chars.next();
                    plain.push(c);
                }
                '}' => return Err("a } without its {; write }} for one".into()),
                '{' => {
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) => name.push(c),
                            None => return Err("a { without its }; write {{ for one".into()),
                        }
                    }
                    let Some((_, field)) = FIELDS.iter().find(|(known, _)| *known == name) else {
                        let known: Vec<_> = FIELDS.iter().map(|(name, _)| *name).collect();
                        return Err(format!("{{{name}}} is not one of {}", known.join(", ")));
                    };
                    if !plain.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut plain)));
                    }
                    parts.push(Part::Field(*field));
                }
                c => plain.push(c),
            }
        }
        if !plain.is_empty() {
            parts.push(Part::Text(plain));
        }
        if !parts.iter().any(|part| matches!(part, Part::Field(_))) {
            return Err("name at least one field, such as {path}".into());
        }
        Ok(Self(parts))
    }
}

impl Template {
    /// The names alone.
    pub fn names() -> Self {
        Self(vec![Part::Field(Field::Path)])
    }

    /// Write one entry. `raw_name` is its name as the archive has it. After it comes a NUL byte, or
    /// else a line break, and then control characters in names and comments are escaped, so that
    /// each entry is one line. What the archive does not say is left empty.
    pub fn write(
        &self,
        out: &mut dyn Write,
        entry: &EntryInfo,
        raw_name: &[u8],
        null: bool,
    ) -> io::Result<()> {
        for part in &self.0 {
            let field = match part {
                Part::Text(text) => {
                    out.write_all(text.as_bytes())?;
                    continue;
                }
                Part::Field(field) => field,
            };
            let text = |out: &mut dyn Write, bytes: &[u8]| {
                if null {
                    out.write_all(bytes)
                } else {
                    let text = crate::listing::safe(&String::from_utf8_lossy(bytes));
                    out.write_all(text.as_bytes())
                }
            };
            let optional = |out: &mut dyn Write, value: Option<&str>| {
                text(out, value.unwrap_or_default().as_bytes())
            };
            let number = |out: &mut dyn Write, value: Option<u64>| match value {
                Some(value) => write!(out, "{value}"),
                None => Ok(()),
            };
            match field {
                Field::Path => {
                    text(out, raw_name)?;
                    if entry.kind == EntryKind::Directory && !raw_name.ends_with(b"/") {
                        out.write_all(b"/")?;
                    }
                }
                Field::Kind => out.write_all(kind(entry.kind).as_bytes())?,
                Field::Size => write!(out, "{}", entry.size)?,
                Field::Packed => number(out, entry.packed_size)?,
                Field::Mode => {
                    if let Some(mode) = entry.mode {
                        write!(out, "{mode:04o}")?;
                    }
                }
                Field::Modified => {
                    if let Some(time) = entry.modified
                        && let Some(date) = crate::listing::date(time, true)
                    {
                        write!(out, "{date}")?;
                    }
                }
                Field::Mtime => {
                    if let Some(time) = entry.modified {
                        write!(out, "{}", time.seconds)?;
                    }
                }
                Field::Crc32 => {
                    if let Some(crc) = entry.crc32 {
                        write!(out, "{crc:08x}")?;
                    }
                }
                Field::Method => match entry.method {
                    Some(Method::Other { id }) => write!(out, "{id}")?,
                    Some(method) => out.write_all(method_name(method).as_bytes())?,
                    None => {}
                },
                Field::User => optional(out, entry.user.as_deref())?,
                Field::Group => optional(out, entry.group.as_deref())?,
                Field::Uid => number(out, entry.uid.map(u64::from))?,
                Field::Gid => number(out, entry.gid.map(u64::from))?,
                Field::Link => optional(out, entry.link_target.as_deref())?,
                Field::Comment => optional(out, entry.comment.as_deref())?,
            }
        }
        out.write_all(if null { b"\0" } else { b"\n" })
    }
}

fn kind(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Directory => "directory",
        EntryKind::Symlink => "symlink",
        EntryKind::Hardlink => "hardlink",
        _ => "other",
    }
}

fn method_name(method: Method) -> &'static str {
    match method {
        Method::Stored => "stored",
        Method::Deflate => "deflate",
        Method::Deflate64 => "deflate64",
        Method::Bzip2 => "bzip2",
        Method::Lzma => "lzma",
        Method::Ppmd => "ppmd",
        Method::Xz => "xz",
        Method::Zstd => "zstd",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_is_read_and_its_mistakes_are_named() {
        let template: Template = r"{{{path}}}\t{size}\\".parse().unwrap();
        assert_eq!(
            template.0,
            [
                Part::Text("{".into()),
                Part::Field(Field::Path),
                Part::Text("}\t".into()),
                Part::Field(Field::Size),
                Part::Text("\\".into()),
            ]
        );
        for (text, message) in [
            ("{name}", "{name} is not one of path, kind"),
            ("{path", "a { without its }"),
            ("path}", "a } without its {"),
            (r"{path}\x", r"\x is not"),
            (r"{path}\", r"a \ at the end"),
            ("path", "at least one field"),
        ] {
            let error = text.parse::<Template>().unwrap_err();
            assert!(error.contains(message), "{text}: {error}");
        }
    }
}
