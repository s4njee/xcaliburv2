//! What a song or a photo says of itself, changed in Properties (V10): title, artist, album,
//! track and year, or when a photo was taken. One file or a selection, as one Undo step.

use jiff::civil::DateTime;
use xx_meta::{Change, Details, SongChange};

use super::*;

const TITLE: usize = 0;
const ARTIST: usize = 1;
const ALBUM: usize = 2;
const TRACK: usize = 3;
const YEAR: usize = 4;
const SONG: [&str; 5] = ["Title", "Artist", "Album", "Track", "Year"];
const PHOTO: [&str; 1] = ["Date taken"];

pub(super) struct DetailsTab {
    /// The files that can be changed, all songs or all photos.
    files: Vec<(PathBuf, Details)>,
    fields: Vec<Field>,
    keep_date: Entity<Checkbox>,
    /// How many files are done, while saving.
    saving: Option<usize>,
}

struct Field {
    label: &'static str,
    input: Entity<TextField>,
    /// What it said at first: empty if the files differ.
    first: String,
}

/// What each field says of a file.
fn texts(details: &Details) -> Vec<String> {
    let number = |number: Option<u32>| number.map(|n| n.to_string()).unwrap_or_default();
    match details {
        Details::Song(song) => vec![
            song.title.clone(),
            song.artist.clone(),
            song.album.clone(),
            number(song.track),
            number(song.year.map(u32::from)),
        ],
        Details::Photo(taken) => vec![
            taken
                .map(|date| date.strftime("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_default(),
        ],
    }
}

/// The change that `texts` asks for: `None` in it is a field left alone. `Ok(None)` if there is
/// nothing to change.
fn change(song: bool, texts: &[Option<String>]) -> Result<Option<Change>, &'static str> {
    if texts.iter().all(Option::is_none) {
        return Ok(None);
    }
    if !song {
        let text = texts[0].as_deref().unwrap_or_default().trim();
        let date = ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
            .iter()
            .find_map(|form| DateTime::strptime(form, text).ok())
            .filter(|date| (1..=9999).contains(&date.year()));
        return match date {
            Some(date) => Ok(Some(Change::Taken(date))),
            None => Err("Write the date as 2026-12-31 18:30"),
        };
    }
    /// Empty removes it.
    fn number<T: std::str::FromStr + PartialOrd + From<u16>>(
        text: &Option<String>,
        wrong: &'static str,
    ) -> Result<Option<Option<T>>, &'static str> {
        match text.as_deref().map(str::trim) {
            None => Ok(None),
            Some("") => Ok(Some(None)),
            Some(text) => text
                .parse()
                .ok()
                .filter(|n| *n >= T::from(1) && *n <= T::from(9999))
                .map(|n| Some(Some(n)))
                .ok_or(wrong),
        }
    }
    Ok(Some(Change::Song(SongChange {
        title: texts[TITLE].clone(),
        artist: texts[ARTIST].clone(),
        album: texts[ALBUM].clone(),
        track: number(&texts[TRACK], "The track is a number from 1 to 9999")?,
        year: number(&texts[YEAR], "The year is a number from 1 to 9999")?,
    })))
}

/// The songs among `paths`, or else the photos. Blocking.
fn read(paths: &[PathBuf]) -> Vec<(PathBuf, Details)> {
    let read = |path: &PathBuf| {
        let name = path.file_name()?.to_string_lossy();
        // A link's target isn't what was selected.
        if !std::fs::symlink_metadata(path).ok()?.is_file() {
            return None;
        }
        let format = xx_meta::format(&name, None)?;
        Some((path.clone(), xx_meta::details(path, format)?))
    };
    let all: Vec<_> = paths.iter().filter_map(read).collect();
    let is_song = |details: &Details| matches!(details, Details::Song(_));
    let songs = all.iter().any(|(_, details)| is_song(details));
    all.into_iter()
        .filter(|(_, details)| is_song(details) == songs)
        .collect()
}

/// Make the change in each file it alters. Says how many changed, and what went wrong. Blocking.
fn save(
    files: &[(PathBuf, Details)],
    change: &Change,
    keep_date: bool,
    mut done: impl FnMut(usize),
) -> anyhow::Result<(usize, Vec<String>)> {
    let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
    let mut batch = history.begin_edit()?;
    let (mut changed, mut errors) = (0, Vec::new());
    for (index, (path, details)) in files.iter().enumerate() {
        done(index);
        if !change.alters(details) {
            continue;
        }
        match batch.edit(path, keep_date, |file| xx_meta::apply(file, change)) {
            Ok(true) => changed += 1,
            Ok(false) => {}
            Err(error) => errors.push(format!(
                "“{}”: {error:#}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    }
    Ok((changed, errors))
}

fn outcome(changed: usize, errors: &[String]) -> String {
    let files = |n: usize| match n {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    let Some(first) = errors.first() else {
        return match changed {
            0 => "Nothing needed changing".into(),
            n => format!("Changed {}", files(n)),
        };
    };
    let failed = match errors.len() {
        1 => format!("Couldn't change {first}"),
        n => format!("Couldn't change {}. {first}", files(n)),
    };
    match changed {
        0 => failed,
        n => format!("Changed {}. {failed}", files(n)),
    }
}

impl PropertiesView {
    pub(super) fn load_details(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move { read(&paths) });
        cx.spawn(async move |this, cx| {
            let files = task.await;
            this.update(cx, |this, cx| {
                this.set_details(files, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_details(&mut self, files: Vec<(PathBuf, Details)>, cx: &mut Context<Self>) {
        let keep = self
            .details
            .as_ref()
            .is_none_or(|tab| tab.keep_date.read(cx).is_checked());
        let song = files
            .first()
            .map(|(_, first)| matches!(first, Details::Song(_)));
        self.details = song.map(|song| {
            let labels = if song { &SONG[..] } else { &PHOTO[..] };
            let all: Vec<_> = files.iter().map(|(_, details)| texts(details)).collect();
            let fields = labels
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    let same = all.iter().all(|texts| texts[index] == all[0][index]);
                    let first = if same {
                        all[0][index].clone()
                    } else {
                        String::new()
                    };
                    let placeholder = match (same, *label) {
                        (false, _) => "Several values",
                        (true, "Date taken") => "2026-12-31 18:30",
                        (true, _) => "",
                    };
                    let value = first.clone();
                    let input = cx.new(|cx| {
                        let mut field = TextField::new(cx)
                            .with_label(*label)
                            .with_placeholder(placeholder);
                        field.set_value(value, cx);
                        field
                    });
                    self._subs.push(cx.observe(&input, |_, _, cx| cx.notify()));
                    Field {
                        label,
                        input,
                        first,
                    }
                })
                .collect();
            DetailsTab {
                files,
                fields,
                keep_date: cx.new(|_| Checkbox::new("Keep the date modified", keep)),
                saving: None,
            }
        });
        if self.paths.len() > 1 && self.details.is_none() {
            self.tabs = None;
            self.tab = Tab::General;
        } else {
            self.make_tabs(cx);
        }
    }

    fn details_change(&self, cx: &App) -> Result<Option<Change>, &'static str> {
        let Some(tab) = &self.details else {
            return Ok(None);
        };
        let texts: Vec<_> = tab
            .fields
            .iter()
            .map(|field| {
                let text = field.input.read(cx).text();
                (text != field.first).then(|| text.to_owned())
            })
            .collect();
        change(matches!(tab.files[0].1, Details::Song(_)), &texts)
    }

    fn save_details(&mut self, cx: &mut Context<Self>) {
        let Ok(Some(change)) = self.details_change(cx) else {
            return;
        };
        let Some(tab) = self.details.as_mut().filter(|_| !self.saving) else {
            return;
        };
        if let Some(why) = crate::volumes::read_only_reason(&tab.files[0].0, cx) {
            self.notice = Some(why);
            cx.notify();
            return;
        }
        let files = tab.files.clone();
        let keep = tab.keep_date.read(cx).is_checked();
        tab.saving = Some(0);
        self.saving = true;
        self.notice = None;
        cx.notify();
        let (tx, rx) = async_channel::unbounded();
        // Closing Properties doesn't stop it halfway.
        let task = cx.background_spawn(async move {
            save(&files, &change, keep, |done| {
                let _ = tx.try_send(done);
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(done) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(tab) = &mut this.details {
                        tab.saving = Some(done);
                    }
                    cx.notify();
                });
            }
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match result {
                    Ok((changed, errors)) => outcome(changed, &errors),
                    Err(error) => format!("Nothing was changed · {error:#}"),
                });
                if this.paths.len() > 1 {
                    this.load_details(cx);
                } else {
                    this.load(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn details_panel(&self, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let body = div().flex().flex_col().gap(px(8.));
        let Some(tab) = &self.details else {
            return body;
        };
        let small = |text: String, colour| {
            div()
                .text_size(px(12.))
                .text_color(colour)
                .child(SharedString::from(text))
        };
        let change = self.details_change(cx);
        let ready = matches!(change, Ok(Some(_)));
        let note = match (tab.saving, change) {
            (Some(done), _) => Some((
                format!("Saving {} of {}…", done + 1, tab.files.len()),
                p.text_muted,
            )),
            (None, Err(wrong)) => Some((wrong.to_owned(), p.danger)),
            (None, Ok(_)) if tab.files.len() < self.paths.len() => Some((
                format!("For {} of the {} items", tab.files.len(), self.paths.len()),
                p.text_muted,
            )),
            _ => None,
        };
        let field = |field: &Field| id_field(field.label, field.input.clone(), p);
        let (long, short) = tab.fields.split_at(tab.fields.len().min(TRACK));
        body.children(long.iter().map(|one| div().flex().child(field(one))))
            .when(!short.is_empty(), |d| {
                d.child(div().flex().gap(px(8.)).children(short.iter().map(field)))
            })
            .child(tab.keep_date.clone())
            .children(note.map(|(text, colour)| small(text, colour)))
            .child(
                div().flex().justify_end().child(
                    Self::action_button(30, "Save", Self::save_details, cx)
                        .disabled(self.saving || !ready),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(texts: [&str; 5]) -> Vec<Option<String>> {
        texts
            .iter()
            .map(|text| (*text != "-").then(|| (*text).to_owned()))
            .collect()
    }

    #[test]
    fn only_edited_fields_change() {
        assert_eq!(change(true, &some(["-"; 5])), Ok(None));
        let Ok(Some(Change::Song(song))) = change(true, &some(["-", "Band", "-", "", " 7 "]))
        else {
            panic!()
        };
        assert_eq!(
            song,
            SongChange {
                artist: Some("Band".into()),
                track: Some(None),
                year: Some(Some(7)),
                ..SongChange::default()
            }
        );
        for wrong in ["0", "x", "-1", "10000", "1.5"] {
            let texts = [None, None, None, Some(wrong.to_owned()), None];
            assert!(change(true, &texts).is_err(), "{wrong}");
        }
    }

    #[test]
    fn dates_with_and_without_seconds() {
        let date = |text: &str| change(false, &[Some(text.to_owned())]);
        let want = |text: &str| Ok(Some(Change::Taken(text.parse().unwrap())));
        assert_eq!(date(" 2020-01-02 03:04 "), want("2020-01-02T03:04:00"));
        assert_eq!(date("2020-01-02 03:04:05"), want("2020-01-02T03:04:05"));
        for wrong in [
            "",
            "yesterday",
            "2020-13-01 00:00",
            "2020-02-30 00:00",
            "2020-01-02",
        ] {
            assert!(date(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn what_happened_in_words() {
        assert_eq!(outcome(0, &[]), "Nothing needed changing");
        assert_eq!(outcome(1, &[]), "Changed 1 file");
        let errors = ["“a”: no".to_owned(), "“b”: no".to_owned()];
        assert_eq!(
            outcome(3, &errors),
            "Changed 3 files. Couldn't change 2 files. “a”: no"
        );
        assert_eq!(outcome(0, &errors[..1]), "Couldn't change “a”: no");
    }
}
