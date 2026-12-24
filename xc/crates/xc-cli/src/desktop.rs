//! `xc desktop`: extract and compress from the menus of file managers (DD4.1, DD4.2).
//!
//! The menus run `xc desktop run`, which runs xc once for each archive with `--progress=json`, and
//! shows how it goes in notifications. It asks for passwords in a dialog of the desktop, and hands
//! them to xc through a pipe.

use crate::stdout;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use xc_core::error::Context;
use xc_core::{Error, Result};
use zeroize::Zeroizing;

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Add xc to the menus of file managers, for the current user.
    Install {
        /// Which ones. The default is all that this system can have.
        #[arg(long = "for", value_enum, value_name = "FILE MANAGER")]
        managers: Vec<Manager>,
        /// Also open archives with xc when they are double-clicked (Linux). It says what opened
        /// them before, and `xc desktop remove` brings that back.
        #[arg(long)]
        open_archives: bool,
    },
    /// Take xc out of the menus again.
    Remove,
    /// What the menus run.
    #[command(hide = true)]
    Run {
        /// What to do with the files.
        #[arg(value_enum)]
        chore: Chore,
        /// Archives to extract, or files to compress.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Manager {
    /// Quick Actions on macOS.
    Finder,
    /// Service menus of KDE.
    Dolphin,
    /// Scripts of GNOME Files.
    Nautilus,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Chore {
    ExtractHere,
    ExtractToFolder,
    Compress,
    Encrypt,
}

impl Chore {
    const ALL: [Self; 4] = [
        Self::ExtractHere,
        Self::ExtractToFolder,
        Self::Compress,
        Self::Encrypt,
    ];

    fn argument(self) -> &'static str {
        match self {
            Self::ExtractHere => "extract-here",
            Self::ExtractToFolder => "extract-to-folder",
            Self::Compress => "compress",
            Self::Encrypt => "encrypt",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ExtractHere => "Extract here",
            Self::ExtractToFolder => "Extract to a new folder",
            Self::Compress => "Compress to .tar.zst",
            Self::Encrypt => "Compress and encrypt",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::ExtractHere | Self::ExtractToFolder => "archive-extract",
            Self::Compress => "archive-insert",
            Self::Encrypt => "document-encrypt",
        }
    }

    fn extracts(self) -> bool {
        matches!(self, Self::ExtractHere | Self::ExtractToFolder)
    }
}

/// In every file that xc puts into a menu. A file without it is somebody else's.
const MARK: &str = "Made by xc desktop install";

const TYPES: &[&str] = &[
    "application/zip",
    "application/x-7z-compressed",
    "application/vnd.rar",
    "application/x-tar",
    "application/x-compressed-tar",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2-compressed-tar",
    "application/x-xz-compressed-tar",
    "application/x-zstd-compressed-tar",
    "application/x-lz4-compressed-tar",
    "application/x-lzma-compressed-tar",
    "application/x-lzip-compressed-tar",
    "application/vnd.ms-cab-compressed",
    "application/x-lha",
    "application/x-cpio",
    "application/x-xar",
    "application/x-age-encryption",
];

const HANDLER: &str = "xc-open.desktop";
const REPLACED: &str = "X-XC-Replaced=";

pub(crate) fn run(action: Action) -> Result<i32> {
    let mut out = stdout::stdout();
    match action {
        Action::Install {
            mut managers,
            open_archives,
        } => {
            if open_archives && cfg!(target_os = "macos") {
                return Err(Error::invalid_request(
                    "--open-archives works on Linux only; on a Mac, choose the program in Finder with \
                     Get Info, Open with",
                ));
            }
            if managers.is_empty() {
                managers = if cfg!(target_os = "macos") {
                    vec![Manager::Finder]
                } else {
                    vec![Manager::Dolphin, Manager::Nautilus]
                };
            }
            let home = Home::find()?;
            let program = std::env::current_exe().context("finding the xc program")?;
            let program = program
                .to_str()
                .ok_or_else(|| Error::invalid_request("the path of xc is not UTF-8"))?;
            for manager in managers {
                for menu in menus(manager, &home, program) {
                    menu.write()?;
                    writeln!(out, "added    {}", menu.place.display())?;
                }
            }
            if open_archives {
                open_with_xc(&home, program, &mut out)?;
            }
            Ok(0)
        }
        Action::Remove => {
            let home = Home::find()?;
            let mut removed = 0;
            stop_opening(&home, &mut out)?;
            for manager in [Manager::Finder, Manager::Dolphin, Manager::Nautilus] {
                for menu in menus(manager, &home, "xc") {
                    if menu.remove()? {
                        writeln!(out, "removed  {}", menu.place.display())?;
                        removed += 1;
                    }
                }
            }
            if removed == 0 {
                writeln!(out, "xc is in no menu")?;
            }
            Ok(0)
        }
        Action::Run { chore, files } => {
            let failed = if chore.extracts() {
                let mut failed = false;
                for file in &files {
                    failed |= !extract(chore, file)?;
                }
                failed
            } else {
                !compress(chore, &files)?
            };
            Ok(i32::from(failed))
        }
    }
}

struct Home {
    home: PathBuf,
    data: PathBuf,
}

impl Home {
    fn find() -> Result<Self> {
        let absolute = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = absolute("HOME").ok_or_else(|| Error::invalid_request("HOME is not set"))?;
        let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        Ok(Self { home, data })
    }
}

/// Something in a menu: a file, or a folder with files.
struct Menu {
    place: PathBuf,
    /// The files in it, or one with an empty name.
    files: Vec<(&'static str, String)>,
    executable: bool,
}

impl Menu {
    fn path(&self, name: &str) -> PathBuf {
        if name.is_empty() {
            self.place.clone()
        } else {
            self.place.join(name)
        }
    }

    /// Whether it exists. Something else of that name is an error.
    fn exists(&self) -> Result<bool> {
        if self.place.symlink_metadata().is_err() {
            return Ok(false);
        }
        let ours = self.files.iter().any(|(name, _)| {
            fs::read(self.path(name))
                .is_ok_and(|data| data.windows(MARK.len()).any(|part| part == MARK.as_bytes()))
        });
        if ours {
            Ok(true)
        } else {
            let place = self.place.display();
            Err(Error::invalid_request(format!(
                "{place} is not from xc; move it away first"
            )))
        }
    }

    fn write(&self) -> Result<()> {
        self.exists()?;
        for (name, text) in &self.files {
            let path = self.path(name);
            let folder = path.parent().expect("a menu file is in a folder");
            fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(text.as_bytes())?;
            let mode = if self.executable { 0o755 } else { 0o644 };
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
            file.persist(&path)
                .map_err(|error| error.error)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        Ok(())
    }

    fn remove(&self) -> Result<bool> {
        // Another file of that name is left alone.
        if !self.exists().unwrap_or(false) {
            return Ok(false);
        }
        for (name, _) in &self.files {
            match fs::remove_file(self.path(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        // The folders of a Quick Action, if nothing else is in them.
        let _ = fs::remove_dir(self.place.join("Contents"));
        let _ = fs::remove_dir(&self.place);
        Ok(true)
    }
}

fn menus(manager: Manager, home: &Home, program: &str) -> Vec<Menu> {
    match manager {
        Manager::Dolphin => {
            let folder = home.data.join("kio/servicemenus");
            [true, false]
                .map(|extracts| Menu {
                    place: folder.join(if extracts {
                        "xc-extract.desktop"
                    } else {
                        "xc-compress.desktop"
                    }),
                    files: vec![("", service_menu(program, extracts))],
                    // KDE runs what a service menu says only when it is executable.
                    executable: true,
                })
                .into()
        }
        Manager::Nautilus => {
            let folder = home.data.join("nautilus/scripts");
            Chore::ALL
                .map(|chore| Menu {
                    place: folder.join(format!("{} (xc)", chore.label())),
                    files: vec![("", script(program, chore))],
                    executable: true,
                })
                .into()
        }
        Manager::Finder => Chore::ALL
            .map(|chore| Menu {
                place: home
                    .home
                    .join("Library/Services")
                    .join(format!("{} (xc).workflow", chore.label())),
                files: vec![
                    ("Contents/Info.plist", quick_action(chore)),
                    ("Contents/document.wflow", workflow(program, chore)),
                ],
                executable: false,
            })
            .into(),
    }
}

/// `text` as one word of a shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn script(program: &str, chore: Chore) -> String {
    format!(
        "#!/bin/sh\n# {MARK}\nexec {} desktop run {} -- \"$@\"\n",
        quoted(program),
        chore.argument()
    )
}

/// `text` as one argument of an Exec line, which has quotes of its own inside a string that has
/// escapes too.
fn exec_word(text: &str) -> String {
    let mut word = String::from("\"");
    for char in text.chars() {
        match char {
            '\\' => word.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                word.push_str(r"\\");
                word.push(char);
            }
            '%' => word.push_str("%%"),
            _ => word.push(char),
        }
    }
    word.push('"');
    word
}

fn service_menu(program: &str, extracts: bool) -> String {
    let chores = Chore::ALL.into_iter().filter(|c| c.extracts() == extracts);
    let names: String = chores
        .clone()
        .map(|c| format!("{};", c.argument()))
        .collect();
    let types = if extracts {
        TYPES.join(";")
    } else {
        "all/all".to_owned()
    };
    let mut text = format!(
        "[Desktop Entry]\n# {MARK}\nType=Service\nMimeType={types};\nActions={names}\n\
         X-KDE-Submenu=xc\n"
    );
    let program = exec_word(program);
    for chore in chores {
        let (argument, label, icon) = (chore.argument(), chore.label(), chore.icon());
        text += &format!(
            "\n[Desktop Action {argument}]\nName={label}\nIcon={icon}\n\
             Exec={program} desktop run {argument} -- %F\n"
        );
    }
    text
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const PLIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
    \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n";

fn quick_action(chore: Chore) -> String {
    let label = xml(chore.label());
    let types = if chore.extracts() {
        "<string>public.archive</string><string>public.data</string>"
    } else {
        "<string>public.item</string>"
    };
    format!(
        "{PLIST}<!-- {MARK} -->\n<plist version=\"1.0\"><dict>\n\
         <key>NSServices</key><array><dict>\n\
         <key>NSMenuItem</key><dict><key>default</key><string>{label} (xc)</string></dict>\n\
         <key>NSMessage</key><string>runWorkflowAsService</string>\n\
         <key>NSRequiredContext</key><dict><key>NSApplicationIdentifier</key>\
         <string>com.apple.finder</string></dict>\n\
         <key>NSSendFileTypes</key><array>{types}</array>\n\
         </dict></array>\n</dict></plist>\n"
    )
}

/// An Automator workflow with one action, a shell script that gets the files as arguments.
fn workflow(program: &str, chore: Chore) -> String {
    let command = xml(&format!(
        "exec {} desktop run {} -- \"$@\"",
        quoted(program),
        chore.argument()
    ));
    format!(
        "{PLIST}<!-- {MARK} -->\n<plist version=\"1.0\"><dict>\n\
         <key>AMApplicationVersion</key><string>2.10</string>\n\
         <key>AMDocumentVersion</key><string>2</string>\n\
         <key>actions</key><array><dict><key>action</key><dict>\n\
         <key>AMAccepts</key><dict><key>Container</key><string>List</string>\
         <key>Optional</key><true/><key>Types</key><array>\
         <string>com.apple.cocoa.string</string></array></dict>\n\
         <key>AMActionVersion</key><string>2.0.3</string>\n\
         <key>AMProvides</key><dict><key>Container</key><string>List</string>\
         <key>Types</key><array><string>com.apple.cocoa.string</string></array></dict>\n\
         <key>ActionBundlePath</key>\
         <string>/System/Library/Automator/Run Shell Script.action</string>\n\
         <key>ActionName</key><string>Run Shell Script</string>\n\
         <key>ActionParameters</key><dict>\
         <key>COMMAND_STRING</key><string>{command}</string>\
         <key>CheckedForUserDefaultShell</key><true/>\
         <key>inputMethod</key><integer>1</integer>\
         <key>shell</key><string>/bin/sh</string>\
         <key>source</key><string></string></dict>\n\
         <key>BundleIdentifier</key><string>com.apple.RunShellScript</string>\n\
         <key>CFBundleVersion</key><string>2.0.3</string>\n\
         <key>Class Name</key><string>RunShellScriptAction</string>\n\
         </dict></dict></array>\n\
         <key>connectors</key><dict/>\n\
         <key>workflowMetaData</key><dict>\
         <key>serviceInputTypeIdentifier</key>\
         <string>com.apple.Automator.fileSystemObject</string>\
         <key>serviceOutputTypeIdentifier</key><string>com.apple.Automator.nothing</string>\
         <key>serviceApplicationBundleID</key><string>com.apple.finder</string>\
         <key>workflowTypeIdentifier</key>\
         <string>com.apple.Automator.servicesMenu</string></dict>\n\
         </dict></plist>\n"
    )
}

/// What opens files of the type `mime`, as its .desktop file.
fn opener(mime: &str) -> Option<String> {
    let xdg = program("xdg-mime")?;
    let output = Command::new(xdg)
        .args(["query", "default", mime])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn set_opener(handler: &str, types: &[&str]) -> Result<()> {
    let xdg = program("xdg-mime").ok_or_else(|| {
        Error::invalid_request("xdg-mime, from xdg-utils, is needed to change what opens archives")
    })?;
    let mut command = Command::new(xdg);
    command.arg("default").arg(handler).args(types);
    if command.stdin(Stdio::null()).status()?.success() {
        Ok(())
    } else {
        Err(Error::invalid_request(
            "xdg-mime could not set what opens archives",
        ))
    }
}

fn handler_file(home: &Home, program: &str, replaced: &[(String, String)]) -> Menu {
    let replaced: String = replaced
        .iter()
        .map(|(mime, name)| format!("{mime}={name};"))
        .collect();
    let types = TYPES.join(";");
    let program = exec_word(program);
    Menu {
        place: home.data.join("applications").join(HANDLER),
        files: vec![(
            "",
            format!(
                "[Desktop Entry]\n# {MARK}\nType=Application\nName=Extract with xc\n\
                 Icon=archive-extract\nNoDisplay=true\nMimeType={types};\n{REPLACED}{replaced}\n\
                 Exec={program} desktop run extract-here -- %F\n"
            ),
        )],
        executable: false,
    }
}

/// What opened each type before xc did, as the .desktop file says.
fn replaced(menu: &Menu) -> Vec<(String, String)> {
    let text = fs::read_to_string(&menu.place).unwrap_or_default();
    let line = text.lines().find_map(|line| line.strip_prefix(REPLACED));
    line.unwrap_or_default()
        .split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(mime, name)| (mime.to_owned(), name.to_owned()))
        .collect()
}

fn open_with_xc(home: &Home, program: &str, out: &mut dyn Write) -> Result<()> {
    let menu = handler_file(home, program, &[]);
    let mut before = if menu.exists()? {
        replaced(&menu)
    } else {
        Vec::new()
    };
    for mime in TYPES {
        if let Some(name) = opener(mime).filter(|name| name != HANDLER) {
            before.retain(|(known, _)| known != mime);
            writeln!(out, "replaced {name} for {mime}")?;
            before.push(((*mime).to_owned(), name));
        }
    }
    let menu = handler_file(home, program, &before);
    menu.write()?;
    set_opener(HANDLER, TYPES)?;
    writeln!(out, "added    {}", menu.place.display())?;
    Ok(())
}

fn stop_opening(home: &Home, out: &mut dyn Write) -> Result<()> {
    let menu = handler_file(home, "xc", &[]);
    if !menu.exists().unwrap_or(false) {
        return Ok(());
    }
    for (mime, name) in replaced(&menu) {
        // Somebody can have chosen another program since.
        if opener(&mime).as_deref() == Some(HANDLER) {
            set_opener(&name, &[&mime])?;
            writeln!(out, "restored {name} for {mime}")?;
        }
    }
    menu.remove()?;
    writeln!(out, "removed  {}", menu.place.display())?;
    Ok(())
}

/// Where the program `name` is. A file manager's PATH can be very short.
fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from))
        .map(|folder| folder.join(name))
        .find(|file| {
            fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Run AppleScript lines with `arguments`, which are never part of the script.
fn osascript(lines: &[&str], arguments: &[&str]) -> Option<Command> {
    let mut command = Command::new(program("osascript")?);
    for line in lines {
        command.args(["-e", line]);
    }
    // After --, an argument can start with a dash.
    command.arg("--").args(arguments).stdin(Stdio::null());
    Some(command)
}

/// Notifications about one job.
struct Notifier {
    title: String,
    started: Instant,
    shown: Option<Instant>,
    /// What replaces the last notification, on Linux.
    id: Option<String>,
}

impl Notifier {
    fn new(title: String) -> Self {
        Self {
            title,
            started: Instant::now(),
            shown: None,
            id: None,
        }
    }

    /// Show how far the job is, unless it is quick. macOS can't change a notification, so there
    /// it is shown once.
    fn progress(&mut self, percent: Option<u64>) {
        let now = Instant::now();
        let due = match self.shown {
            None => now - self.started > Duration::from_secs(2),
            Some(last) => cfg!(target_os = "linux") && now - last > Duration::from_secs(1),
        };
        if due {
            self.shown = Some(now);
            let body = percent.map_or("Working…".to_owned(), |percent| format!("{percent}%"));
            self.show(&body, percent, false);
        }
    }

    fn done(&mut self, body: &str) {
        self.show(body, None, false);
    }

    fn failed(&mut self, body: &str) {
        self.show(body, None, true);
    }

    fn show(&mut self, body: &str, percent: Option<u64>, failed: bool) {
        // For the log of the session, and for a system that shows no notifications.
        eprintln!("xc: {}: {body}", self.title);
        if cfg!(target_os = "macos") && !failed {
            let script = [
                "on run argv",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "end run",
            ];
            if let Some(mut command) = osascript(&script, &[&self.title, body]) {
                let _ = command.stdout(Stdio::null()).status();
            }
        } else if cfg!(target_os = "macos") {
            // A notification can be missed.
            let script = [
                "on run argv",
                "display alert (item 1 of argv) message (item 2 of argv) as critical \
                 giving up after 120",
                "end run",
            ];
            if let Some(mut command) = osascript(&script, &[&self.title, body]) {
                let _ = command.stdout(Stdio::null()).status();
            }
        } else if let Some(notify) = program("notify-send") {
            let mut command = Command::new(notify);
            command.args(["--app-name=xc", "--icon=package-x-generic", "--print-id"]);
            if let Some(id) = &self.id {
                command.arg(format!("--replace-id={id}"));
            }
            if let Some(percent) = percent {
                command.arg(format!("--hint=int:value:{percent}"));
            }
            if failed {
                command.arg("--urgency=critical");
            }
            command.args(["--", &self.title]);
            // The body can have markup.
            command.arg(xml(body)).stdin(Stdio::null());
            if let Ok(output) = command.output()
                && let Ok(id) = String::from_utf8(output.stdout)
                && id.trim().parse::<u32>().is_ok()
            {
                self.id = Some(id.trim().to_owned());
            }
        }
    }
}

/// Ask for a password in a dialog. None when it was closed.
fn ask(text: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let mut command = if cfg!(target_os = "macos") {
        let script = [
            "on run argv",
            "return text returned of (display dialog (item 1 of argv) default answer \"\" \
             with title \"xc\" with hidden answer)",
            "end run",
        ];
        osascript(&script, &[text])
    } else {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| name.contains("KDE"));
        let kdialog = || {
            let mut command = Command::new(program("kdialog")?);
            command.args(["--title", "xc", "--password", text]);
            Some(command)
        };
        let zenity = || {
            let mut command = Command::new(program("zenity")?);
            command.args(["--password", &format!("--title={text}")]);
            Some(command)
        };
        if kde {
            kdialog().or_else(zenity)
        } else {
            zenity().or_else(kdialog)
        }
    }
    .ok_or_else(|| {
        Error::invalid_request("no program here can ask for a password; install zenity or kdialog")
    })?;
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    let mut answer = Zeroizing::new(output.stdout);
    if !output.status.success() {
        return Ok(None);
    }
    if answer.last() == Some(&b'\n') {
        answer.pop();
    }
    Ok((!answer.is_empty()).then_some(answer))
}

/// How a run of xc ended.
struct Outcome {
    /// The error's code and what it says.
    error: Option<(String, String)>,
    /// Where the files went, as xc says it.
    into: Option<String>,
}

/// Run xc in `folder` with `args`, and show how far it is.
fn job(
    folder: &Path,
    args: &[OsString],
    password: Option<&[u8]>,
    notifier: &mut Notifier,
) -> Result<Outcome> {
    let mut command = Command::new(std::env::current_exe()?);
    command.current_dir(folder).arg(&args[0]);
    command.args(["--progress=json"]);
    if password.is_some() {
        command.args(["--password-fd", "0"]);
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    let mut child: Child = command
        .args(&args[1..])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(password) = password {
        let mut pipe = child.stdin.take().expect("it is piped");
        // xc can end before it reads it.
        let _ = pipe.write_all(password);
    }
    let mut outcome = Outcome {
        error: None,
        into: None,
    };
    let events = BufReader::new(child.stderr.take().expect("it is piped"));
    for line in events.split(b'\n') {
        let Ok(event) = serde_json::from_slice::<serde_json::Value>(&line?) else {
            continue;
        };
        let text = |name: &str| event[name].as_str().unwrap_or_default().to_owned();
        match event["type"].as_str() {
            Some("progress") => {
                if let Some(into) = event["context"]
                    .as_str()
                    .and_then(|c| c.strip_prefix("into "))
                {
                    outcome.into = Some(into.trim_end_matches('/').to_owned());
                }
                let total = event["bytes_total"].as_u64().filter(|total| *total > 0);
                let done = event["input_bytes"].as_u64().unwrap_or(0);
                notifier.progress(total.map(|total| done.min(total).saturating_mul(100) / total));
            }
            Some("error") => outcome.error = Some((text("code"), text("message"))),
            _ => {}
        }
    }
    let status = child.wait()?;
    if status.success() {
        outcome.error = None;
    } else if outcome.error.is_none() {
        outcome.error = Some((String::new(), format!("xc ended with {status}")));
    }
    Ok(outcome)
}

/// `stem` and `end`, with a number between them if something has that name in `folder`.
fn free_name(folder: &Path, stem: &OsStr, end: &str) -> OsString {
    let mut number = 1;
    loop {
        let mut name = stem.to_owned();
        if number > 1 {
            name.push(format!(" {number}"));
        }
        name.push(end);
        if folder.join(&name).symlink_metadata().is_err() {
            return name;
        }
        number += 1;
    }
}

/// The folder a file is in, and its name.
fn place(file: &Path) -> Result<(PathBuf, OsString)> {
    let file = std::path::absolute(file)?;
    let name = file.file_name();
    let name = name.ok_or_else(|| Error::invalid_request("that is not a file"))?;
    Ok((file.parent().unwrap_or(&file).to_owned(), name.to_owned()))
}

fn extract(chore: Chore, file: &Path) -> Result<bool> {
    let (folder, name) = place(file)?;
    let shown = name.to_string_lossy().into_owned();
    let mut notifier = Notifier::new(format!("Extracting {shown}"));
    let new_folder = || free_name(&folder, &xc_core::job::archive_stem(Path::new(&name)), "");
    let mut destination = (chore == Chore::ExtractToFolder).then(new_folder);
    let mut password: Option<Zeroizing<Vec<u8>>> = None;
    let mut asked = 0;
    loop {
        let mut args: Vec<OsString> = vec!["extract".into()];
        if let Some(destination) = &destination {
            // A name can start with a dash.
            args.extend(["-C".into(), Path::new(".").join(destination).into()]);
        }
        args.extend(["--".into(), Path::new(".").join(&name).into()]);
        let password_now = password.as_ref().map(|password| password.as_slice());
        let outcome = job(&folder, &args, password_now, &mut notifier)?;
        let Some((code, message)) = outcome.error else {
            let into = destination
                .map(|name| name.to_string_lossy().into_owned())
                .or(outcome.into);
            notifier.done(&match into {
                Some(into) if into != "." => format!("Extracted into {into}"),
                _ => "Extracted".to_owned(),
            });
            return Ok(true);
        };
        match code.as_str() {
            "password_required" | "wrong_password" if asked < 3 => {
                let again = if password.is_some() {
                    "That was not the password. "
                } else {
                    ""
                };
                asked += 1;
                password = ask(&format!("{again}Password for {shown}:"))?;
                if password.is_none() {
                    return Ok(false);
                }
            }
            // Something of that name is there. Nothing is replaced from a menu.
            "conflict" if destination.is_none() => destination = Some(new_folder()),
            _ => {
                notifier.failed(&message);
                return Ok(false);
            }
        }
    }
}

fn compress(chore: Chore, files: &[PathBuf]) -> Result<bool> {
    let places = files
        .iter()
        .map(|file| place(file))
        .collect::<Result<Vec<_>>>()?;
    let (folder, first) = places[0].clone();
    if places.iter().any(|(other, _)| *other != folder) {
        return Err(Error::invalid_request("the files are not in one folder"));
    }
    let name = match (places.len(), folder.file_name()) {
        (1, _) => first,
        (_, Some(name)) => name.to_owned(),
        _ => "Archive".into(),
    };
    let end = if chore == Chore::Encrypt {
        ".tar.zst.age"
    } else {
        ".tar.zst"
    };
    let archive = free_name(&folder, &name, end);
    let shown = archive.to_string_lossy().into_owned();
    let mut notifier = Notifier::new(format!("Writing {shown}"));
    let mut args: Vec<OsString> = vec!["create".into(), "--".into()];
    args.push(Path::new(".").join(&archive).into());
    args.extend(
        places
            .into_iter()
            .map(|(_, name)| Path::new(".").join(name).into()),
    );
    let mut password: Option<Zeroizing<Vec<u8>>> = None;
    let mut asked = 0;
    loop {
        let password_now = password.as_ref().map(|password| password.as_slice());
        let outcome = job(&folder, &args, password_now, &mut notifier)?;
        let Some((code, message)) = outcome.error else {
            notifier.done("Done");
            return Ok(true);
        };
        // Without recipients in the settings, it needs a password, and it refuses a weak one.
        if chore != Chore::Encrypt || code != "invalid_request" || asked == 3 {
            notifier.failed(&message);
            return Ok(false);
        }
        let why = if password.is_some() {
            format!("{message}\n\n")
        } else {
            String::new()
        };
        asked += 1;
        password = ask(&format!("{why}New password for {shown}:"))?;
        let Some(first) = &password else {
            return Ok(false);
        };
        let Some(second) = ask("The same password again:")? else {
            return Ok(false);
        };
        if **first != *second {
            notifier.failed("The two passwords differ. Nothing was written.");
            return Ok(false);
        }
    }
}
