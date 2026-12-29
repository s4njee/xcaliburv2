//! The apps that open a file, as Windows offers them (WIN-S05).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use xx_winapi::openers::App;
pub use xx_winapi::openers::{Icon, default_name};

/// Where each app's icon is, for the apps asked about so far.
static ICONS: Mutex<Option<HashMap<String, Icon>>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opener {
    pub id: String,
    pub name: String,
}

fn opener(app: App) -> Option<Opener> {
    let id = app.id.into_string().ok()?;
    if let Some(icon) = app.icon {
        let mut icons = ICONS.lock().unwrap_or_else(|held| held.into_inner());
        icons.get_or_insert_default().insert(id.clone(), icon);
    }
    Some(Opener { id, name: app.name })
}

/// The apps Windows recommends for `file`, going by its name alone.
pub fn for_file(file: &Path) -> Vec<Opener> {
    let apps = xx_winapi::openers::for_file(file);
    apps.into_iter().filter_map(opener).collect()
}

/// Recommended apps and the current default among them, from one enumeration.
pub fn for_menu(file: &Path) -> (Vec<Opener>, Option<Opener>) {
    let apps = xx_winapi::openers::for_file(file);
    let default = xx_winapi::openers::default(file, &apps).and_then(opener);
    (apps.into_iter().filter_map(opener).collect(), default)
}

/// The app a double click opens `file` with.
pub fn default(file: &Path) -> Option<Opener> {
    opener(xx_winapi::openers::default(
        file,
        &xx_winapi::openers::for_file(file),
    )?)
}

/// Open `files` with the app `id` of [`for_file`]'s list for the first. Blocking.
pub fn open(id: &str, files: &[PathBuf]) -> std::io::Result<()> {
    xx_winapi::openers::open(id.as_ref(), files)
}

/// Where the icon of an app of [`for_file`]'s is.
pub fn icon(id: &str) -> Option<Icon> {
    let icons = ICONS.lock().unwrap_or_else(|held| held.into_inner());
    icons.as_ref()?.get(id).cloned()
}

/// Icon `index` in `file` as a PNG, `size` pixels square.
pub fn draw(file: &Path, index: i32, size: u32) -> Option<Vec<u8>> {
    png(xx_winapi::openers::draw(file, index, size)?)
}

pub(crate) fn png(picture: xx_winapi::openers::Picture) -> Option<Vec<u8>> {
    let image = image::RgbaImage::from_raw(picture.width, picture.height, picture.pixels)?;
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_for_a_file_have_pictures() {
        let file = Path::new(r"C:\none\notes.txt");
        let (apps, default) = for_menu(file);
        let app = default.unwrap();
        assert!(apps.contains(&app));
        assert!(default_name(file).is_some());
        assert!(default_name(Path::new("file.xxplorer-unknown-test-extension")).is_none());
        match icon(&app.id).unwrap() {
            Icon::File(file) => assert!(file.is_file(), "{file:?}"),
            Icon::Inside(file, index) => {
                let png = draw(&file, index, 32).unwrap();
                let image = image::load_from_memory(&png).unwrap();
                assert_eq!((image.width(), image.height()), (32, 32));
            }
        }
    }
}
