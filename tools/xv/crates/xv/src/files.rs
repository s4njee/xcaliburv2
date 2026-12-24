//! `xv cp`, `xv ls` and `xv get` (W3.2), and `xv open` (BL-307): the server's shared folder and
//! browser from a script, without a window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use xv_viewer::core::Client;
use xv_viewer::requests::{Entry, Reply, Request, ask, plain};

use crate::config::Paths;
use crate::exit::{Code, fail};
use crate::view::{Options, brief_session, transfer_progress};

/// Splits HOST:PATH. A port after the host, as in `desk:47820:notes`, belongs to the host.
pub fn remote(text: &str) -> Result<(&str, &str)> {
    let usage = || {
        fail(
            Code::Usage,
            format!("\"{text}\" is not HOST:PATH, for example desk:notes.txt or desk:"),
        )
    };
    let start = if text.starts_with('[') {
        text.find(']').ok_or_else(usage)?
    } else {
        0
    };
    let mut colon = start + text[start..].find(':').ok_or_else(usage)?;
    if let Some(next) = text[colon + 1..].find(':')
        && text[colon + 1..colon + 1 + next].parse::<u16>().is_ok()
    {
        colon += 1 + next;
    }
    if colon == 0 {
        return Err(usage());
    }
    Ok((&text[..colon], &text[colon + 1..]))
}

fn done(reply: Reply) -> Result<String> {
    match reply {
        Reply::Done(text) => Ok(plain(&text)),
        _ => anyhow::bail!("the server's answer made no sense"),
    }
}

pub fn copy(
    paths: &Paths,
    host: &str,
    path: &str,
    opts: &Options,
    sources: &[OsString],
) -> Result<()> {
    if sources.len() > 1 && !path.is_empty() && !path.ends_with('/') {
        return Err(fail(
            Code::Usage,
            "to copy several files, end the path with / to say it is a folder",
        ));
    }
    for source in sources {
        if !Path::new(source).exists() {
            return Err(fail(
                Code::Usage,
                format!("{} is not here", Path::new(source).display()),
            ));
        }
    }
    brief_session(paths, host, opts, |client, epoch, say| {
        for source in sources {
            let source = std::path::absolute(source)?;
            let job = xv_viewer::core::FileJob::send(&source)?;
            let place = done(ask(
                client,
                epoch,
                Request::Put {
                    path: path.into(),
                    name: job.name().into(),
                    number: false,
                },
            )?)?;
            job.run(client, epoch, &transfer_progress(say))?;
            say(format!("Copied {} to {place}", source.display()));
        }
        Ok(())
    })
}

pub fn list(paths: &Paths, host: &str, path: &str, opts: &Options, json: bool) -> Result<()> {
    let entries = brief_session(paths, host, opts, |client, epoch, _| {
        entries(client, epoch, path)
    })?;
    for entry in entries {
        if json {
            println!("{}", serde_json::to_string(&entry)?);
        } else {
            println!(
                "{:>9}  {:>12}  {}{}",
                if entry.folder {
                    "-".into()
                } else {
                    size(entry.size)
                },
                crate::hosts::ago(entry.modified),
                plain(&entry.name),
                if entry.folder { "/" } else { "" }
            );
        }
    }
    Ok(())
}

fn entries(client: &Client, epoch: u64, path: &str) -> Result<Vec<Entry>> {
    let (mut all, mut from) = (Vec::new(), 0);
    loop {
        let request = Request::List {
            path: path.into(),
            from,
        };
        let Reply::Entries { entries, next } = ask(client, epoch, request)? else {
            anyhow::bail!("the server's answer made no sense");
        };
        all.extend(entries);
        match next {
            Some(next) if next > from => from = next,
            _ => return Ok(all),
        }
    }
}

pub fn get(paths: &Paths, host: &str, path: &str, opts: &Options, into: PathBuf) -> Result<()> {
    let into = std::path::absolute(into)?;
    if !into.is_dir() {
        return Err(fail(
            Code::Usage,
            format!("{} is not a folder", into.display()),
        ));
    }
    brief_session(paths, host, opts, |client, epoch, say| {
        done(ask(client, epoch, Request::Get { path: path.into() })?)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let offer = loop {
            if let Some(offer) = client.offered_file_at(epoch)? {
                break offer;
            }
            anyhow::ensure!(Instant::now() < deadline, "the server offered nothing");
            std::thread::sleep(Duration::from_millis(50));
        };
        client.receive_file_at(epoch, &offer, &into, &transfer_progress(say))?;
        say(format!(
            "Saved {}",
            into.join(&offer.manifest.name).display()
        ));
        Ok(())
    })
}

pub fn open(paths: &Paths, host: &str, opts: &Options, url: &str) -> Result<()> {
    crate::desk::check_url(url).map_err(|why| fail(Code::Usage, why))?;
    brief_session(paths, host, opts, |client, epoch, say| {
        done(ask(client, epoch, Request::Open { url: url.into() })?)?;
        say(format!("opened {url} on {host}"));
        Ok(())
    })
}

fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1000.0 {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1000.0;
    }
    format!("{value:.1} TB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_path_come_apart() {
        for (text, host, path) in [
            ("desk:", "desk", ""),
            ("desk:~/Downloads/a b", "desk", "~/Downloads/a b"),
            ("10.0.0.1:47820:x", "10.0.0.1:47820", "x"),
            ("[::1]:47820:x:y", "[::1]:47820", "x:y"),
            ("[::1]:x", "[::1]", "x"),
            ("desk:a:b", "desk", "a:b"),
        ] {
            assert_eq!(remote(text).unwrap(), (host, path), "{text}");
        }
        assert!(remote("desk").is_err() && remote(":x").is_err() && remote("[::1").is_err());
        assert_eq!(
            (size(999), size(1500), size(2_500_000)),
            ("999 B".into(), "1.5 KB".into(), "2.5 MB".into())
        );
    }
}
