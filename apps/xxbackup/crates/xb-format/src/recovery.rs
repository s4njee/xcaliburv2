//! The recovery kit: a page to print, which has the key of a repository and
//! says how to use it (SEC-2).

use crate::RepositoryIdentity;
use qrcode::{Color, EcLevel, QrCode};
use std::fmt::Write as _;
use std::io;
use zeroize::Zeroizing;

/// The modules around a code that have to stay empty.
const QUIET: usize = 4;

const STYLE: &str = "\
body{font:11pt/1.45 sans-serif;color:#000;background:#fff;max-width:17cm;margin:1.5cm auto}\
h1{font-size:18pt;margin:0 0 .3cm}h2{font-size:12pt;margin:.7cm 0 .2cm}\
code,pre{font-family:monospace;font-size:10pt}\
pre{border:1px solid #999;padding:.25cm;white-space:pre-wrap;overflow-wrap:anywhere;margin:.2cm 0}\
#key{font-size:12pt;font-weight:bold}\
svg{width:5.5cm;height:5.5cm;display:block}\
dt{font-weight:bold}dd{margin:0 0 .15cm;overflow-wrap:anywhere}\
@media print{body{margin:0}pre,svg{break-inside:avoid}}";

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// One word for a POSIX shell.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The key as an SVG with a QR code. Its uppercase letters and digits fit the
/// alphanumeric mode, so the code stays small.
fn picture(key: &str) -> io::Result<Zeroizing<String>> {
    let code = QrCode::with_error_correction_level(key, EcLevel::Q).map_err(io::Error::other)?;
    let width = code.width();
    let size = width + 2 * QUIET;
    // Room for all, so that no copies of the key stay in memory.
    let mut svg = Zeroizing::new(String::with_capacity(256 + width * width * 16));
    let _ = write!(
        svg,
        "<svg viewBox=\"0 0 {size} {size}\" role=\"img\" aria-label=\"The key as a QR code\"><path d=\""
    );
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                let _ = write!(svg, "M{} {}h1v1h-1z", x + QUIET, y + QUIET);
            }
        }
    }
    svg.push_str("\"/></svg>");
    Ok(svg)
}

impl RepositoryIdentity {
    /// A page in HTML that needs nothing else. Whoever has it can read the
    /// whole repository.
    /// `earlier` are the identities that this one has replaced.
    pub fn recovery_kit(
        &self,
        earlier: &[&Self],
        repo_id: &str,
        location: &str,
        time: &str,
    ) -> io::Result<Zeroizing<String>> {
        let mut line = Zeroizing::new(Vec::with_capacity(256));
        self.write_key(&mut *line)?;
        let sum = blake3::hash(&line).to_hex();
        let key = str::from_utf8(&line).map_err(io::Error::other)?.trim_end();
        let picture = picture(key)?;
        // Room for all, so that no copies of the keys stay in memory.
        let mut older = Zeroizing::new(String::with_capacity(512 + earlier.len() * 100));
        if !earlier.is_empty() {
            older.push_str(
                "<h2>Earlier keys</h2>
<p>The key was replaced. What was stored before needs these. The repository has them too, for
whoever has the key above. If its folder <code>keys</code> is lost, or without xxbackup, add them to
<code>repository.key</code> as further lines, after the checksum was compared.</p>
<pre id=\"earlier\">",
            );
            for identity in earlier {
                let mut line = Zeroizing::new(Vec::with_capacity(256));
                identity.write_key(&mut *line)?;
                older.push_str(str::from_utf8(&line).map_err(io::Error::other)?);
            }
            older.push_str("</pre>");
        }
        let mut page = Zeroizing::new(String::with_capacity(
            picture.len() + older.len() + (16 << 10),
        ));
        let shown = escape(location);
        let repo = escape(&quote(location));
        let _ = write!(
            page,
            "<!DOCTYPE html>
<html lang=\"en\"><head><meta charset=\"utf-8\">
<title>Recovery kit of the xxbackup repository {repo_id}</title>
<style>{STYLE}</style></head><body>
<h1>xxbackup recovery kit</h1>
<p><strong>Print this page, keep it in a safe place and delete the file.</strong>
Whoever has the key can read all backups in the repository, also after its password was changed.</p>
<dl><dt>Repository</dt><dd id=\"repository\">{repo_id}</dd>
<dt>Location</dt><dd>{shown}</dd>
<dt>Made</dt><dd>{time}</dd></dl>
<h2>The key</h2>
<pre id=\"key\">{key}</pre>
{}
<h2>Use it</h2>
<p>1. Type or scan the key into a file <code>repository.key</code>, as one line.
Capital letters matter, and there is no letter B, I or O after the first 1, only digits.</p>
<p>2. Compare the start of its checksum, which is <code id=\"sum\">{}</code>:</p>
<pre>b3sum repository.key</pre>
<p>3. With xxbackup, list the snapshots and restore the latest one into a new directory:</p>
<pre>xxbackup --repo {repo} --identity repository.key snapshots
xxbackup --repo {repo} --identity repository.key restore latest --target restored</pre>
<p>4. Without xxbackup, the files <code>RECOVERY.md</code> and <code>XXBACKUP-FORMAT.md</code> in the
repository describe a restore with age, b3sum, zstd and tar. There, use
<code>repository.key</code> as the identity. This opens the description of a snapshot:</p>
<pre>age -d -i repository.key snapshots/SNAPSHOT/snapshot.json.age</pre>
{}
</body></html>
",
            *picture,
            &sum[..16],
            *older,
        );
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_has_the_key_and_hostile_names_stay_text() {
        let identity = RepositoryIdentity::generate();
        let mut key = Vec::new();
        identity.write_key(&mut key).unwrap();
        let page = identity
            .recovery_kit(&[], "00ff", "/a 'b' <script>&\n", "2026-12-24T00:00:00Z")
            .unwrap();
        let key = str::from_utf8(&key).unwrap().trim_end();
        assert!(page.contains(&format!("<pre id=\"key\">{key}</pre>")));
        assert!(page.contains("--repo '/a '\\''b'\\'' &lt;script&gt;&amp;\u{fffd}' --identity"));
        assert!(!page.contains("<script"));
        let line = format!("{key}\n");
        assert!(page.contains(&blake3::hash(line.as_bytes()).to_hex()[..16]));
    }
}
