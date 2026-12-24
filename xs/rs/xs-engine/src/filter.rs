//! rsync filter rules as `src/filter.cpp` implements them.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// How a rule's pattern is matched, as `add_rule` classifies it in filter.cpp (rsync's
/// `rule_matches` dispatch): against the last component, or against the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Kind {
    /// No wildcard and no slash: the last component equals the pattern.
    #[default]
    NameLit,
    /// Any other pattern with no slash and no `**`: the last component matches it.
    NameWild,
    /// A slash and no wildcard, anchored: the whole path equals it.
    PathLit,
    /// A slash and no wildcard, unanchored: the path ends with it, at a component boundary.
    PathLitTail,
    /// A line of a `.gitignore` (`Rule::parts`).
    Git,
    /// A slash or `**` with wildcards: `wildmatch` against the path, from `where_`.
    PathWild,
}

#[derive(Clone, Debug)]
struct Rule {
    text: Vec<u8>,
    pat: Vec<u8>,
    kind: Kind,
    /// PathWild: a leading `**/` may match no directory at all, so the path gets a '/' prefix.
    lead_slash: bool,
    /// PathWild: a trailing `***` also matches the directory itself, so it gets a '/' suffix.
    trail_slash: bool,
    /// PathWild: 0 matches at the start, -1 also after every '/', n>0 the last n components.
    where_: i32,
    include: bool,
    negate: bool,
    dir_only: bool,
    sides: u8,
    prefix: u8,
    modifiers: Vec<u8>,
    /// Git: the pattern's components, or one, which any name can match.
    parts: Vec<Vec<u8>>,
    merged: Option<Box<FilterList>>,
    merge: bool,
    cvs: bool,
    /// The `/` modifier, or a rule from a merge file above the transfer (`: /.rsync-filter`):
    /// matched against the path from the filesystem's root.
    absolute: bool,
    /// Where a leading slash anchors a rule of a per-directory merge file: that directory,
    /// in the transfer, or from the filesystem's root for an `absolute` rule.
    anchor: Vec<u8>,
    /// One of `-C`'s own, or the name of the per-directory file it is from, for the messages.
    global_cvs: bool,
    file: Vec<u8>,
    /// A merge rule whose name starts with a slash: the directories above have been read.
    scanned: bool,
}

impl Rule {
    /// The pattern as rsync names it, with the slash of a directory-only one.
    fn pattern(&self) -> Vec<u8> {
        let mut pattern = Vec::new();
        if self.text.starts_with(b"/") {
            pattern.push(b'/');
            pattern.extend_from_slice(&self.anchor);
            if !self.anchor.is_empty() {
                pattern.push(b'/');
            }
        }
        pattern.extend_from_slice(&self.pat);
        if self.dir_only {
            pattern.push(b'/');
        }
        if self.global_cvs {
            pattern.extend_from_slice(b" [global CVS]");
        } else if !self.file.is_empty() {
            pattern.extend_from_slice(&[b" [per-dir ", &self.file[..], b"]"].concat());
        }
        pattern
    }
}

#[derive(Clone, Default, Debug)]
pub struct FilterList {
    rules: Vec<Rule>,
    pub from0: bool,
    /// `-vv` on the client's side: say what the sender leaves out, and why.
    pub say: bool,
    /// The directory whose entries are asked about, from the filesystem's root and without
    /// its first slash, for the absolute rules.
    here: Vec<u8>,
    /// Where a `merge FILE` inside a merge file is looked for.
    dir: std::path::PathBuf,
    file_dir: std::path::PathBuf,
    /// The names of the per-directory files asked for so far.
    merging: Vec<Vec<u8>>,
    /// A `!` rule was met: what a merge file's list had from the directories above goes too.
    cleared: bool,
}

/// `dir` from the filesystem's root, without its first slash or any `.` and `..`.
fn absolute(dir: &Path) -> Vec<u8> {
    let whole = if dir.is_absolute() { dir.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(dir) };
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in whole.as_os_str().as_bytes().split(|&byte| byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join(&b'/')
}

fn last_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&byte| byte == b'/').next().unwrap_or(path)
}

fn below(dir: &[u8], name: &[u8]) -> Vec<u8> {
    if dir.is_empty() {
        name.to_vec()
    } else {
        [dir, b"/", name].concat()
    }
}

/// `dowild`'s results: besides a match or not, the text ran out (no later start can match),
/// or a single `*` hit a '/' (only an enclosing `**` can recover).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wild {
    False,
    True,
    AbortAll,
    AbortToStarStar,
}

/// ASCII-only, locale-independent `[:class:]` membership; None for an unknown class.
fn posix_class(name: &[u8], c: u8) -> Option<bool> {
    let (lower, upper, digit) = (c.is_ascii_lowercase(), c.is_ascii_uppercase(), c.is_ascii_digit());
    let graph = c > 32 && c < 127;
    Some(match name {
        b"alnum" => lower || upper || digit,
        b"alpha" => lower || upper,
        b"blank" => c == b' ' || c == b'\t',
        b"cntrl" => c < 32 || c == 127,
        b"digit" => digit,
        b"graph" => graph,
        b"lower" => lower,
        b"print" => graph || c == b' ',
        b"punct" => graph && !(lower || upper || digit),
        b"space" => c == b' ' || (b'\t'..=b'\r').contains(&c),
        b"upper" => upper,
        b"xdigit" => c.is_ascii_hexdigit(),
        _ => return None,
    })
}

/// A port of rsync's lib/wildmatch.c `dowild` (by way of filter.cpp), with its abort codes.
fn dowild(p: &[u8], t: &[u8]) -> Wild {
    let at = |i: usize| p.get(i).copied().unwrap_or(0);
    let (mut pi, mut ti) = (0usize, 0usize);
    while pi < p.len() {
        let mut pc = p[pi];
        if ti == t.len() && pc != b'*' {
            return Wild::AbortAll;
        }
        let tc = t.get(ti).copied().unwrap_or(0);
        match pc {
            b'\\' => {
                pi += 1;
                if pi == p.len() {
                    return Wild::False;
                }
                if tc != p[pi] {
                    return Wild::False;
                }
            }
            b'?' => {
                if tc == b'/' {
                    return Wild::False;
                }
            }
            b'*' => {
                pi += 1;
                let mut starstar = false;
                if at(pi) == b'*' {
                    while at(pi) == b'*' {
                        pi += 1;
                    }
                    starstar = true;
                }
                if pi == p.len() {
                    return if starstar || !t[ti..].contains(&b'/') { Wild::True } else { Wild::False };
                }
                while ti < t.len() {
                    let m = dowild(&p[pi..], &t[ti..]);
                    if m != Wild::False {
                        if !starstar || m != Wild::AbortToStarStar {
                            return m;
                        }
                    } else if !starstar && t[ti] == b'/' {
                        return Wild::AbortToStarStar;
                    }
                    ti += 1;
                }
                return Wild::AbortAll;
            }
            b'[' => {
                pi += 1;
                pc = at(pi);
                let negated = pc == b'!' || pc == b'^';
                if negated {
                    pi += 1;
                    pc = at(pi);
                }
                let mut prev = 0u8;
                let mut matched = false;
                // A ']' right after the opening bracket is a literal member.
                loop {
                    if pc == 0 {
                        return Wild::AbortAll;
                    }
                    if pc == b'\\' {
                        pi += 1;
                        pc = at(pi);
                        if pc == 0 {
                            return Wild::AbortAll;
                        }
                        if tc == pc {
                            matched = true;
                        }
                    } else if pc == b'-' && prev != 0 && at(pi + 1) != 0 && at(pi + 1) != b']' {
                        pi += 1;
                        pc = p[pi];
                        if pc == b'\\' {
                            pi += 1;
                            pc = at(pi);
                            if pc == 0 {
                                return Wild::AbortAll;
                            }
                        }
                        if tc <= pc && tc >= prev {
                            matched = true;
                        }
                        pc = 0; // a range end cannot start another range
                    } else if pc == b'[' && at(pi + 1) == b':' {
                        let start = pi + 2;
                        let mut close = start;
                        while close < p.len() && p[close] != b']' {
                            close += 1;
                        }
                        if close == p.len() {
                            return Wild::AbortAll;
                        }
                        if close < start + 1 || p[close - 1] != b':' {
                            // No ":]": the '[' is an ordinary member.
                            if tc == b'[' {
                                matched = true;
                            }
                        } else {
                            match posix_class(&p[start..close - 1], tc) {
                                None => return Wild::AbortAll,
                                Some(true) => matched = true,
                                Some(false) => {}
                            }
                            pi = close;
                            pc = 0;
                        }
                    } else if tc == pc {
                        matched = true;
                    }
                    prev = pc;
                    pi += 1;
                    pc = at(pi);
                    if pc == b']' {
                        break;
                    }
                }
                if matched == negated || tc == b'/' {
                    return Wild::False;
                }
            }
            _ => {
                if tc != pc {
                    return Wild::False;
                }
            }
        }
        pi += 1;
        ti += 1;
    }
    if ti == t.len() {
        Wild::True
    } else {
        Wild::False
    }
}

/// `wildmatch` with filter.cpp's `where`: n > 0 matches the last n path components (none
/// when there are fewer), n < 0 also retries after every '/', 0 matches at the start only.
/// Whether `pat` matches all of `name`, as rsync's wildmatch.
pub(crate) fn name_matches(pat: &[u8], name: &[u8]) -> bool {
    wildmatch(pat, name, 0)
}

fn wildmatch(pat: &[u8], text: &[u8], mut where_: i32) -> bool {
    let mut t = text;
    if where_ > 0 {
        let mut start = t.len();
        while start > 0 {
            if t[start - 1] == b'/' {
                where_ -= 1;
                if where_ == 0 {
                    break;
                }
            }
            start -= 1;
        }
        if start == 0 && where_ != 1 {
            return false;
        }
        t = &t[start..];
        where_ = 0;
    }
    let mut m = dowild(pat, t);
    if where_ < 0 {
        while m == Wild::False || m == Wild::AbortToStarStar {
            let Some(slash) = t.iter().position(|&c| c == b'/') else { return false };
            t = &t[slash + 1..];
            m = dowild(pat, t);
        }
    }
    m == Wild::True
}

/// Whether `path` (or, for an xattr rule, a name) is matched by `rule`'s pattern, ignoring
/// `dir_only` and negation.
fn rule_matches(rule: &Rule, path: &[u8], is_dir: bool) -> bool {
    let base = path.iter().rposition(|&c| c == b'/').map_or(path, |at| &path[at + 1..]);
    let pat = &rule.pat[..];
    let path = match &rule.anchor[..] {
        b"" => path,
        anchor => match path.strip_prefix(anchor).and_then(|rest| rest.strip_prefix(b"/")) {
            Some(rest) => rest,
            None => return false,
        },
    };
    match rule.kind {
        Kind::Git if !rule.lead_slash => dowild(pat, base) == Wild::True,
        Kind::Git => git_path_matches(&rule.parts, &path.split(|&byte| byte == b'/').collect::<Vec<_>>()),
        Kind::NameLit => base == pat,
        Kind::NameWild => wildmatch(pat, base, 0),
        Kind::PathLit => path == pat,
        Kind::PathLitTail => path.ends_with(pat) && (path.len() == pat.len() || path[path.len() - pat.len() - 1] == b'/'),
        Kind::PathWild => {
            let trail = rule.trail_slash && is_dir;
            if rule.lead_slash || trail {
                let mut framed = Vec::with_capacity(path.len() + 2);
                if rule.lead_slash {
                    framed.push(b'/');
                }
                framed.extend_from_slice(path);
                if trail {
                    framed.push(b'/');
                }
                wildmatch(pat, &framed, rule.where_)
            } else {
                wildmatch(pat, path, rule.where_)
            }
        }
    }
}

/// Whether a `.gitignore` pattern matches a path, component by component: `**` stands for any
/// number of folders, or at the end for everything inside.
fn git_path_matches(pattern: &[Vec<u8>], path: &[&[u8]]) -> bool {
    match pattern {
        [] => path.is_empty(),
        [last] if last == b"**" => !path.is_empty(),
        [first, rest @ ..] if first == b"**" => (0..path.len()).any(|at| git_path_matches(rest, &path[at..])),
        [first, rest @ ..] => {
            path.first().is_some_and(|name| dowild(first, name) == Wild::True) && git_path_matches(rest, &path[1..])
        }
    }
}

/// filter.cpp's `kWords`: rule names that stand for their one-character prefix.
const RULE_WORDS: [(&[u8], u8); 9] = [
    (b"clear", b'!'),
    (b"dir-merge", b':'),
    (b"exclude", b'-'),
    (b"hide", b'H'),
    (b"include", b'+'),
    (b"merge", b'.'),
    (b"protect", b'P'),
    (b"risk", b'R'),
    (b"show", b'S'),
];

impl FilterList {
    pub fn empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn needs_extended(&self) -> bool {
        self.rules.iter().any(|r| r.merge || r.cvs || r.sides != 0 || r.modifiers.iter().any(|m| matches!(m, b'/' | b'p' | b'x')))
    }

    pub fn has_merges(&self) -> bool {
        self.rules.iter().any(|r| r.merge)
    }

    /// The file names of the per-directory merge rules (`--filter='dir-merge .rsync-filter'`):
    /// a change to one of them changes what its directory's whole tree lists.
    pub fn merge_names(&self) -> Vec<Vec<u8>> {
        self.rules
            .iter()
            .filter(|rule| rule.merge)
            .map(|rule| match rule.text.iter().rposition(|&b| b == b'/') {
                Some(at) => rule.text[at + 1..].to_vec(),
                None => rule.text.clone(),
            })
            .collect()
    }

    /// A per-directory `.cvsignore` merge (`:C`).
    pub fn has_cvs_merge(&self) -> bool {
        self.rules.iter().any(|r| r.merge && r.modifiers.contains(&b'C'))
    }

    pub fn has_cvs(&self) -> bool {
        self.rules.iter().any(|r| r.cvs)
    }

    /// rsync's `XFLG_OLD_PREFIXES` parsing, for --include, --exclude and their -from files:
    /// a leading "- " or "+ " picks the type, and "!" clears the list.
    pub fn add_old_style(&mut self, whole: &[u8], include: bool) -> Result<(), String> {
        if whole.is_empty() {
            return Ok(());
        }
        let (pat, include) = if let Some(rest) = whole.strip_prefix(b"- ") {
            (rest, false)
        } else if let Some(rest) = whole.strip_prefix(b"+ ") {
            (rest, true)
        } else if whole == b"!" {
            self.clear();
            return Ok(());
        } else {
            (whole, include)
        };
        if pat.is_empty() {
            return Err(format!("unexpected end of filter rule: {}", String::from_utf8_lossy(whole)));
        }
        self.add_rule(pat, include, false);
        Ok(())
    }

    pub(crate) fn read_patterns(&mut self, content: &[u8], include: bool, from0: bool) -> Result<(), String> {
        for line in content.split(|&byte| if from0 { byte == 0 } else { matches!(byte, b'\r' | b'\n') }) {
            let line = line.split(|&byte| byte == 0).next().unwrap_or_default();
            if line.first().is_some_and(|byte| !matches!(byte, b'#' | b';')) {
                self.add_old_style(line, include)?;
            }
        }
        Ok(())
    }

    pub fn add_filter(&mut self, rule: &[u8]) -> Result<(), String> {
        if rule.is_empty() {
            return Ok(());
        }
        let fail = |what: &str| Err(format!("{what}: {}", String::from_utf8_lossy(rule)));
        let at = |i: usize| rule.get(i).copied().unwrap_or(0);
        let mut ch = rule[0];
        let mut i = usize::from(at(1) == b',');
        if ch.is_ascii_lowercase() {
            ch = 0;
            if let Some((word, short)) = RULE_WORDS.iter().find(|(word, _)| rule.starts_with(word)) {
                let next = at(word.len());
                if next == b',' {
                    (i, ch) = (word.len(), *short);
                } else if next == 0 || next == b'_' || next == b' ' || (b'\t'..=b'\r').contains(&next) {
                    (i, ch) = (word.len() - 1, *short);
                }
            }
        }
        if !matches!(ch, b'+' | b'-' | b'!' | b'H' | b'S' | b'P' | b'R' | b'.' | b':') {
            return fail("unknown filter rule");
        }
        let merge = ch == b'.' || ch == b':';
        let mut sides = if matches!(ch, b'H' | b'S') {
            1
        } else if matches!(ch, b'P' | b'R') {
            2
        } else {
            0
        };
        let mut negate = false;
        let mut modifiers = Vec::new();
        if ch != b'!' {
            loop {
                i += 1;
                let m = at(i);
                if m == 0 || m == b' ' || m == b'_' {
                    break;
                }
                // What rsync's parse_rule_tok allows after each kind of rule.
                // `:g .gitignore` is xs's own (`--gitignore`).
                let allowed: &[u8] = match ch {
                    b':' if m == b'g' => b"g",
                    b'.' | b':' => b"-+Cenw/rspx",
                    b'+' | b'-' => b"/!Crspx",
                    _ => b"/!px",
                };
                let whole_lines = |mods: &[u8]| mods.iter().any(|m| matches!(m, b'-' | b'+' | b'C'));
                if !allowed.contains(&m) || matches!(m, b'-' | b'+' | b'C') && whole_lines(&modifiers) {
                    return fail("invalid modifier in filter rule");
                }
                negate |= m == b'!';
                sides |= if m == b's' {
                    1
                } else if m == b'r' {
                    2
                } else {
                    0
                };
                modifiers.push(m);
            }
        }
        let pat = rule.get(i.saturating_add(1).min(rule.len())..).unwrap_or_default();
        if ch == b'!' {
            if !pat.is_empty() {
                return fail("'!' rule has trailing characters");
            }
            self.clear();
            return Ok(());
        }
        let cvs = modifiers.contains(&b'C');
        if pat.is_empty() && !cvs {
            return fail("unexpected end of filter rule");
        }
        if merge && modifiers.contains(&b'e') {
            // The merge file itself stays out of the transfer.
            modifiers.retain(|&m| m != b'e');
            let name = pat.rsplit(|&byte| byte == b'/').next().unwrap_or(pat);
            self.add_rule(if pat.is_empty() { b".cvsignore" } else { name }, false, false);
        }
        let mut rule = self.base_rule(pat, ch, matches!(ch, b'+' | b'S' | b'R'), negate, sides, &modifiers);
        if cvs && !merge {
            rule.cvs = true;
            rule.merged = Some(Box::new(self.cvs_list(&rule)));
        } else if merge {
            // `merge FILE`: its rules, read now, stand in its place (`-` is stdin). A
            // missing file is rsync's "error in file IO".
            if ch == b'.' {
                // A bare name is looked for where the run's names start, one with a slash beside
                // the file that names it.
                let dir = if pat.contains(&b'/') { &self.file_dir } else { &self.dir };
                let name = dir.join(std::ffi::OsStr::from_bytes(pat)).to_string_lossy().into_owned();
                let content = if pat == b"-" {
                    let mut input = Vec::new();
                    std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut input).map(|_| input)
                } else {
                    fs::read(&name)
                };
                let content = content.map_err(|error| {
                    format!("{}exclude file {name}: {}", crate::cli::OPEN_FAILED, crate::errors::describe(&error))
                })?;
                let no_prefix = rule.modifiers.iter().any(|m| matches!(m, b'+' | b'-' | b'C'));
                self.load_merge(&content, &rule, no_prefix);
                return Ok(());
            }
            rule.merge = true;
            rule.text = if pat.is_empty() { b".cvsignore".to_vec() } else { pat.to_vec() };
            // As rsync, a file asked for again, here or in a file that is itself merged, is not
            // read twice.
            let name = last_name(&rule.text).to_vec();
            if self.merging.contains(&name) {
                return Ok(());
            }
            self.merging.push(name);
        } else {
            let include = rule.include;
            self.add_rule(pat, include, negate);
            let added = self.rules.last_mut().expect("just added");
            added.prefix = rule.prefix;
            added.absolute = rule.modifiers.contains(&b'/');
            added.modifiers = rule.modifiers;
            added.sides = rule.sides;
            return Ok(());
        }
        self.rules.push(rule);
        Ok(())
    }

    fn base_rule(&self, pat: &[u8], prefix: u8, include: bool, negate: bool, sides: u8, modifiers: &[u8]) -> Rule {
        Rule {
            text: pat.to_vec(),
            pat: pat.to_vec(),
            kind: Kind::default(),
            lead_slash: false,
            trail_slash: false,
            where_: 0,
            include,
            negate,
            dir_only: false,
            sides,
            prefix,
            modifiers: modifiers.to_vec(),
            parts: Vec::new(),
            merged: None,
            merge: false,
            cvs: false,
            absolute: false,
            anchor: Vec::new(),
            scanned: false,
            global_cvs: false,
            file: Vec::new(),
        }
    }

    /// A merge file with a rule that cannot be followed. rsync stops there; here the run fails
    /// too, and nothing the file could have been about is sent or deleted.
    fn refuse(&mut self, error: &str) {
        crate::errors::report(if error.starts_with(crate::cli::OPEN_FAILED) { 11 } else { 1 }, error);
        self.clear();
        self.add_rule(b"*", false, false);
    }

    fn clear(&mut self) {
        for rule in self.rules.iter().filter(|rule| rule.merge) {
            self.merging.retain(|name| name != last_name(&rule.text));
        }
        self.rules.clear();
        self.cleared = true;
    }

    /// filter.cpp's `add_rule` (rsync's `add_rule` classification in exclude.c).
    fn add_rule(&mut self, pat: &[u8], include: bool, negate: bool) {
        let mut rule =
            self.base_rule(pat, if include { b'+' } else { b'-' }, include, negate, 0, if negate { b"!" } else { b"" });
        let mut pat = pat;
        // Exactly one trailing slash is stripped.
        if pat.len() > 1 && pat.ends_with(b"/") {
            pat = &pat[..pat.len() - 1];
            rule.dir_only = true;
        }
        // A leading '/' counts as a slash: "/foo" is a path pattern, anchored.
        let slashes = pat.iter().filter(|&&c| c == b'/').count();
        let wild = pat.iter().any(|c| b"*[?".contains(c));
        let starstar = pat.windows(2).position(|pair| pair == b"**");
        let anchored = pat.first() == Some(&b'/');
        if anchored {
            pat = &pat[1..];
        }
        rule.kind = if slashes == 0 && starstar.is_none() {
            if wild {
                Kind::NameWild
            } else {
                Kind::NameLit
            }
        } else if !wild {
            if anchored {
                Kind::PathLit
            } else {
                Kind::PathLitTail
            }
        } else {
            rule.lead_slash = starstar == Some(0);
            rule.trail_slash = starstar.is_some() && pat.ends_with(b"***");
            rule.where_ = if anchored {
                0
            } else if starstar.is_none() {
                slashes as i32 + 1
            } else if starstar != Some(0) {
                -1
            } else {
                0
            };
            Kind::PathWild
        };
        rule.pat = pat.to_vec();
        self.rules.push(rule);
    }

    pub fn to_strings(&self) -> Vec<Vec<u8>> {
        self.rules
            .iter()
            .map(|r| {
                let mut s = vec![r.prefix];
                s.extend_from_slice(&r.modifiers);
                s.push(b' ');
                s.extend_from_slice(&r.text);
                s
            })
            .collect()
    }

    pub fn excluded(&self, path: &[u8], is_dir: bool) -> bool {
        self.decide(path, is_dir).is_some_and(|(include, _)| !include)
    }

    /// `excluded`, for a sender's names: with `-vv` it says so, in rsync's words.
    pub fn hides(&self, path: &[u8], is_dir: bool) -> bool {
        let Some((_, rule)) = self.decide(path, is_dir).filter(|(include, _)| !include) else { return false };
        if self.say {
            let mut line = format!("[sender] hiding {} ", if is_dir { "directory" } else { "file" }).into_bytes();
            line.extend(crate::output::escape_name(path, false));
            line.extend(b" because of pattern ");
            line.extend(crate::output::escape_name(&rule.pattern(), false));
            crate::output::info(&String::from_utf8_lossy(&line));
        }
        true
    }

    pub fn has_xattr_filters(&self) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.modifiers.contains(&b'x') || rule.merged.as_ref().is_some_and(|merged| merged.has_xattr_filters()))
    }

    /// `FilterList::xattr_excluded`: only rules carrying the `x` modifier take part.
    pub fn xattr_excluded(&self, name: &[u8], receiver: bool, delete_excluded: bool) -> bool {
        if name.is_empty() {
            return false;
        }
        for rule in &self.rules {
            if rule.merge || rule.cvs {
                if let Some(merged) = &rule.merged {
                    if merged.xattr_excluded(name, receiver, delete_excluded) {
                        return true;
                    }
                }
                continue;
            }
            if !rule.modifiers.contains(&b'x') {
                continue;
            }
            let sides = if rule.sides != 0 {
                rule.sides
            } else if delete_excluded {
                1
            } else {
                3
            };
            if sides & if receiver { 2 } else { 1 } == 0 {
                continue;
            }
            let matched = !rule.dir_only && rule_matches(rule, name, false);
            if matched != rule.negate {
                return !rule.include;
            }
        }
        false
    }

    /// Whether the receiver must keep `path` rather than delete it (`protected_from_deletion`):
    /// excludes apply on its side too, unless `--delete-excluded` makes them the sender's
    /// alone; `P`/`R` rules apply there only; and while a directory is being emptied, a
    /// perishable (`p`) rule does not hold.
    pub fn protected(&self, path: &[u8], is_dir: bool, delete_excluded: bool, deleting_directory: bool) -> bool {
        self.decide_on(path, is_dir, true, delete_excluded, deleting_directory).is_some_and(|(include, _)| !include)
    }

    fn decide(&self, path: &[u8], is_dir: bool) -> Option<(bool, &Rule)> {
        self.decide_on(path, is_dir, false, false, false)
    }

    fn decide_on(
        &self,
        path: &[u8],
        is_dir: bool,
        receiver: bool,
        delete_excluded: bool,
        deleting_directory: bool,
    ) -> Option<(bool, &Rule)> {
        self.decide_at(&self.here, path, is_dir, receiver, delete_excluded, deleting_directory)
    }

    /// The first rule that matches `path` on one side, as `FilterList::match` in filter.cpp:
    /// Some(include), or None when no rule does.
    #[allow(clippy::too_many_arguments)]
    fn decide_at(
        &self,
        here: &[u8],
        path: &[u8],
        is_dir: bool,
        receiver: bool,
        delete_excluded: bool,
        deleting_directory: bool,
    ) -> Option<(bool, &Rule)> {
        if path.is_empty() {
            return None;
        }
        let side = if receiver { 2 } else { 1 };
        for r in &self.rules {
            let perishable = r.modifiers.contains(&b'p');
            if r.cvs {
                if !(receiver && deleting_directory && perishable) {
                    if let Some(result) = r
                        .merged
                        .as_ref()
                        .and_then(|merged| merged.decide_at(here, path, is_dir, receiver, delete_excluded, deleting_directory))
                    {
                        return Some(result);
                    }
                }
                continue;
            }
            if receiver && deleting_directory && perishable {
                continue;
            }
            let sides = if r.sides != 0 {
                r.sides
            } else if delete_excluded && !r.merge {
                1
            } else {
                3
            };
            if sides & side == 0 {
                continue;
            }
            if r.merge {
                if let Some(result) = r
                    .merged
                    .as_ref()
                    .and_then(|merged| merged.decide_at(here, path, is_dir, receiver, delete_excluded, deleting_directory))
                {
                    // A `!` line takes back what a .gitignore said, not what other rules say.
                    if !(result.0 && r.modifiers.contains(&b'g')) {
                        return Some(result);
                    }
                }
                continue;
            }
            if r.modifiers.contains(&b'x') {
                continue;
            }
            // A directory-only rule matches no file, so a negated one matches every file.
            let matched = (is_dir || !r.dir_only)
                && if r.absolute {
                    let name = path.rsplit(|&byte| byte == b'/').next().unwrap_or(path);
                    rule_matches(r, &below(here, name), is_dir)
                } else {
                    rule_matches(r, path, is_dir)
                };
            if matched != r.negate {
                return Some((r.include, r));
            }
        }
        None
    }

    /// `-C`'s own rules on a client that pulls: they keep files from --delete-excluded there, as
    /// rsync's do (and only there).
    pub fn keep_cvs_ignored(&mut self) {
        // The last, which is the option's.
        if let Some(rule) = self.rules.iter_mut().rev().find(|rule| rule.cvs) {
            if let Some(merged) = &mut rule.merged {
                merged.rules.iter_mut().for_each(|rule| rule.sides = 3);
            }
        }
    }

    /// Whether what these rules say depends on the directory they are asked in.
    pub fn is_local(&self) -> bool {
        self.rules.iter().any(|rule| rule.merge || rule.absolute)
    }

    /// The same rules asked about the entries of `physical`, reading no merge file there.
    pub fn at(&self, physical: &Path) -> FilterList {
        let mut result = self.clone();
        if result.rules.iter().any(|rule| rule.absolute) {
            result.here = absolute(physical);
        }
        result
    }

    /// The rules inside `physical`, which is `rel` in the transfer, from those of the
    /// directory above it: its own merge files come first, then what they inherit.
    pub fn in_directory(&self, physical: &Path, rel: &[u8], receiver: bool) -> FilterList {
        let mut result = self.clone();
        if !self.is_local() {
            return result;
        }
        result.here = absolute(physical);
        // rsync works in the directory the transfer's names start from.
        let depth = if rel.is_empty() { 0 } else { rel.split(|&byte| byte == b'/').count() };
        let working = physical.ancestors().nth(depth).unwrap_or(Path::new("")).to_path_buf();
        let context = FilterList {
            from0: self.from0,
            dir: working,
            merging: self.merging.iter().cloned().chain(self.merge_names()).collect(),
            ..FilterList::default()
        };
        for rule in &mut result.rules {
            if !rule.merge || (rule.sides != 0 && rule.sides & if receiver { 2 } else { 1 } == 0) {
                continue;
            }
            let inherits = !rule.modifiers.iter().any(|m| matches!(m, b'n' | b'C'));
            let mut inherited = rule.merged.take().map(|merged| *merged).unwrap_or_default();
            // `dir-merge /.rsync-filter` (what -F adds) names the file in each directory, and
            // in those above the transfer, from the one before the last slash down.
            let name = match rule.text.iter().rposition(|&byte| byte == b'/').filter(|_| rule.text.starts_with(b"/")) {
                Some(slash) => {
                    let name = rule.text[slash + 1..].to_vec();
                    if !std::mem::replace(&mut rule.scanned, true) && inherits {
                        let mut above = absolute(Path::new(std::ffi::OsStr::from_bytes(&rule.text[..slash + 1])));
                        let mut rest = match above.len() {
                            0 => &result.here[..],
                            len => match result.here.strip_prefix(&above[..]) {
                                Some(rest) if rest.first() == Some(&b'/') => &result.here[len + 1..],
                                _ => b"",
                            },
                        };
                        while !rest.is_empty() {
                            let file =
                                Path::new("/").join(std::ffi::OsStr::from_bytes(&above)).join(std::ffi::OsStr::from_bytes(&name));
                            inherited = context.merge_file(rule, &file, inherited, &above, true);
                            let end = rest.iter().position(|&byte| byte == b'/').unwrap_or(rest.len());
                            above = below(&above, &rest[..end]);
                            rest = rest.get(end + 1..).unwrap_or_default();
                        }
                    }
                    name
                }
                None => rule.text.clone(),
            };
            let file = physical.join(std::ffi::OsStr::from_bytes(&name));
            let inherited = if inherits { inherited } else { FilterList::default() };
            let local = context.merge_file(rule, &file, inherited, rel, false);
            rule.merged = Some(Box::new(local.in_directory(physical, rel, receiver)));
        }
        result
    }

    /// The rules of merge file `file` (none when it cannot be read), then `inherited`.
    fn merge_file(&self, rule: &Rule, file: &Path, inherited: FilterList, anchor: &[u8], above: bool) -> FilterList {
        let mut local = self.clone();
        local.file_dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        local.merging.extend(inherited.rules.iter().filter(|rule| rule.merge).map(|rule| last_name(&rule.text).to_vec()));
        let content = fs::read(file);
        if let (true, Ok(content)) = (rule.modifiers.contains(&b'g'), &content) {
            local.load_gitignore(content, anchor);
        } else if let Ok(content) = content {
            let no_prefix = rule.modifiers.iter().any(|m| matches!(m, b'+' | b'-' | b'C'));
            local.load_merge(&content, rule, no_prefix);
            let name = file.file_name().map(|name| name.as_bytes().to_vec()).unwrap_or_default();
            for rule in local.rules.iter_mut().filter(|rule| !rule.merge && !rule.cvs) {
                rule.file.clone_from(&name);
                let anchored = rule.text.starts_with(b"/");
                // One with the `/` modifier counts from the filesystem's root as it is.
                if anchored && !rule.absolute {
                    rule.absolute = above;
                    rule.anchor = anchor.to_vec();
                }
            }
        }
        if !local.cleared {
            local.rules.extend(inherited.rules);
        }
        local
    }

    /// What a `-C` rule excludes (`load_cvs`): rsync's built-in list, which `--delete` may
    /// remove when it empties a directory, then `~/.cvsignore` and `$CVSIGNORE`.
    fn cvs_list(&self, marker: &Rule) -> FilterList {
        const BUILT_IN: &[u8] = b"RCS SCCS CVS CVS.adm RCSLOG cvslog.* tags TAGS .make.state .nse_depinfo *~ #* .#* ,* _$* \
            *$ *.old *.bak *.BAK *.orig *.rej .del-* *.a *.olb *.o *.obj *.so *.exe *.Z *.elc *.ln core .svn/ .git/ .hg/ .bzr/";
        let mut list = FilterList { from0: self.from0, ..Default::default() };
        let mut defaults = marker.clone();
        defaults.modifiers.push(b'C');
        list.load_merge(BUILT_IN, &defaults, true);
        for rule in &mut list.rules {
            rule.modifiers.push(b'p');
        }
        list.rules.iter_mut().for_each(|rule| rule.global_cvs = true);
        if let Some(home) = std::env::var_os("HOME") {
            if let Ok(content) = fs::read(Path::new(&home).join(".cvsignore")) {
                list.load_merge(&content, &defaults, true);
            }
        }
        if let Some(value) = std::env::var_os("CVSIGNORE") {
            list.load_merge(value.as_bytes(), &defaults, true);
        }
        list
    }

    /// `--gitignore`: each directory's `.gitignore`.
    pub fn add_gitignore(&mut self) {
        let mut rule = self.base_rule(b".gitignore", b':', false, false, 0, b"g");
        rule.merge = true;
        self.rules.push(rule);
    }

    pub fn has_gitignore(&self) -> bool {
        self.rules.iter().any(|rule| rule.merge && rule.modifiers.contains(&b'g'))
    }

    /// The lines of the `.gitignore` in the directory `rel`, as git reads them. In git the last
    /// that matches counts, here the first.
    fn load_gitignore(&mut self, content: &[u8], rel: &[u8]) {
        let content = content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(content);
        for line in content.split(|&byte| byte == b'\n') {
            let mut line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.starts_with(b"#") {
                continue;
            }
            while let Some(shorter) = line.strip_suffix(b" ") {
                if shorter.iter().rev().take_while(|&&byte| byte == b'\\').count() % 2 == 1 {
                    break;
                }
                line = shorter;
            }
            let (pattern, include) = line.strip_prefix(b"!").map_or((line, false), |rest| (rest, true));
            let (pattern, dir_only) = pattern.strip_suffix(b"/").map_or((pattern, false), |rest| (rest, true));
            if pattern.is_empty() {
                continue;
            }
            let mut rule = self.base_rule(line, if include { b'+' } else { b'-' }, include, false, 0, b"");
            rule.kind = Kind::Git;
            rule.anchor = rel.to_vec();
            rule.dir_only = dir_only;
            rule.lead_slash = pattern.contains(&b'/');
            rule.pat = pattern.to_vec();
            if rule.lead_slash {
                rule.parts =
                    pattern.strip_prefix(b"/").unwrap_or(pattern).split(|&byte| byte == b'/').map(<[u8]>::to_vec).collect();
                rule.parts.dedup_by(|b, a| a == b"**" && b == b"**");
            }
            self.rules.push(rule);
        }
        self.rules.reverse();
    }

    /// Rules from a merge file's `content`: one per line, or with `C` (a `.cvsignore`) or
    /// `w`, one per whitespace-separated word.
    fn load_merge(&mut self, content: &[u8], defaults: &Rule, no_prefix: bool) {
        let from0 = self.from0;
        if defaults.modifiers.iter().any(|m| matches!(m, b'C' | b'w')) {
            for word in content.split(|b| b.is_ascii_whitespace() || from0 && *b == 0).filter(|word| !word.is_empty()) {
                self.load_line(word, defaults, no_prefix, false);
            }
            return;
        }
        let from0 = self.from0;
        let mut rest = content;
        loop {
            let end = if from0 { rest.iter().position(|&b| b == 0) } else { rest.iter().position(|&b| b == b'\r' || b == b'\n') };
            let line = &rest[..end.unwrap_or(rest.len())];
            let line = &line[..line.iter().position(|&b| b == 0).unwrap_or(line.len())];
            self.load_line(line, defaults, no_prefix, true);
            match end {
                Some(at) => rest = &rest[at + 1..],
                None => break,
            }
        }
    }

    /// One rule; `comments` when a line starting with `#` or `;` is a comment (words never
    /// are: `#*` is in the CVS list).
    fn load_line(&mut self, line: &[u8], defaults: &Rule, no_prefix: bool, comments: bool) {
        if line.is_empty() || (comments && matches!(line[0], b'#' | b';')) {
            return;
        }
        let before = self.rules.len();
        if no_prefix && line == b"!" && defaults.modifiers.contains(&b'C') {
            return self.clear();
        }
        if no_prefix {
            self.add_rule(line, defaults.include || defaults.modifiers.contains(&b'+'), defaults.negate);
        } else if let Err(error) = self.add_filter(line) {
            self.refuse(&error);
        }
        let before = before.min(self.rules.len());
        if defaults.sides != 0 && self.rules[before..].iter().any(|rule| rule.sides != 0) {
            let line = String::from_utf8_lossy(line).into_owned();
            return self.refuse(&format!("specified-side merge file contains specified-side filter: {line}"));
        }
        for rule in &mut self.rules[before..] {
            rule.sides |= defaults.sides;
            rule.negate |= defaults.negate;
            // The far side is told by the modifiers.
            for (side, modifier) in [(1, b's'), (2, b'r')] {
                if defaults.sides & side != 0 {
                    rule.modifiers.push(modifier);
                }
            }
            for modifier in *b"/p" {
                if defaults.modifiers.contains(&modifier) && !rule.modifiers.contains(&modifier) {
                    rule.modifiers.push(modifier);
                    rule.absolute |= modifier == b'/' && !rule.merge && !rule.cvs;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_file_is_read_in_place() {
        let dir = std::env::temp_dir().join(format!("xs-merge-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rules");
        fs::write(&file, b"# a comment\n+ keep.log\n- *.log\n").unwrap();
        let mut filters = FilterList::default();
        filters.add_filter(b"- first").unwrap();
        filters.add_filter(format!("merge {}", file.display()).as_bytes()).unwrap();
        filters.add_filter(format!(".- {}", file.display()).as_bytes()).unwrap();
        let rules: Vec<String> = filters.to_strings().iter().map(|rule| String::from_utf8_lossy(rule).into_owned()).collect();
        assert_eq!(rules, ["- first", "+ keep.log", "- *.log", "- + keep.log", "- - *.log"]);
        let error = filters.add_filter(format!("merge {}", dir.join("none").display()).as_bytes()).unwrap_err();
        assert!(error.starts_with("failed to open exclude file "), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    fn list(rules: &[&str]) -> FilterList {
        let mut list = FilterList::default();
        for rule in rules {
            list.add_filter(rule.as_bytes()).unwrap();
        }
        list
    }

    fn excluded(rules: &[&str], path: &str, is_dir: bool) -> bool {
        list(rules).excluded(path.as_bytes(), is_dir)
    }

    #[test]
    fn a_cvs_rule_carries_rsyncs_list_as_words() {
        let rules = ["-C"];
        for path in ["a.o", "sub/core", "#x", "x~", "lib.so", "notes.orig"] {
            assert!(excluded(&rules, path, false), "{path}");
        }
        assert!(excluded(&rules, ".git", true) && !excluded(&rules, ".git", false));
        for path in ["a.c", "cores", "README"] {
            assert!(!excluded(&rules, path, false), "{path}");
        }
        // A .cvsignore holds words, several to a line, and `#` starts no comment there.
        let merge = list(&[":C"]);
        let mut local = FilterList::default();
        local.load_merge(b"one two\n#three\n", &merge.rules[0], true);
        assert_eq!(local.rules.len(), 3);
        assert!(local.excluded(b"two", false) && local.excluded(b"#three", false));
    }

    #[test]
    fn a_leading_slash_anchors_to_the_transfer_root() {
        assert!(excluded(&["- /foo"], "foo", false));
        assert!(!excluded(&["- /foo"], "sub/foo", false));
        assert!(excluded(&["- /sub/cache"], "sub/cache", true));
        assert!(!excluded(&["- /sub/cache"], "x/sub/cache", true));
        // Unanchored: any trailing components.
        assert!(excluded(&["- sub/cache"], "x/sub/cache", true));
        assert!(!excluded(&["- sub/cache"], "x/notsub/cache", true));
    }

    #[test]
    fn wildcards_classes_and_question_marks() {
        let rules = ["- *.[ol]*", "- fo?"];
        for path in ["a.log", "sub/b.o", "deep/x.lst", "foo", "sub/fob"] {
            assert!(excluded(&rules, path, false), "{path}");
        }
        for path in ["a.txt", "fo", "food", "a.c"] {
            assert!(!excluded(&rules, path, false), "{path}");
        }
        assert!(excluded(&["- [[:digit:]]*"], "7z", false));
        assert!(!excluded(&["- [!a-c]x"], "bx", false));
        assert!(excluded(&["- [!a-c]x"], "dx", false));
        assert!(!excluded(&["- a?b"], "a/b", false), "? never matches a slash");
    }

    #[test]
    fn double_stars_cross_directories_and_may_match_none() {
        assert!(excluded(&["- **/cache/**"], "cache/x.dat", false));
        assert!(excluded(&["- **/cache/**"], "a/b/cache/x.dat", false));
        assert!(excluded(&["- a/**/z.txt"], "a/b/c/z.txt", false));
        assert!(excluded(&["- docs/**.txt"], "docs/x/y.txt", false));
        assert!(!excluded(&["- docs/*.txt"], "docs/x/y.txt", false));
        assert!(excluded(&["- dir/***"], "dir", true), "*** matches the directory itself");
        assert!(excluded(&["- dir/***"], "dir/a/b", false));
    }

    #[test]
    fn rule_words_and_old_style_prefixes() {
        assert!(excluded(&["exclude *.tmp"], "a.tmp", false));
        assert!(!excluded(&["include *.tmp", "exclude *"], "a.tmp", false));
        let mut old = FilterList::default();
        old.add_old_style(b"+ keep.log", false).unwrap();
        old.add_old_style(b"*.log", false).unwrap();
        assert!(!old.excluded(b"keep.log", false));
        assert!(old.excluded(b"other.log", false));
        assert!(FilterList::default().add_filter(b"bogus x").is_err());
    }

    #[test]
    fn directory_only_rules_and_negation() {
        assert!(excluded(&["- build/"], "build", true));
        assert!(!excluded(&["- build/"], "build", false));
        // A negated directory-only rule matches every file.
        assert!(excluded(&["-! keep/"], "file", false));
        assert!(!excluded(&["-! keep/"], "keep", true));
    }
}
