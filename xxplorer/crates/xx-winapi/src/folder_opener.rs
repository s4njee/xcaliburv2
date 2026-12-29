//! Which program opens folders for other apps, and making it this one (WIN-S09). All of it is in
//! the user's own part of the registry, and [`Folders::release`] puts back what was there:
//!
//! - `Software\Classes\Directory\shell` and `…\Drive\shell`: `xxplorer` as the default command
//! - `…\shell\xxplorer`: its words, icon and `command`
//! - `Software\xxplorer\Folders`: the default commands from before
//! - `Software\Classes\smb`, `…\nfs` and `…\sftp`: links to servers, unless another program has them
//!   already (WIN-N08)
//!
//! Windows' own "Show in folder" and Win+E stay with Explorer, whatever a program sets.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RRF_NOEXPAND,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteKeyW,
    RegDeleteTreeW, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegSetKeyValueW,
};
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};

use crate::openers::wide;

const VERB: &str = "xxplorer";
const CLASSES: [&str; 2] = ["Directory", "Drive"];
const LINKS: [(&str, &str); 3] = [
    ("smb", "URL:Windows share"),
    ("nfs", "URL:NFS share"),
    ("sftp", "URL:SFTP folder"),
];

/// Who opens folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opener {
    Explorer,
    /// This program.
    Us,
    /// Another program, by the name of its command, or an xxplorer somewhere else.
    Other(String),
}

pub struct Folders {
    /// Below the user's part of the registry.
    classes: String,
    kept: String,
    program: PathBuf,
}

impl Folders {
    /// For the program at `program`.
    pub fn new(program: &Path) -> Self {
        Self {
            classes: r"Software\Classes".into(),
            kept: r"Software\xxplorer\Folders".into(),
            program: program.to_owned(),
        }
    }

    fn shell(&self, class: &str) -> String {
        format!(r"{}\{class}\shell", self.classes)
    }

    fn command(&self) -> OsString {
        // A drive comes as `"C:\"`, whose last quote then reads as part of the name. The program
        // knows that.
        let mut command = OsString::from("\"");
        command.push(&self.program);
        command.push("\" \"%1\"");
        command
    }

    pub fn opener(&self) -> Opener {
        let shell = self.shell(CLASSES[0]);
        let find = |key: &str| {
            [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
                .into_iter()
                .find_map(|root| get(root, key, "").ok().flatten())
        };
        let verb = find(&shell).unwrap_or_default();
        if verb.is_empty() || verb == "none" || verb == "open" || verb == "explore" {
            return Opener::Explorer;
        }
        let command = find(&format!(r"{shell}\{}\command", verb.display()));
        if verb == VERB && command == Some(self.command()) {
            return Opener::Us;
        }
        Opener::Other(verb.to_string_lossy().into_owned())
    }

    fn links(&self, scheme: &str) -> String {
        format!(r"{}\{scheme}", self.classes)
    }

    /// Take links that Windows knows nothing of, if nobody else does.
    fn claim_links(&self, scheme: &str, words: &str) -> io::Result<()> {
        let key = self.links(scheme);
        let command = format!(r"{key}\shell\open\command");
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let known =
                get(root, &key, "URL Protocol")?.is_some() || get(root, &command, "")?.is_some();
            if known {
                return Ok(());
            }
        }
        // The command first: by it `release` knows that the rest is ours.
        set(&command, "", &self.command())?;
        set(&key, "", OsStr::new(words))?;
        set(&key, "URL Protocol", OsStr::new(""))
    }

    /// Open folders and drives with this program from now on.
    pub fn claim(&self) -> io::Result<()> {
        let result = CLASSES.iter().try_for_each(|class| {
            let shell = self.shell(class);
            let own = format!(r"{shell}\{VERB}");
            set(&own, "", OsStr::new("Open in xxplorer"))?;
            set(&own, "Icon", self.program.as_os_str())?;
            set(&format!(r"{own}\command"), "", &self.command())?;
            let before = get(HKEY_CURRENT_USER, &shell, "")?;
            if before.as_deref() != Some(OsStr::new(VERB)) {
                match before {
                    Some(before) => set(&self.kept, class, &before)?,
                    None => remove_value(&self.kept, class)?,
                }
                // Last: until then nothing has changed for other apps.
                set(&shell, "", OsStr::new(VERB))?;
            }
            Ok(())
        });
        let result = result.and_then(|()| {
            (LINKS.iter()).try_for_each(|(scheme, words)| self.claim_links(scheme, words))
        });
        if result.is_err() {
            let _ = self.release();
        }
        tell_shell();
        result
    }

    /// Put back what was there before [`claim`](Self::claim). What another program has set since
    /// stays.
    pub fn release(&self) -> io::Result<()> {
        for class in CLASSES {
            let shell = self.shell(class);
            if get(HKEY_CURRENT_USER, &shell, "")?.as_deref() == Some(OsStr::new(VERB)) {
                match get(HKEY_CURRENT_USER, &self.kept, class)? {
                    Some(before) => set(&shell, "", &before)?,
                    None => remove_value(&shell, "")?,
                }
            }
            remove_tree(&format!(r"{shell}\{VERB}"))?;
            remove_if_empty(&shell);
            remove_if_empty(&format!(r"{}\{class}", self.classes));
        }
        for (scheme, _) in LINKS {
            let links = self.links(scheme);
            let command = get(
                HKEY_CURRENT_USER,
                &format!(r"{links}\shell\open\command"),
                "",
            )?;
            if command == Some(self.command()) {
                remove_tree(&links)?;
            }
        }
        remove_tree(&self.kept)?;
        if let Some((above, _)) = self.kept.rsplit_once('\\') {
            remove_if_empty(above);
        }
        tell_shell();
        Ok(())
    }
}

/// Explorer reads what opens a kind of item once.
fn tell_shell() {
    // SAFETY: this event takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) };
}

fn text(value: &str) -> Vec<u16> {
    wide(OsStr::new(value))
}

fn check(status: u32) -> io::Result<()> {
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

fn unless_missing(status: u32) -> io::Result<()> {
    match status {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

/// The text `name` of `key`, the unnamed one for an empty name.
fn get(root: HKEY, key: &str, name: &str) -> io::Result<Option<OsString>> {
    let (key, name) = (text(key), text(name));
    let mut value = vec![0u16; 512];
    loop {
        let mut size = size_of_val(value.as_slice()) as u32;
        // SAFETY: both names end in NUL, and the buffer is as long as it says.
        let status = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                null_mut(),
                value.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA if value.len() < 64 * 1024 => value.resize(value.len() * 2, 0),
            status => {
                check(status)?;
                let end = value.iter().position(|&unit| unit == 0);
                value.truncate(end.unwrap_or(value.len()));
                return Ok(Some(OsString::from_wide(&value)));
            }
        }
    }
}

/// Makes the key too.
fn set(key: &str, name: &str, value: &OsStr) -> io::Result<()> {
    let (key, name, value) = (text(key), text(name), wide(value));
    // SAFETY: all three end in NUL, and the value has the length it says, in bytes.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value.as_slice()) as u32,
        )
    })
}

fn remove_value(key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (text(key), text(name));
    // SAFETY: both names end in NUL.
    unless_missing(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) })
}

fn remove_tree(key: &str) -> io::Result<()> {
    let key = text(key);
    // SAFETY: the name ends in NUL, and is never empty here.
    unless_missing(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) })
}

/// A key that holds nothing is one that [`set`] made, or as good as.
fn remove_if_empty(key: &str) {
    let key = text(key);
    let mut open = null_mut();
    let (mut keys, mut values) = (1, 1);
    // SAFETY: the name ends in NUL, the outputs outlive the calls, those not asked for may be
    // null, and the key is closed once.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut open) != ERROR_SUCCESS {
            return;
        }
        let known = RegQueryInfoKeyW(
            open,
            null_mut(),
            null_mut(),
            null(),
            &mut keys,
            null_mut(),
            null_mut(),
            &mut values,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        RegCloseKey(open);
        if known == ERROR_SUCCESS && keys == 0 && values == 0 {
            RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A corner of the registry for one test.
    struct Corner(String);

    impl Corner {
        fn new(name: &str) -> (Self, Folders) {
            let root = format!(r"Software\xxplorer-test-{name}-{}", std::process::id());
            let folders = Folders {
                classes: format!(r"{root}\Classes"),
                kept: format!(r"{root}\App\Folders"),
                program: r"C:\Program Files\xxplorer.exe".into(),
            };
            (Self(root), folders)
        }

        fn get(&self, key: &str) -> Option<OsString> {
            get(HKEY_CURRENT_USER, &format!(r"{}\{key}", self.0), "").unwrap()
        }

        fn is_there(&self, key: &str) -> bool {
            let key = text(&format!(r"{}\{key}", self.0));
            let mut open = null_mut();
            // SAFETY: the name ends in NUL, and the key is closed once.
            unsafe {
                let status = RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut open);
                status == ERROR_SUCCESS && RegCloseKey(open) == ERROR_SUCCESS
            }
        }
    }

    impl Drop for Corner {
        fn drop(&mut self) {
            remove_tree(&self.0).unwrap();
        }
    }

    #[test]
    fn folders_come_here_and_go_back_without_a_trace() {
        let (corner, folders) = Corner::new("plain");
        // Something else that is there stays.
        set(&format!(r"{}\Other", corner.0), "", OsStr::new("x")).unwrap();
        folders.release().unwrap();
        for _ in 0..2 {
            folders.claim().unwrap();
            assert_eq!(folders.opener(), Opener::Us);
            assert_eq!(
                corner.get(r"Classes\Drive\shell\xxplorer\command").unwrap(),
                r#""C:\Program Files\xxplorer.exe" "%1""#
            );
        }
        for (scheme, _) in LINKS {
            assert_eq!(
                corner.get(&format!(r"Classes\{scheme}\shell\open\command")),
                corner.get(r"Classes\Drive\shell\xxplorer\command")
            );
        }
        // Another copy of the program isn't this one.
        let other = Folders {
            classes: folders.classes.clone(),
            kept: folders.kept.clone(),
            program: r"D:\xxplorer.exe".into(),
        };
        assert_eq!(other.opener(), Opener::Other("xxplorer".into()));
        folders.release().unwrap();
        assert!(!corner.is_there(r"Classes\Directory"));
        assert!(!corner.is_there(r"Classes\Drive"));
        assert!(!corner.is_there(r"Classes\smb"));
        assert!(!corner.is_there(r"Classes\nfs"));
        assert!(!corner.is_there("App"));
        assert_eq!(corner.get("Other").unwrap(), "x");
    }

    #[test]
    fn what_other_programs_set_is_put_back_or_left() {
        let (corner, folders) = Corner::new("others");
        let shell = folders.shell("Directory");
        set(&shell, "", OsStr::new("finder")).unwrap();
        assert_eq!(folders.opener(), Opener::Other("finder".into()));
        folders.claim().unwrap();
        folders.claim().unwrap();
        folders.release().unwrap();
        assert_eq!(corner.get(r"Classes\Directory\shell").unwrap(), "finder");

        let links = format!(r"{}\shell\open\command", folders.links("smb"));
        set(&links, "", OsStr::new("theirs.exe")).unwrap();
        folders.claim().unwrap();
        set(&shell, "", OsStr::new("later")).unwrap();
        folders.release().unwrap();
        assert_eq!(corner.get(r"Classes\Directory\shell").unwrap(), "later");
        assert!(!corner.is_there(r"Classes\Directory\shell\xxplorer"));
        assert_eq!(
            corner.get(r"Classes\smb\shell\open\command").unwrap(),
            "theirs.exe"
        );
        assert!(!corner.is_there(r"Classes\nfs"));
    }
}
