//! Links between the documents lead somewhere, and the README leads to every page (DEV-8).

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// The lines of a document that are not code, with their numbers.
fn prose(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut code = false;
    text.lines().enumerate().filter_map(move |(at, line)| {
        if line.trim_start().starts_with("```") {
            code = !code;
            return None;
        }
        (!code).then_some((at + 1, line))
    })
}

/// The names GitHub gives a document's headings, and those it sets itself.
fn anchors(text: &str) -> BTreeSet<String> {
    let link = Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap();
    let named = Regex::new(r#"(?:id|name)="([^"]+)""#).unwrap();
    let mut seen = BTreeMap::<String, usize>::new();
    let mut out = BTreeSet::new();
    for (_, line) in prose(text) {
        out.extend(named.captures_iter(line).map(|found| found[1].to_owned()));
        let title = line.trim_start_matches('#');
        if !(1..=6).contains(&(line.len() - title.len())) || !title.starts_with(' ') {
            continue;
        }
        let slug: String = link
            .replace_all(title.trim(), "$1")
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let count = seen.entry(slug.clone()).or_default();
        out.insert(match *count {
            0 => slug,
            n => format!("{slug}-{n}"),
        });
        *count += 1;
    }
    out
}

/// Without the `..` in it, which need not go through a folder that exists.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        if part == Component::ParentDir {
            out.pop();
        } else {
            out.push(part);
        }
    }
    out
}

fn documents(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy();
        if path.is_dir() {
            if !matches!(&*name, "vendor" | "target" | "node_modules") && !name.starts_with('.') {
                documents(&path, out);
            }
        } else if name.ends_with(".md") {
            out.push(path);
        }
    }
}

#[test]
fn links_in_the_documents_lead_somewhere() {
    let xc = tidy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    if !xc.join("backlog.md").exists() {
        eprintln!("skipped: only part of the repository is here");
        return;
    }
    let target = Regex::new(r#"\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)"#).unwrap();
    let code = Regex::new("`[^`]*`").unwrap();
    let mut files = Vec::new();
    documents(&xc, &mut files);
    files.sort();
    assert!(files.len() > 50);
    let mut broken = Vec::new();
    let mut links = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        let shown = file.strip_prefix(&xc).unwrap().display();
        for (at, line) in prose(&text) {
            for found in target.captures_iter(&code.replace_all(line, "")) {
                let link = &found[1];
                if link.contains("://") || link.starts_with("mailto:") {
                    continue;
                }
                let (path, anchor) = link.split_once('#').unwrap_or((link, ""));
                let to = if path.is_empty() {
                    file.clone()
                } else {
                    tidy(&file.parent().unwrap().join(path))
                };
                if !to.exists() {
                    broken.push(format!("{shown}:{at}: no file {link}"));
                } else if !anchor.is_empty()
                    && to.extension().is_some_and(|end| end == "md")
                    && !anchors(&fs::read_to_string(&to).unwrap()).contains(anchor)
                {
                    broken.push(format!("{shown}:{at}: no heading {link}"));
                }
                links.entry(file.clone()).or_default().push(to);
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));

    let mut reached = BTreeSet::new();
    let mut next = vec![xc.join("README.md")];
    while let Some(page) = next.pop() {
        if reached.insert(page.clone()) {
            next.extend(links.remove(&page).unwrap_or_default());
        }
    }
    let lost: Vec<_> = files
        .iter()
        .filter(|file| file.starts_with(xc.join("docs")) && !reached.contains(*file))
        .collect();
    assert!(lost.is_empty(), "no way from the README to {lost:#?}");
}
