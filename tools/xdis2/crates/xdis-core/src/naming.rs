//! Output names. A template such as
//! `{title}.S{season:02}E{episode:02}.{episode_name}.{height}p.BluRay.AV1.Opus.{channels}-XDiS.mkv`
//! is filled from the source's scene-style name and from the spec.

use std::collections::BTreeMap;

/// The fields a template may name.
pub const FIELDS: &[&str] = &[
    "title",
    "season",
    "episode",
    "episode_name",
    "height",
    "channels",
    "stem",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Field { name: String, width: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template(Vec<Piece>);

impl Template {
    pub fn parse(text: &str) -> Result<Template, String> {
        let mut pieces = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            if open > 0 {
                pieces.push(Piece::Text(rest[..open].to_string()));
            }
            let close = rest[open..].find('}').ok_or("a { has no closing }")? + open;
            let inner = &rest[open + 1..close];
            let (name, width) = match inner.split_once(':') {
                None => (inner, 0),
                Some((name, fmt)) => {
                    let digits =
                        fmt.strip_prefix('0')
                            .filter(|d| !d.is_empty())
                            .ok_or_else(|| {
                                format!(
                                    "{{{inner}}}: the only format is zero padding, as {{{name}:02}}"
                                )
                            })?;
                    (
                        name,
                        digits
                            .parse::<usize>()
                            .map_err(|_| format!("{{{inner}}}: bad width"))?,
                    )
                }
            };
            if !FIELDS.contains(&name) {
                return Err(format!(
                    "unknown field {{{name}}}; the fields are {}",
                    FIELDS.join(", ")
                ));
            }
            pieces.push(Piece::Field {
                name: name.to_string(),
                width,
            });
            rest = &rest[close + 1..];
        }
        if rest.contains('}') {
            return Err("a } has no opening {".into());
        }
        if !rest.is_empty() {
            pieces.push(Piece::Text(rest.to_string()));
        }
        Ok(Template(pieces))
    }

    /// The name, or the first field that has no value.
    pub fn fill(&self, values: &BTreeMap<&str, String>) -> Result<String, String> {
        let mut out = String::new();
        for piece in &self.0 {
            match piece {
                Piece::Text(t) => out.push_str(t),
                Piece::Field { name, width } => {
                    let value = values.get(name.as_str()).ok_or_else(|| {
                        format!("the name template needs {{{name}}}, and the source name has none")
                    })?;
                    out.push_str(&format!("{value:0>width$}"));
                }
            }
        }
        Ok(out)
    }
}

/// What a scene-style name says: `The.Vietnam.War.2017.S01E05.This.Is.What.We.Do.1080i.BluRay…`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneName {
    pub title: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_name: Option<String>,
}

/// Tokens that end an episode name.
const STOP: &[&str] = &[
    "bluray", "blu-ray", "bdrip", "brrip", "remux", "web-dl", "webdl", "webrip", "web", "hdtv",
    "dvdrip", "dvd", "uhd", "hdr", "hdr10", "x264", "x265", "h264", "h265", "hevc", "avc",
    "proper", "repack", "internal",
];

fn season_episode(token: &str) -> Option<(u32, u32)> {
    let t = token.to_ascii_lowercase();
    let rest = t.strip_prefix('s')?;
    let (s, e) = rest.split_once('e')?;
    let ok = |x: &str| !x.is_empty() && x.len() <= 3 && x.bytes().all(|b| b.is_ascii_digit());
    (ok(s) && ok(e)).then(|| (s.parse().unwrap(), e.parse().unwrap()))
}

fn is_resolution(token: &str) -> bool {
    let t = token.to_ascii_lowercase();
    let Some(digits) = t.strip_suffix('p').or_else(|| t.strip_suffix('i')) else {
        return false;
    };
    (3..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

impl SceneName {
    pub fn parse(stem: &str) -> SceneName {
        let sep = if stem.contains('.') && !stem.contains(' ') {
            '.'
        } else {
            ' '
        };
        let tokens: Vec<&str> = stem.split(sep).filter(|t| !t.is_empty()).collect();
        let Some(at) = tokens.iter().position(|t| season_episode(t).is_some()) else {
            let end = tokens
                .iter()
                .position(|t| is_resolution(t) || STOP.contains(&t.to_ascii_lowercase().as_str()))
                .unwrap_or(tokens.len());
            return SceneName {
                title: (end > 0).then(|| tokens[..end].join(".")),
                ..SceneName::default()
            };
        };
        let (season, episode) = season_episode(tokens[at]).unwrap();
        let after = &tokens[at + 1..];
        let end = after
            .iter()
            .position(|t| is_resolution(t) || STOP.contains(&t.to_ascii_lowercase().as_str()))
            .unwrap_or(after.len());
        SceneName {
            title: (at > 0).then(|| tokens[..at].join(".")),
            season: Some(season),
            episode: Some(episode),
            episode_name: (end > 0).then(|| after[..end].join(".")),
        }
    }
}

/// A name that [`SceneName::parse`] reads back: `The.Show.S02E05.Its.Name`.
pub fn scene_stem(title: &str, season: u32, episode: u32, name: &str) -> String {
    let dotted = |text: &str| {
        let kept: String = text
            .chars()
            .map(|c| match c {
                '\'' | '’' | '"' | '“' | '”' | '?' | '!' | '*' | '<' | '>' | '|' => '\0',
                c if c.is_whitespace() || c.is_control() => ' ',
                '.' | ',' | ':' | ';' | '/' | '\\' | '…' => ' ',
                c => c,
            })
            .filter(|c| *c != '\0')
            .collect();
        kept.split_whitespace().collect::<Vec<_>>().join(".")
    };
    let number = format!("S{season:02}E{episode:02}");
    [dotted(title), number, dotted(name)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

/// The name that a title gives this file in place of its own: the longest end of its path counts,
/// as discs use the same names.
pub fn given<'a>(names: &'a BTreeMap<String, String>, source: &std::path::Path) -> Option<&'a str> {
    let ends = names.iter().filter(|(end, _)| source.ends_with(end));
    ends.max_by_key(|(end, _)| end.len())
        .map(|(_, name)| name.as_str())
}

/// `5.1` for six channels, as release names write them.
pub fn channels_label(channels: u32) -> String {
    match channels {
        1 => "1.0".into(),
        2 => "2.0".into(),
        3 => "2.1".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n}ch"),
    }
}

/// Whether `name` may be published as a file in the output folder.
pub fn check_output_name(name: &str) -> Result<(), String> {
    if name.starts_with('.')
        || !name.ends_with(".mkv")
        || name.len() <= 4
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(format!("{name:?} is not a visible .mkv file name"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEN_BURNS: &str = "{title}.S{season:02}E{episode:02}.{episode_name}.{height}p.BluRay.AV1.Opus.{channels}-XDiS.mkv";

    fn values(stem: &str, height: u32, channels: u32) -> BTreeMap<&'static str, String> {
        let n = SceneName::parse(stem);
        let mut v = BTreeMap::new();
        v.insert("stem", stem.to_string());
        v.insert("height", height.to_string());
        v.insert("channels", channels_label(channels));
        if let Some(t) = n.title {
            v.insert("title", t);
        }
        if let Some(s) = n.season {
            v.insert("season", s.to_string());
        }
        if let Some(e) = n.episode {
            v.insert("episode", e.to_string());
        }
        if let Some(e) = n.episode_name {
            v.insert("episode_name", e);
        }
        v
    }

    #[test]
    fn makes_the_names_legacy_published() {
        let t = Template::parse(KEN_BURNS).unwrap();
        let stem = "The.Vietnam.War.2017.S01E05.This.Is.What.We.Do.1080i.BluRay.REMUX.AVC.DTS-HD.MA.5.1-EPSiLON";
        assert_eq!(
            t.fill(&values(stem, 1080, 6)).unwrap(),
            "The.Vietnam.War.2017.S01E05.This.Is.What.We.Do.1080p.BluRay.AV1.Opus.5.1-XDiS.mkv"
        );
    }

    #[test]
    fn reads_space_separated_names_without_episodes() {
        let n = SceneName::parse("The World at War 1973 1080p Remux AVC FLAC 1.0");
        assert_eq!(n.title.as_deref(), Some("The.World.at.War.1973"));
        assert_eq!(n.episode, None);
        let t = Template::parse(KEN_BURNS).unwrap();
        let err = t
            .fill(&values("The World at War 1973 1080p", 1080, 1))
            .unwrap_err();
        assert!(err.contains("{season}"), "{err}");
    }

    #[test]
    fn scene_stems_read_back() {
        let stem = scene_stem("Mr. Robot", 2, 5, "eps2.3_logic-b0mb: what's/next?");
        assert_eq!(stem, "Mr.Robot.S02E05.eps2.3_logic-b0mb.whats.next");
        let scene = SceneName::parse(&stem);
        assert_eq!(scene.title.as_deref(), Some("Mr.Robot"));
        assert_eq!((scene.season, scene.episode), (Some(2), Some(5)));
        assert_eq!(
            scene.episode_name.as_deref(),
            Some("eps2.3_logic-b0mb.whats.next")
        );
        let names = [("t1.mkv", "one"), ("d2/t1.mkv", "two")];
        let names = names.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        assert_eq!(given(&names, "/r/d2/t1.mkv".as_ref()), Some("two"));
        assert_eq!(given(&names, "/r/d1/t1.mkv".as_ref()), Some("one"));
        assert_eq!(given(&names, "/r/d1/at1.mkv".as_ref()), None);
    }

    #[test]
    fn rejects_bad_templates_and_names() {
        assert!(
            Template::parse("{nope}.mkv")
                .unwrap_err()
                .contains("unknown field")
        );
        assert!(Template::parse("{season:x}.mkv").is_err());
        assert!(Template::parse("{title.mkv").is_err());
        assert!(check_output_name("a/b.mkv").is_err());
        assert!(check_output_name(".hidden.mkv").is_err());
        assert!(check_output_name("a.mp4").is_err());
        check_output_name("ok.mkv").unwrap();
    }
}
