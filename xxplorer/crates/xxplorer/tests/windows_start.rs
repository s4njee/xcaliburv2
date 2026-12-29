//! The app on a real Windows desktop: it opens a window, and a later start hands over what it
//! was asked to open (WIN-S01). It has a pipe of its own and shows folders made for the test.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, thread};

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetPixel, ReleaseDC, SRCCOPY,
    ScreenToClient, SelectObject,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardSequenceNumber,
    OpenClipboard,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    SendInput, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_F3, VK_F5, VK_F6,
    VK_F10, VK_F11, VK_HOME, VK_LEFT, VK_MENU, VK_OEM_1, VK_OEM_MINUS, VK_OEM_PERIOD, VK_RETURN,
    VK_SHIFT, VK_SPACE, VK_TAB, mouse_event,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOTOWNER, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow,
    GetSystemMetrics, GetTitleBarInfo, GetWindowTextW, GetWindowThreadProcessId, HTCAPTION,
    HWND_BROADCAST, HWND_TOPMOST, IsWindowVisible, IsZoomed, PostMessageW, SM_CXSCREEN,
    SMTO_ABORTIFHUNG, SPI_GETHIGHCONTRAST, SPI_SETHIGHCONTRAST, SPIF_SENDCHANGE, SWP_NOACTIVATE,
    SendMessageTimeoutW, SetCursorPos, SetForegroundWindow, SetWindowPos, SystemParametersInfoW,
    TITLEBARINFO, WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_NCHITTEST, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WindowFromPoint,
};
use windows_sys::core::BOOL;
use xx_core::session::SessionStore;
use xx_sys::windows_app::{Instance, Service};
use xx_winapi::known_folders::KnownFolder;
use xx_winapi::{taskbar, virtual_files};

#[path = "support/browser_drag.rs"]
mod browser_drag;
#[path = "support/display_dpi.rs"]
mod display_dpi;
#[path = "support/screen_reader.rs"]
mod screen_reader;

struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until<T>(what: &str, limit: u64, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = look() {
            println!("{what}: {} ms", start.elapsed().as_millis());
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(limit), "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A picture of the screen, into the folder `XXPLORER_TEST_SHOTS` names.
fn picture(name: &str) {
    picture_bounds(name, None);
}

fn picture_bounds(name: &str, bounds: Option<RECT>) {
    let Some(folder) = std::env::var_os("XXPLORER_TEST_SHOTS") else {
        return;
    };
    fs::create_dir_all(&folder).unwrap();
    thread::sleep(Duration::from_secs(2));
    let script = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
        $b = if ($env:SHOT_RECT) { \
            $xywh = $env:SHOT_RECT.Split(',').ForEach({ [int]$_ }); \
            [Drawing.Rectangle]::new($xywh[0],$xywh[1],$xywh[2],$xywh[3]) \
        } else { [Windows.Forms.SystemInformation]::VirtualScreen }; \
        $i = New-Object Drawing.Bitmap $b.Width, $b.Height; \
        [Drawing.Graphics]::FromImage($i).CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size); \
        $i.Save($env:SHOT)";
    let mut command = Command::new("powershell");
    command
        .args(["-NoProfile", "-Command", script])
        .env("SHOT", Path::new(&folder).join(format!("{name}.png")))
        .env_remove("SHOT_RECT");
    if let Some(rect) = bounds {
        command.env(
            "SHOT_RECT",
            format!(
                "{},{},{},{}",
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top
            ),
        );
    }
    let taken = command.status();
    if bounds.is_some() {
        assert!(
            taken.as_ref().is_ok_and(|status| status.success()),
            "picture {name}: {taken:?}"
        );
    }
    println!("picture {name}: {taken:?}");
}

#[test]
#[ignore = "opens windows"]
fn a_second_start_shows_its_folder_in_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (first, next) = (root.join("first"), root.join("next one"));
    fs::create_dir(&first).unwrap();
    fs::create_dir(&next).unwrap();
    for name in ["a.txt", "b #2.txt"] {
        fs::write(next.join(name), "text").unwrap();
    }
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let pipe = Instance::for_test(Service::Browser, key).unwrap();
    let start = || {
        let mut app = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
        app.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .stdout(Stdio::null());
        app
    };
    let mut app = App(start().arg(&first).spawn().unwrap());
    let shown = |line: String| {
        pipe.locations()
            .ok()
            .is_some_and(|lines| lines.contains(&line))
            .then_some(())
    };
    let folder = format!("{}\t0", first.display());
    until("The first window", 40, || {
        assert!(app.0.try_wait().unwrap().is_none(), "it ended");
        shown(folder.clone())
    });

    let file = next.join("b #2.txt");
    let mut second = App(start().arg("--select").arg(&file).spawn().unwrap());
    let ended = until("The second start", 15, || second.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    let chosen = format!("{}\t2\t{}", next.display(), file.display());
    until("Its folder in the first", 15, || shown(chosen.clone()));
    picture("folder");
    let home = xx_core::paths::home();
    assert!(start().arg(&home).status().unwrap().success());
    until("The home folder", 15, || {
        let lines = pipe.locations().ok()?;
        lines[0]
            .starts_with(&format!("{}\t", home.display()))
            .then_some(())
    });
    picture("home");
    assert!(
        start()
            .arg("--select")
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    until("The folder again", 15, || shown(chosen.clone()));

    let uri = url::Url::from_file_path(&file).unwrap();
    let new = start()
        .args(["--new-window", "--select", uri.as_str()])
        .status();
    assert!(new.unwrap().success());
    until("A second window", 15, || {
        let lines = pipe.locations().ok()?;
        (lines == [chosen.clone(), chosen.clone()]).then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());

    // A device is not a folder: refused, and nothing is handed over.
    let refused = start().arg(r"\\.\PhysicalDrive0").status().unwrap();
    assert_eq!(refused.code(), Some(2));
    assert_eq!(pipe.locations().unwrap().len(), 2);
}

/// The process's visible windows and their titles, the front one first.
fn windows_of(process: u32) -> Vec<(HWND, String)> {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the list below, which outlives EnumWindows.
        unsafe { (*(found as *mut Vec<HWND>)).push(window) };
        1
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: `add` gets the list while it is alive, and the buffers are as long as said.
    unsafe {
        EnumWindows(Some(add), &raw mut all as LPARAM);
        (all.into_iter())
            .filter_map(|window| {
                let mut owner = 0;
                GetWindowThreadProcessId(window, &mut owner);
                let mut title = [0; 200];
                let length = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
                (owner == process && IsWindowVisible(window) != 0 && length > 0)
                    .then(|| (window, String::from_utf16_lossy(&title[..length as usize])))
            })
            .collect()
    }
}

fn button(flags: u32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    // SAFETY: one input of the size given.
    assert_eq!(
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) },
        1
    );
}

const LEFT: [u32; 2] = [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP];
const RIGHT: [u32; 2] = [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP];

/// From a point in the window on the left to the free part of the one on the right.
fn drag(from: (i32, i32), [down, up]: [u32; 2], what: &str) {
    drag_to(from, (902, 454), [down, up], what);
}

fn drag_to(from: (i32, i32), to: (i32, i32), [down, up]: [u32; 2], what: &str) {
    let point = |x, y| {
        // SAFETY: it only moves the pointer.
        unsafe { SetCursorPos(x, y) };
        thread::sleep(Duration::from_millis(60));
    };
    point(from.0, from.1);
    button(down);
    for step in 0..=32 {
        let part = |from: i32, to: i32| from + (to - from) * step / 32;
        point(part(from.0, to.0), part(from.1, to.1));
    }
    picture(what);
    point(to.0, to.1);
    button(up);
}

/// WIN-D02 and WIN-D04, with a real browser and a loopback-only upload.
#[test]
#[ignore = "opens windows and moves the pointer"]
fn files_are_dragged_to_a_browser_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("Browser drag files");
    fs::create_dir(&folder).unwrap();
    let (name, payload) = ("café upload.txt", b"XXplorer browser upload\r\n");
    fs::write(folder.join(name), payload).unwrap();
    let site = browser_drag::Site::start().unwrap();
    let browser = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|programs| Path::new(&programs).join("Google/Chrome/Application/chrome.exe"))
        .find(|path| path.is_file())
        .expect("Google Chrome is needed for the Windows browser drag test");
    let mut profile = std::ffi::OsString::from("--user-data-dir=");
    profile.push(root.join("browser profile"));
    let web = App(Command::new(browser)
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--force-renderer-accessibility",
        ])
        .arg(profile)
        .arg(format!("--app={}", site.url))
        .stdout(Stdio::null())
        .spawn()
        .unwrap());
    let web_window = until("The browser fixture window", 45, || {
        windows_of(web.0.id())
            .into_iter()
            .find(|(_, title)| title.starts_with("XXplorer browser drag fixture"))
            .map(|(window, _)| window)
    });

    let windows = Windows::new();
    let jobs = root.join("jobs");
    let mut command = windows.command(&[]);
    let app = with_the_keyboard_from(command.env("XXPLORER_WINDOWS_TEST_JOBS", &jobs), &folder);
    let mouse = Mouse::new(&app);
    // SAFETY: this only queries the primary screen width.
    let screen_width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    assert!(
        screen_width >= 1024,
        "The browser drag test needs a 1024 px wide desktop"
    );
    let browser_left = (screen_width - 700).min(450);
    // SAFETY: both handles are of windows started for this fixture.
    assert_ne!(
        unsafe {
            SetWindowPos(
                web_window,
                HWND_TOPMOST,
                browser_left,
                42,
                700,
                610,
                SWP_NOACTIVATE,
            )
        },
        0
    );
    assert_ne!(
        unsafe { SetWindowPos(mouse.window, HWND_TOPMOST, 0, 0, 710, 610, 0) },
        0
    );
    let click_browser = || {
        // Click the fixture title bar to activate Chrome without touching its contents.
        click(browser_left + 470, 66);
        until("Chrome has focus", 5, || {
            // SAFETY: no arguments.
            (unsafe { GetForegroundWindow() } == web_window).then_some(())
        });
    };
    let browser_node = |label| {
        until(label, 15, || {
            mouse
                .reader
                .read(web_window)
                .into_iter()
                .find(|node| node.name == label && node.at.0 > 710)
                .map(|node| node.at)
        })
    };
    click_browser();
    let target = browser_node("Upload target");
    click(260, 430);
    // SAFETY: no arguments.
    assert_eq!(unsafe { GetForegroundWindow() }, mouse.window);
    let source = until("The file name cell", 10, || {
        mouse.reader.middle(mouse.window, "item", name)
    });
    let at_window = |point: (i32, i32)| {
        // SAFETY: the point is passed by value and neither call keeps the handle.
        unsafe {
            GetAncestor(
                WindowFromPoint(POINT {
                    x: point.0,
                    y: point.1,
                }),
                GA_ROOTOWNER,
            )
        }
    };
    assert_eq!(at_window(source), mouse.window, "source at {source:?}");
    let assert_browser_at = |point| {
        let mut owner = 0;
        // SAFETY: the output is writable and the handle is only queried.
        unsafe { GetWindowThreadProcessId(at_window(point), &mut owner) };
        assert_eq!(owner, web.0.id(), "Chrome is covered at {point:?}");
    };
    assert_browser_at(target);
    println!("Dragging the file from {source:?} to {target:?}");
    drag_to(source, target, LEFT, "file dragged to browser");
    let received = site
        .uploads
        .recv_timeout(Duration::from_secs(15))
        .expect("No upload reached the loopback fixture");
    assert_eq!(received.name, name);
    assert_eq!(received.bytes, payload);
    assert_eq!(received.effect, "copy");
    assert_eq!(fs::read(folder.join(name)).unwrap(), payload);
    println!(
        "Chrome uploaded the original bytes with drop effect {}",
        received.effect
    );

    // SAFETY: the test browser window is still live.
    unsafe { SetWindowPos(web_window, HWND_TOPMOST, browser_left, 42, 700, 610, 0) };
    click_browser();
    let image = browser_node("Image to drag");
    let destination = (284, 440);
    assert_browser_at(image);
    assert_eq!(at_window(destination), mouse.window, "image destination");
    drag_to(
        image,
        destination,
        LEFT,
        "browser image dragged to xxplorer",
    );
    let dropped = until(
        "The browser-generated image was written as a file",
        20,
        || {
            fs::read_dir(&folder).unwrap().flatten().find_map(|entry| {
                let path = entry.path();
                if !path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
                {
                    return None;
                }
                let bytes = fs::read(&path).ok()?;
                (bytes.len() >= 33).then_some(bytes)
            })
        },
    );
    assert_eq!(&dropped[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&dropped[12..16], b"IHDR");
    assert_eq!(&dropped[16..24], &[0, 0, 0, 24, 0, 0, 0, 18]);
    assert!(fs::read_dir(jobs).unwrap().flatten().any(|job| {
        job.file_name()
            .to_string_lossy()
            .ends_with(".windows-v1.jsonl")
    }));
}

/// Dragged out of one window, dropped on another: through Windows, as to any program.
#[test]
#[ignore = "opens windows and moves the pointer"]
fn a_file_is_dragged_to_another_window() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (from, to) = (root.join("from"), root.join("to"));
    fs::create_dir(&from).unwrap();
    fs::create_dir(&to).unwrap();
    fs::write(from.join("d\u{e9}j\u{e0} vu.txt"), "text").unwrap();
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let start = || {
        let mut app = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
        app.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .stdout(Stdio::null());
        app
    };
    let app = App(start().arg(&from).spawn().unwrap());
    let process = app.0.id();
    let window = |name: &str| {
        (windows_of(process).into_iter())
            .find(|(_, title)| title.starts_with(name))
            .map(|(window, _)| window)
    };
    let source = until("The first window", 40, || window("from"));
    assert!(
        start()
            .arg("--new-window")
            .arg(&to)
            .status()
            .unwrap()
            .success()
    );
    let target = until("The second window", 15, || window("to"));
    // SAFETY: plain calls with this app's windows.
    unsafe {
        SetWindowPos(target, HWND_TOPMOST, 300, 60, 720, 600, SWP_NOACTIVATE);
        SetWindowPos(source, HWND_TOPMOST, 0, 0, 680, 600, 0);
        SetForegroundWindow(source);
    }
    thread::sleep(Duration::from_secs(3));
    picture("before the drag");
    drag((260, 133), LEFT, "during the drag");
    let name = "d\u{e9}j\u{e0} vu.txt";
    let start = Instant::now();
    while fs::read(to.join(name)).is_err() && start.elapsed() < Duration::from_secs(15) {
        thread::sleep(Duration::from_millis(100));
    }
    taskbar::show_on(process, taskbar::Progress::Part(0.6)).unwrap();
    picture("after the drag");
    assert_eq!(fs::read(to.join(name)).unwrap(), b"text");
    assert_eq!(fs::read(from.join(name)).unwrap(), b"text");
}

/// WIN-D02: a program that has its files only in memory, such as Outlook, drags them here.
#[test]
#[ignore = "opens windows and moves the pointer"]
fn files_that_are_not_on_disk_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("mail");
    fs::create_dir(&folder).unwrap();
    let mut app = with_the_keyboard(&folder);
    let (is_ready, ready) = std::sync::mpsc::channel();
    let long = vec![7; 300_000];
    let taken = thread::scope(|scope| {
        let drag = scope.spawn(|| {
            let files: [(&str, Option<&[u8]>); 3] = [
                ("Invoice \u{2600}.pdf", Some(b"paid")),
                ("Photos", None),
                ("Photos\\big.bin", Some(&long)),
            ];
            let ready = || is_ready.send(()).unwrap();
            // Over a corner of the app's window.
            virtual_files::testing::drag_out_of(&files, &[], (900, 600), ready)
        });
        ready.recv().unwrap();
        thread::sleep(Duration::from_millis(500));
        let point = |x, y| {
            // SAFETY: it only moves the pointer.
            unsafe { SetCursorPos(x, y) };
            thread::sleep(Duration::from_millis(60));
        };
        point(940, 640);
        button(MOUSEEVENTF_LEFTDOWN);
        for step in 0..=27 {
            point(940 - step * 16, 640 - step * 6);
        }
        picture("during the drop of mail");
        point(506, 476);
        button(MOUSEEVENTF_LEFTUP);
        drag.join().unwrap()
    });
    let start = Instant::now();
    let big = folder.join("Photos/big.bin");
    while !fs::read(&big).is_ok_and(|read| read == long)
        && start.elapsed() < Duration::from_secs(15)
    {
        thread::sleep(Duration::from_millis(100));
    }
    picture("after the drop of mail");
    assert!(taken.unwrap(), "nobody took them");
    assert_eq!(fs::read(big).unwrap(), long);
    assert_eq!(
        fs::read(folder.join("Invoice \u{2600}.pdf")).unwrap(),
        b"paid"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    assert!(app.0.try_wait().unwrap().is_none());
}

fn key_goes(key: u16, flags: u32) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    // SAFETY: one input of the size given.
    let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1);
}

fn press(key: u16) {
    for flags in [0, KEYEVENTF_KEYUP] {
        key_goes(key, flags);
        thread::sleep(Duration::from_millis(40));
    }
}

fn pixel(x: i32, y: i32) -> [u8; 3] {
    // SAFETY: the screen's own context, given back.
    let colour = unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let colour = GetPixel(screen, x, y);
        ReleaseDC(std::ptr::null_mut(), screen);
        colour
    };
    let [red, green, blue, _] = colour.to_le_bytes();
    [red, green, blue]
}

/// How bright a point of the screen is, as the sum of its colours.
fn brightness(x: i32, y: i32) -> u32 {
    pixel(x, y).iter().map(|&part| u32::from(part)).sum()
}

/// One file of each kind Quick Look knows, each with a first letter of its own.
fn files_to_look_at(folder: &Path) {
    let windows = std::env::var_os("SystemRoot").unwrap();
    let windows = Path::new(&windows);
    drop(xx_core::session::SessionStore::open(&folder.join("alpha.sqlite")).unwrap());
    let texts = [
        (
            "build.json",
            r#"{"name": "xxplorer", "private": true, "scripts": {"test": "cargo test"}, "size": 12.5}"#,
        ),
        (
            "cities.csv",
            "city,country,population\nTokyo,Japan,37000000\nS\u{e3}o Paulo,Brazil,22000000\n",
        ),
        (
            "docker.service",
            "[Unit]\nDescription=A container engine\n[Service]\nExecStart=/usr/bin/dockerd\nRestart=always\n",
        ),
        (
            "egg.obj",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 0 1\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n",
        ),
        ("items.yaml", "services:\n  web:\n    ports: [80, 443]\n"),
        (
            "notes.md",
            "# Release notes\n\nxxplorer **0.5** adds *Quick Look*.\n\n- Thumbnails\n- Previews\n",
        ),
        (
            "rust.rs",
            "/// Says hello.\nfn main() {\n    println!(\"hello\"); // here\n}\n",
        ),
        // Windows' own line ends and UTF-16, as Notepad and regedit write them.
        ("text.txt", "One line\r\nand another\r\n"),
    ];
    for (name, text) in texts {
        fs::write(folder.join(name), text).unwrap();
    }
    let wide: Vec<u8> = "\u{feff}[Settings]\r\nWide=Gr\u{fc}\u{df}e\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(folder.join("utf16.ini"), wide).unwrap();
    fs::copy(windows.join("Fonts/arial.ttf"), folder.join("font.ttf")).unwrap();
    fs::write(folder.join("garbage.bin"), (0..=255).collect::<Vec<u8>>()).unwrap();
    fs::copy(
        windows.join("Web/Wallpaper/Windows/img0.jpg"),
        folder.join("picture.jpg"),
    )
    .unwrap();
    // A picture that ends early: the helper gives up on it, not the app.
    let picture = fs::read(folder.join("picture.jpg")).unwrap();
    fs::write(folder.join("zbroken.jpg"), &picture[..600]).unwrap();
    let packed = Command::new("tar")
        .args(["-a", "-c", "-f", "hello.zip", "notes.md", "rust.rs"])
        .current_dir(folder)
        .status();
    assert!(packed.unwrap().success());
}

/// The app at `folder`, in the screen's corner and with the keyboard.
fn with_the_keyboard(folder: &Path) -> App {
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    with_the_keyboard_and_pipe(folder, key)
}

fn with_the_keyboard_and_pipe(folder: &Path, key: u64) -> App {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
    with_the_keyboard_from(
        command.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string()),
        folder,
    )
}

fn with_the_keyboard_from(command: &mut Command, folder: &Path) -> App {
    let name = folder.file_name().unwrap().to_str().unwrap();
    let app = App(command.stdout(Stdio::null()).arg(folder).spawn().unwrap());
    let process = app.0.id();
    let window = until("The window", 40, || {
        (windows_of(process).into_iter())
            .find(|(_, title)| title.starts_with(name))
            .map(|(window, _)| window)
    });
    // SAFETY: plain calls with this app's window.
    unsafe {
        SetWindowPos(window, HWND_TOPMOST, 0, 0, 1000, 720, 0);
    }
    thread::sleep(Duration::from_secs(3));
    // Windows lets nobody take the keyboard but the person, so click below the files.
    // SAFETY: it only moves the pointer.
    unsafe { SetCursorPos(500, 600) };
    button(MOUSEEVENTF_LEFTDOWN);
    button(MOUSEEVENTF_LEFTUP);
    until("The keyboard", 10, || {
        // SAFETY: no arguments.
        (unsafe { GetForegroundWindow() } == window).then_some(())
    });
    app
}

/// WIN-V03, as `m5-preview-tour.sh` and `rich-previews.sh` do it on Linux: Quick Look opens and
/// closes on every kind of file, and the inspector shows them. What they look like is in the
/// pictures.
#[test]
#[ignore = "opens windows and types"]
fn every_kind_of_file_is_previewed() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("previews");
    fs::create_dir(&folder).unwrap();
    files_to_look_at(&folder);
    let mut app = with_the_keyboard(&folder);
    // The sidebar's lower corner: Quick Look darkens what is behind it.
    let behind = || brightness(20, 690);
    let clear = behind();
    let mut names: Vec<String> = (fs::read_dir(&folder).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let mut wrong = Vec::new();
    for name in &names {
        press(name.as_bytes()[0].to_ascii_uppercase().into());
        // Until then a space is part of the name being typed.
        thread::sleep(Duration::from_millis(1300));
        press(VK_SPACE);
        picture(&format!("look {name}"));
        thread::sleep(Duration::from_millis(500));
        // An archive opens in the archive browser, a dialog that darkens less.
        let least = if name.ends_with(".zip") { 10 } else { 8 };
        if behind() * 10 >= clear * least {
            wrong.push(format!("{name}: Quick Look didn't open"));
        }
        press(VK_ESCAPE);
        thread::sleep(Duration::from_millis(500));
        if behind() != clear {
            wrong.push(format!("{name}: Quick Look didn't close"));
        }
        assert!(app.0.try_wait().unwrap().is_none(), "{name} ended the app");
    }
    press(VK_F11);
    for name in &names {
        press(name.as_bytes()[0].to_ascii_uppercase().into());
        thread::sleep(Duration::from_millis(1300));
        picture(&format!("inspector {name}"));
    }
    assert!(app.0.try_wait().unwrap().is_none());
    assert_eq!(wrong, Vec::<String>::new());
}

fn press_with(held: &[u16], key: u16) {
    held.iter().for_each(|&key| key_goes(key, 0));
    press(key);
    held.iter()
        .rev()
        .for_each(|&key| key_goes(key, KEYEVENTF_KEYUP));
}

fn press_with_ctrl(key: u16) {
    press_with(&[VK_CONTROL], key);
}

struct TestClipboard(u32);

impl Drop for TestClipboard {
    fn drop(&mut self) {
        // SAFETY: the clipboard stays locked between comparing its sequence and clearing it.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                if self.0 != 0 && GetClipboardSequenceNumber() == self.0 {
                    EmptyClipboard();
                }
                CloseClipboard();
            }
        }
    }
}

/// WIN-B07: an actual GPUI editor uses the desktop clipboard in both directions.
#[test]
#[ignore = "opens the app and uses the desktop keyboard and clipboard"]
fn unicode_text_is_copied_and_pasted_in_rename() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(fixture.path()).unwrap();
    let marker = folder.file_name().unwrap().to_string_lossy();
    let original = format!("日本語 Résumé 🧭 {marker}");
    let renamed = folder.join(format!("{original}.txt"));
    fs::write(folder.join(&original), b"clipboard fixture").unwrap();
    let windows = Windows::new();
    let app = with_the_keyboard_from(
        windows.command(&[]).env("XXPLORER_MULTI_INSTANCE", "1"),
        &folder,
    );
    let mouse = Mouse::new(&app);
    let active = || {
        // SAFETY: no arguments. Only send keystrokes when this test owns the keyboard.
        assert_eq!(unsafe { GetForegroundWindow() }, mouse.window);
    };
    mouse.click(&original);
    active();
    press(VK_F2);
    let editor = || {
        mouse
            .reader
            .read(mouse.window)
            .into_iter()
            .find(|node| node.name == "New name" && node.kind == "edit")
    };
    until("the rename editor contains the original name", 10, || {
        (editor()?.value == original).then_some(())
    });
    active();
    // SAFETY: these queries do not open or change the clipboard.
    let (sequence, formats) = unsafe { (GetClipboardSequenceNumber(), CountClipboardFormats()) };
    assert!(
        std::env::var_os("XXPLORER_TEST_ACCOUNT").is_some() || formats == 0,
        "the desktop clipboard already contains data"
    );
    let mut clipboard = TestClipboard(0);
    press_with_ctrl(b'A'.into());
    press_with_ctrl(b'C'.into());
    clipboard.0 = until("the Windows clipboard holds the selected name", 10, || {
        // SAFETY: the sequence lets the guard identify only the test's clipboard update.
        let copied = unsafe { GetClipboardSequenceNumber() };
        (copied != sequence && xx_winapi::clipboard::text().ok()?? == original).then_some(copied)
    });
    active();
    press(VK_DELETE);
    until("the name field is empty", 10, || {
        editor()?.value.is_empty().then_some(())
    });
    active();
    press_with_ctrl(b'V'.into());
    until("paste restored the original Unicode text", 10, || {
        (editor()?.value == original).then_some(())
    });
    active();
    press(VK_END);
    write(".txt");
    press(VK_RETURN);
    until("the file was renamed using the pasted text", 10, || {
        renamed.is_file().then_some(())
    });
    assert_eq!(fs::read(renamed).unwrap(), b"clipboard fixture");
    assert!(!folder.join(original).exists());
}

/// WIN-B07 and WIN-X01: Windows owns the native drag area and Maximize/Snap button.
#[test]
#[ignore = "opens a Windows desktop window"]
fn native_caption_exposes_drag_region_and_maximize_button() {
    let _dpi = display_dpi::PhysicalPixels::enter();
    let fixture = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(fixture.path()).unwrap();
    let title = folder.file_name().unwrap().to_string_lossy();
    let windows = Windows::new();
    let app = App(windows
        .command(&[&folder])
        .env("XXPLORER_MULTI_INSTANCE", "1")
        .spawn()
        .unwrap());
    let window = until("the native caption fixture window", 40, || {
        windows_of(app.0.id())
            .into_iter()
            .find_map(|(window, name)| name.starts_with(title.as_ref()).then_some(window))
    });
    // SAFETY: only the window belonging to the fixture process is moved.
    assert_ne!(
        unsafe {
            SetWindowPos(
                window,
                std::ptr::null_mut(),
                50,
                50,
                900,
                620,
                SWP_NOACTIVATE,
            )
        },
        0
    );
    let mut caption = TITLEBARINFO {
        cbSize: size_of::<TITLEBARINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `caption` is a writable structure of the declared size.
    assert_ne!(unsafe { GetTitleBarInfo(window, &mut caption) }, 0);
    let RECT {
        left,
        top,
        right,
        bottom,
    } = caption.rcTitleBar;
    assert!(right > left && bottom > top);
    let (x, y) = ((left + right) / 2, (top + bottom) / 2);
    let packed = (x as LPARAM & 0xffff) | ((y as LPARAM & 0xffff) << 16);
    let mut hit = 0;
    // SAFETY: `WM_NCHITTEST` takes packed screen coordinates and `hit` receives the result.
    assert_ne!(
        unsafe {
            SendMessageTimeoutW(
                window,
                WM_NCHITTEST,
                0,
                packed,
                SMTO_ABORTIFHUNG,
                2000,
                &mut hit,
            )
        },
        0
    );
    assert_eq!(hit as u32, HTCAPTION);
    let reader = screen_reader::ScreenReader::new();
    until("the native Maximize button can be invoked", 10, || {
        reader.invoke(window, "button", "Maximize")
    });
    until("the window is maximized", 10, || {
        // SAFETY: this only reads the fixture window's zoom state.
        (unsafe { IsZoomed(window) } != 0).then_some(())
    });
}

/// Types small letters, spaces, `-`, `.` and `:`.
fn write(text: &str) {
    for letter in text.bytes() {
        match letter {
            b'-' => press(VK_OEM_MINUS),
            b'.' => press(VK_OEM_PERIOD),
            b':' => press_with(&[VK_SHIFT], VK_OEM_1),
            _ => press(letter.to_ascii_uppercase().into()),
        }
    }
}

/// Writes into the box that just opened, and presses Enter.
fn answer(text: &str) {
    thread::sleep(Duration::from_millis(700));
    write(text);
    thread::sleep(Duration::from_millis(300));
    press(VK_RETURN);
}

/// F3 is Search here, as in Explorer, so the palette splits the window, or ends that.
fn split() {
    press_with_ctrl(b'K'.into());
    answer("split view");
    thread::sleep(Duration::from_millis(700));
}

/// What the pipe says of a pane: its folder, how many items it has and the one chosen.
fn shown(folder: &Path, count: usize, chosen: Option<&str>) -> String {
    let mut line = format!("{}\t{count}", folder.display());
    if let Some(name) = chosen {
        line += &format!("\t{}", folder.join(name).display());
    }
    line
}

/// A running xxplorer, followed through a pipe of its own.
struct Windows {
    key: u64,
    pipe: Instance,
}

impl Windows {
    fn new() -> Self {
        let key = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let pipe = Instance::for_test(Service::Browser, key).unwrap();
        Self { key, pipe }
    }

    fn command(&self, arguments: &[&Path]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
        command
            .env("XXPLORER_WINDOWS_TEST_PIPE", self.key.to_string())
            .stdout(Stdio::null())
            .args(arguments);
        command
    }

    /// Hand something to the one that runs.
    fn open(&self, arguments: &[&Path]) {
        assert!(self.command(arguments).status().unwrap().success());
    }

    /// Wait until the panes show exactly this.
    fn expect(&self, what: &str, lines: &[String]) {
        let start = Instant::now();
        loop {
            let shown = self.pipe.locations().unwrap_or_default();
            if shown == lines {
                println!("{what}: {} ms", start.elapsed().as_millis());
                // The panes and dialogs settle before the next key.
                thread::sleep(Duration::from_millis(400));
                return;
            }
            if start.elapsed() > Duration::from_secs(15) {
                picture("failed");
                panic!("{what}: {shown:?}, not {lines:?}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Wait until the first pane shows `count` items of `place`, whatever is chosen there.
    fn counts(&self, what: &str, place: &str, count: usize) {
        let wanted = format!("{place}\t{count}");
        let start = Instant::now();
        loop {
            let lines = self.pipe.locations().unwrap_or_default();
            let line = lines.first().map_or("", |line| line);
            if line.splitn(3, '\t').take(2).eq(wanted.split('\t')) {
                println!("{what}: {} ms", start.elapsed().as_millis());
                thread::sleep(Duration::from_millis(400));
                return;
            }
            if start.elapsed() > Duration::from_secs(15) {
                picture("failed");
                panic!("{what}: {lines:?}, not {wanted:?}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(feature = "test-socket")]
fn frame_samples(report: &Path) -> Vec<(u128, bool)> {
    let report = fs::read_to_string(report).unwrap_or_default();
    let (complete, _) = report.rsplit_once('\n').unwrap_or_default();
    complete
        .lines()
        .map(|line| {
            let (micros, active) = line.split_once('\t').unwrap();
            (micros.parse().unwrap(), active == "1")
        })
        .collect()
}

#[cfg(feature = "test-socket")]
fn frame_stats(samples: &[(u128, bool)], start: u128, end: u128, active: bool) -> (u128, u128) {
    let phase: Vec<_> = samples
        .iter()
        .filter(|(time, _)| (start..=end).contains(time))
        .collect();
    assert!(
        phase.len() >= 20,
        "only {} frames in the interval",
        phase.len()
    );
    assert!(
        phase.iter().all(|sample| sample.1 == active),
        "the window changed focus"
    );

    // Include time lost at the edges of the interval, even if there was no frame there.
    let mut gaps: Vec<_> = phase.windows(2).map(|pair| pair[1].0 - pair[0].0).collect();
    gaps.push(phase[0].0 - start);
    gaps.push(end - phase.last().unwrap().0);
    gaps.sort_unstable();
    (gaps[(gaps.len() - 1) * 95 / 100], *gaps.last().unwrap())
}

/// T-SMB-01. The `folder;stop;start` fixture is shared with `xx-watch/tests/windows_share.rs`.
#[cfg(feature = "test-socket")]
#[test]
#[ignore = "opens a real window and stops the disposable SMB server named by XXPLORER_TEST_DROP"]
fn frames_continue_while_the_smb_server_is_down() {
    use std::sync::mpsc::{self, RecvTimeoutError};

    fn now() -> u128 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_micros()
    }

    fn server(line: &str) -> bool {
        xx_core::paths::no_window(Command::new("cmd").args(["/c", line]))
            .status()
            .is_ok_and(|status| status.success())
    }

    struct Restart<'a>(Option<&'a str>);
    impl Drop for Restart<'_> {
        fn drop(&mut self) {
            if let Some(command) = self.0 {
                let _ = server(command);
            }
        }
    }

    let given = std::env::var("XXPLORER_TEST_DROP").expect("folder;stop;start");
    let [share, stop, start] = given.splitn(3, ';').collect::<Vec<_>>()[..] else {
        panic!("XXPLORER_TEST_DROP needs three parts");
    };
    let local = tempfile::tempdir().unwrap();
    let remote = tempfile::tempdir_in(share).unwrap();
    let folder = xx_core::paths::canonicalize(remote.path()).unwrap();
    fs::write(folder.join("before.txt"), b"before").unwrap();
    let report = local.path().join("frames.tsv");
    let windows = Windows::new();
    let app = App(windows
        .command(&[&folder])
        .env("XXPLORER_WINDOWS_TEST_FRAMES", &report)
        .spawn()
        .unwrap());
    windows.expect("show the share", &[shown(&folder, 1, None)]);
    until("first frame sample", 10, || {
        frame_samples(&report).last().copied()
    });

    let baseline_start = now();
    thread::sleep(Duration::from_secs(3));
    let baseline_end = now();
    let mut restart = Restart(Some(start));
    let outage_start = now();
    assert!(server(stop), "stop the fixture");
    let (create, create_result) = mpsc::channel();
    let during = folder.join("during.txt");
    thread::spawn(move || {
        let result = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&during);
        if let Ok(file) = result {
            drop(file);
            let _ = fs::remove_file(during);
            let _ = create.send(true);
        } else {
            let _ = create.send(false);
        }
    });
    assert!(
        matches!(
            create_result.recv_timeout(Duration::from_secs(1)),
            Ok(false) | Err(RecvTimeoutError::Timeout)
        ),
        "the fixture still accepts new files"
    );
    thread::sleep(Duration::from_secs(4));
    let outage_end = now();
    let samples = until("frames through outage", 5, || {
        let samples = frame_samples(&report);
        samples.last().filter(|sample| sample.0 > outage_end)?;
        Some(samples)
    });
    assert!(server(start), "restart the fixture");
    restart.0 = None;
    let after = folder.join("after.txt");
    until("the share accepts writes again", 30, || {
        fs::write(&after, b"after").ok()
    });
    windows.expect("show the file after recovery", &[shown(&folder, 2, None)]);
    drop(app);

    let active = samples
        .iter()
        .find(|sample| sample.0 >= baseline_start)
        .unwrap()
        .1;
    let (base_p95, base_max) = frame_stats(&samples, baseline_start, baseline_end, active);
    let (loss_p95, loss_max) = frame_stats(&samples, outage_start, outage_end, active);
    println!(
        "frame gaps in microseconds (active={active}): baseline p95={base_p95}, max={base_max}; outage p95={loss_p95}, max={loss_max}"
    );
    assert!(base_max <= 250_000, "the baseline desktop is too busy");
    assert!(loss_max <= 250_000, "the window stalled during the outage");
    assert!(
        loss_p95 <= (2 * base_p95).max(70_000),
        "frame cadence regressed during the outage"
    );
}

/// `m4-ops.sh` on Windows (WIN-CI03): copying to the other pane, a new folder, renaming, the
/// Recycle Bin and Undo with the keyboard, and Undo of what was done before a restart (WIN-T04).
#[test]
#[ignore = "opens windows and types"]
fn files_are_changed_and_undone_with_the_keyboard() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (left, right) = (root.join("left"), root.join("right"));
    fs::create_dir(&left).unwrap();
    fs::create_dir(&right).unwrap();
    fs::write(left.join("a-copy.txt"), "copied").unwrap();
    fs::write(left.join("z-name.txt"), "renamed").unwrap();
    let windows = Windows::new();
    let key = windows.key;
    let line = shown;
    let expect = |what: &str, lines: &[String]| windows.expect(what, lines);
    let open = |arguments: &[&Path]| windows.open(arguments);
    let select = |name: &str| open(&[Path::new("--select"), &left.join(name)]);

    let mut app = with_the_keyboard_and_pipe(&left, key);
    expect("the folder", &[line(&left, 2, None)]);
    split();
    press_with_ctrl(VK_F3);
    thread::sleep(Duration::from_millis(300));
    open(&[&right]);
    expect("two panes", &[line(&right, 0, None), line(&left, 2, None)]);
    press_with_ctrl(VK_F3);
    press(VK_HOME);
    press(VK_F5);
    expect(
        "a copy in the other pane",
        &[line(&left, 2, Some("a-copy.txt")), line(&right, 1, None)],
    );
    assert_eq!(fs::read(right.join("a-copy.txt")).unwrap(), b"copied");
    picture("changes copied");

    split();
    expect("one pane", &[line(&left, 2, Some("a-copy.txt"))]);
    press_with(&[VK_CONTROL, VK_SHIFT], b'N'.into());
    answer("added-folder");
    expect("a new folder", &[line(&left, 3, Some("added-folder"))]);
    assert!(left.join("added-folder").is_dir());

    select("z-name.txt");
    expect("one to rename", &[line(&left, 3, Some("z-name.txt"))]);
    press(VK_F2);
    thread::sleep(Duration::from_millis(500));
    press_with_ctrl(b'A'.into());
    answer("renamed.txt");
    until("the new name", 15, || {
        left.join("renamed.txt").exists().then_some(())
    });
    assert!(!left.join("z-name.txt").exists());

    select("renamed.txt");
    let chosen = [line(&left, 3, Some("renamed.txt"))];
    expect("one to delete", &chosen);
    press(VK_DELETE);
    expect("in the Recycle Bin", &[line(&left, 2, None)]);
    assert!(!left.join("renamed.txt").exists());
    press_with_ctrl(b'Z'.into());
    until("back from the Recycle Bin", 15, || {
        left.join("renamed.txt").exists().then_some(())
    });
    assert_eq!(fs::read(left.join("renamed.txt")).unwrap(), b"renamed");
    expect("Undo", &[line(&left, 3, None)]);

    press_with(&[VK_CONTROL, VK_SHIFT], b'N'.into());
    answer("before-restart");
    expect("another folder", &[line(&left, 4, Some("before-restart"))]);
    press_with_ctrl(b'Q'.into());
    let ended = until("it quits", 20, || app.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    drop(app);
    let state = xx_core::paths::state_home().join("xxplorer");
    let saved = SessionStore::open(&state.join(SessionStore::FILE)).unwrap();
    let saved = saved.load().unwrap();
    assert_eq!(saved.last().unwrap().tabs[0].left, left, "{saved:?}");
    let mut app = with_the_keyboard_and_pipe(&left, key);
    expect("after the restart", &[line(&left, 4, None)]);
    press_with_ctrl(b'Z'.into());
    expect("Undo after the restart", &[line(&left, 3, None)]);
    assert!(!left.join("before-restart").exists());
    picture("changes undone");
    assert!(app.0.try_wait().unwrap().is_none());
}

/// `polish-b8-trash.sh` on Windows (WIN-T02): the Recycle Bin says where each item was and when it
/// was deleted, sorts by both, puts one back and is emptied. It empties this account's bin, so
/// only a test machine asks for it.
#[test]
#[ignore = "empties the Recycle Bin, opens windows and types"]
fn the_recycle_bin_shows_restores_and_empties() {
    if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
        println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
        return;
    }
    // The tests before leave folders in it, which are listed first.
    let bin = xx_ops::Trash::system(&xx_core::paths::data_home());
    let left = || bin.entries();
    for entry in left().unwrap() {
        bin.delete(&entry).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let [archive, documents] = ["Archive", "Documents"].map(|name| root.join(name));
    for (folder, name) in [(&archive, "apple.txt"), (&documents, "newest.txt")] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join(name), name).unwrap();
    }
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&root, windows.key);
    for (folder, name) in [(&archive, "apple.txt"), (&documents, "newest.txt")] {
        windows.open(&[Path::new("--select"), &folder.join(name)]);
        windows.expect(name, &[shown(folder, 1, Some(name))]);
        press(VK_DELETE);
        windows.expect("deleted", &[shown(folder, 0, None)]);
        // Windows keeps the time in seconds here.
        thread::sleep(Duration::from_secs(2));
    }
    // The name of a chosen item is what Windows calls it in there, so it is told by its text.
    let chosen = || {
        let lines = windows.pipe.locations().unwrap_or_default();
        let path = lines.first()?.split('\t').nth(2)?.to_owned();
        fs::read_to_string(path).ok()
    };
    let first = |what: &str, text: &str| {
        thread::sleep(Duration::from_millis(500));
        press(VK_HOME);
        until(what, 10, || (chosen()? == text).then_some(()));
    };
    // In the sidebar.
    click(74, 329);
    thread::sleep(Duration::from_secs(3));
    picture("bin");
    first("the newest first", "newest.txt");
    picture("bin newest chosen");
    // The header of Original location.
    click(480, 130);
    first("sorted by where they were", "apple.txt");
    picture("bin by location");

    // Restore, and Empty Recycle Bin, in the bar.
    click(810, 93);
    until("restored", 15, || {
        archive.join("apple.txt").exists().then_some(())
    });
    assert_eq!(fs::read(archive.join("apple.txt")).unwrap(), b"apple.txt");
    thread::sleep(Duration::from_secs(1));
    let before = left().unwrap().len();
    assert!(before > 0);
    click(910, 93);
    thread::sleep(Duration::from_secs(1));
    picture("bin empty asks");
    press(VK_RETURN);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(left().unwrap().len(), before, "emptied by Enter alone");
    // Past "Don't ask again" and Cancel.
    for _ in 0..3 {
        press(VK_TAB);
    }
    press(VK_RETURN);
    until("emptied", 30, || left().unwrap().is_empty().then_some(()));
    thread::sleep(Duration::from_secs(1));
    picture("bin emptied");
    assert!(archive.join("apple.txt").exists());
    assert!(!documents.join("newest.txt").exists());
    assert!(app.0.try_wait().unwrap().is_none());
}

/// WIN-T03: what the Recycle Bin can't take is deleted only after a question. Needs a small NTFS
/// disk made for the test, `XX_T03_OVERSIZE`, so that a file can be larger than its bin.
#[test]
#[ignore = "needs a small disk of its own, opens windows and types"]
fn an_item_too_large_for_the_recycle_bin_is_asked_about() {
    let disk = std::env::var_os("XX_T03_OVERSIZE").expect("a small NTFS disk");
    assert!(!disk.to_string_lossy().starts_with(['C', 'c']));
    let dir = tempfile::tempdir_in(disk).unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("films");
    fs::create_dir(&folder).unwrap();
    let (large, small) = (folder.join("large.bin"), folder.join("small.txt"));
    fs::File::create(&large)
        .and_then(|file| file.set_len(64 << 20))
        .unwrap();
    fs::write(&small, "small").unwrap();
    let windows = Windows::new();
    let _app = with_the_keyboard_and_pipe(&folder, windows.key);
    windows.expect("the folder", &[shown(&folder, 2, None)]);

    windows.open(&[Path::new("--select"), &large]);
    windows.expect("the large one", &[shown(&folder, 2, Some("large.bin"))]);
    press(VK_DELETE);
    thread::sleep(Duration::from_secs(4));
    picture("too large for the bin");
    assert!(large.exists(), "deleted without a question");
    press(VK_ESCAPE);
    thread::sleep(Duration::from_secs(1));
    assert!(large.exists(), "deleted by Escape");

    // The small one goes to the bin, and only the large one is asked about.
    press_with_ctrl(b'A'.into());
    press(VK_DELETE);
    windows.expect(
        "the small one is gone",
        &[shown(&folder, 1, Some("large.bin"))],
    );
    thread::sleep(Duration::from_secs(2));
    picture("one of two too large");
    assert!(large.exists() && !small.exists());
    // Enter alone answers nothing: the question is about losing something. Past Cancel to Delete.
    press(VK_RETURN);
    thread::sleep(Duration::from_secs(1));
    assert!(large.exists(), "deleted by Enter alone");
    press(VK_TAB);
    press(VK_TAB);
    press(VK_RETURN);
    until("deleted after the answer", 15, || {
        (!large.exists()).then_some(())
    });
    press_with_ctrl(b'Z'.into());
    until("the small one is back", 15, || small.exists().then_some(()));
}

/// WIN-L02: a drive that the window shows goes when another program ejects it, which is this test.
/// Needs a disk image made for it, `XXPLORER_TEST_EJECT_SHOWN`, which is gone afterwards.
#[test]
#[ignore = "needs a disk image to eject, opens windows"]
fn a_drive_that_is_shown_can_be_ejected_elsewhere() {
    let disk = std::env::var_os("XXPLORER_TEST_EJECT_SHOWN").expect("a disk image of its own");
    let disk = Path::new(&disk);
    let folder = disk.join("notes");
    fs::create_dir(&folder).unwrap();
    let folder = xx_core::paths::canonicalize(&folder).unwrap();
    fs::write(folder.join("note.txt"), "text").unwrap();
    let windows = Windows::new();
    // Its settings are beside the folder it starts with, which must not be on the disk.
    let own = tempfile::tempdir().unwrap();
    let start = own.path().join("start");
    fs::create_dir(&start).unwrap();
    let mut app = with_the_keyboard_and_pipe(&start, windows.key);
    windows.open(&[Path::new("--select"), &folder.join("note.txt")]);
    windows.expect("the note", &[shown(&folder, 1, Some("note.txt"))]);
    thread::sleep(Duration::from_secs(3));
    picture("drive before eject");

    let volume = (xx_sys::mounts::current_volumes().into_iter())
        .find(|volume| volume.mount_point.as_deref() == Some(disk))
        .unwrap();
    xx_sys::drives::eject(&volume.block.unwrap(), Some(disk)).unwrap();
    assert!(!disk.exists());
    thread::sleep(Duration::from_secs(4));
    picture("drive after eject");
    println!("then it shows {:?}", windows.pipe.locations());
    assert!(app.0.try_wait().unwrap().is_none());
}

/// `m3-workspace.sh` on Windows (WIN-CI03): tabs, the split view and windows, which are all there
/// again after a restart.
#[test]
#[ignore = "opens windows and types"]
fn tabs_panes_and_windows_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let [a, b, c] = ["aa", "bb", "cc"].map(|name| root.join(name));
    let inner = a.join("folder");
    for folder in [&a, &b, &c, &inner] {
        fs::create_dir(folder).unwrap();
    }
    for file in [a.join("file.txt"), b.join("one.txt"), c.join("two.txt")] {
        fs::write(file, "").unwrap();
    }
    fs::write(inner.join("three.txt"), "moved").unwrap();
    let windows = Windows::new();
    let ctrl_tab = || press_with_ctrl(VK_TAB);

    let mut app = with_the_keyboard_and_pipe(&a, windows.key);
    windows.expect("the folder", &[shown(&a, 2, None)]);
    windows.open(&[
        Path::new("--new-tab"),
        Path::new("--select"),
        &b.join("one.txt"),
    ]);
    windows.expect("a new tab", &[shown(&b, 1, Some("one.txt"))]);
    press_with_ctrl(b'W'.into());
    windows.expect("the tab is closed", &[shown(&a, 2, None)]);
    press_with(&[VK_CONTROL, VK_SHIFT], b'T'.into());
    until("the closed tab again", 15, || {
        let lines = windows.pipe.locations().ok()?;
        lines[0]
            .starts_with(&format!("{}\t", b.display()))
            .then_some(())
    });
    thread::sleep(Duration::from_millis(400));
    ctrl_tab();
    windows.expect("the first tab", &[shown(&a, 2, None)]);
    press_with_ctrl(b'T'.into());
    thread::sleep(Duration::from_millis(500));
    windows.open(&[&inner]);
    windows.expect("a third tab", &[shown(&inner, 1, None)]);

    split();
    press_with_ctrl(VK_F3);
    thread::sleep(Duration::from_millis(300));
    windows.open(&[&b]);
    windows.expect("two panes", &[shown(&b, 1, None), shown(&inner, 1, None)]);
    press_with_ctrl(VK_F3);
    windows.expect(
        "the other pane",
        &[shown(&inner, 1, None), shown(&b, 1, None)],
    );
    press(VK_HOME);
    press(VK_F6);
    let panes = [shown(&inner, 0, None), shown(&b, 2, None)];
    windows.expect("moved to the other pane", &panes);
    assert_eq!(fs::read(b.join("three.txt")).unwrap(), b"moved");
    assert!(!inner.join("three.txt").exists());

    press_with_ctrl(b'N'.into());
    let [left, right] = panes;
    let again = left.clone();
    windows.expect("another window", &[left.clone(), right.clone(), again]);
    windows.open(&[&c]);
    let all = [left, right, shown(&c, 1, None)];
    windows.expect("its folder", &all);
    picture("workspace");
    press_with_ctrl(b'Q'.into());
    let ended = until("it quits", 20, || app.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    drop(app);

    let mut app = App(windows.command(&[]).spawn().unwrap());
    windows.expect("both windows again", &all);
    picture("workspace again");
    assert!(app.0.try_wait().unwrap().is_none());
    drop(app);
    let state = xx_core::paths::state_home().join("xxplorer");
    let saved = SessionStore::open(&state.join(SessionStore::FILE)).unwrap();
    let saved = saved.load().unwrap();
    let tabs: Vec<_> = saved[0].tabs.iter().map(|tab| &tab.left).collect();
    assert!(tabs.contains(&&a) && tabs.contains(&&b), "{saved:?}");
}

/// A window of Explorer's own, closed at the end.
struct Explorer(HWND);

impl Explorer {
    fn open(folder: &Path) -> Self {
        unsafe extern "system" fn add(window: HWND, found: LPARAM) -> BOOL {
            // SAFETY: `found` is the list below, which outlives EnumWindows.
            unsafe { (*(found as *mut Vec<HWND>)).push(window) };
            1
        }
        let name = folder.file_name().unwrap().to_str().unwrap();
        // It hands the folder to the one that runs, and always ends with 1.
        Command::new("explorer").arg(folder).status().unwrap();
        let window = until("Explorer's window", 60, || {
            let mut all: Vec<HWND> = Vec::new();
            // SAFETY: `add` gets the list while it is alive, and the buffers are as long as said.
            unsafe {
                EnumWindows(Some(add), &raw mut all as LPARAM);
                all.into_iter().find(|&window| {
                    let (mut class, mut title) = ([0; 100], [0; 200]);
                    let class_length = GetClassNameW(window, class.as_mut_ptr(), 100) as usize;
                    let length = GetWindowTextW(window, title.as_mut_ptr(), 200) as usize;
                    String::from_utf16_lossy(&class[..class_length]) == "CabinetWClass"
                        && String::from_utf16_lossy(&title[..length]).starts_with(name)
                })
            }
        });
        thread::sleep(Duration::from_secs(3));
        Self(window)
    }
}

impl Drop for Explorer {
    fn drop(&mut self) {
        // SAFETY: it asks the window to close.
        unsafe { PostMessageW(self.0, WM_CLOSE, 0, 0) };
    }
}

/// Bring a window to the front and click below its files.
fn front(window: HWND) {
    // SAFETY: plain calls with a window that is open.
    unsafe {
        SetWindowPos(window, HWND_TOPMOST, 0, 0, 1000, 720, 0);
        thread::sleep(Duration::from_millis(700));
        SetCursorPos(500, 600);
    }
    button(MOUSEEVENTF_LEFTDOWN);
    button(MOUSEEVENTF_LEFTUP);
    until("In front", 10, || {
        // SAFETY: no arguments.
        (unsafe { GetForegroundWindow() } == window).then_some(())
    });
    thread::sleep(Duration::from_millis(500));
}

/// WIN-D01 and WIN-D03 with Explorer itself: files are copied, cut and pasted both ways.
#[test]
#[ignore = "opens windows and types"]
fn files_go_to_explorer_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let [ours, theirs, copied, cut] = ["ours", "theirs", "copied", "cut"].map(|n| root.join(n));
    for folder in [&ours, &theirs, &copied, &cut] {
        fs::create_dir(folder).unwrap();
    }
    let (kept, moved) = ("d\u{e9}j\u{e0} vu.txt", "\u{65e5}\u{672c}.txt");
    fs::write(ours.join(kept), "kept").unwrap();
    fs::write(ours.join(moved), "moved").unwrap();
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&ours, windows.key);
    let own = windows_of(app.0.id())[0].0;
    let explorer = Explorer::open(&theirs);
    let there = |what: &str, folder: &Path, names: &[&str]| {
        let mut names = names.to_vec();
        names.sort_unstable();
        let start = Instant::now();
        loop {
            let mut found: Vec<_> = (fs::read_dir(folder).unwrap())
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            found.sort_unstable();
            if found == names {
                println!("{what}: {} ms", start.elapsed().as_millis());
                return;
            }
            if start.elapsed() > Duration::from_secs(15) {
                picture("failed");
                panic!("{what}: {found:?}, not {names:?}");
            }
            thread::sleep(Duration::from_millis(100));
        }
    };

    front(own);
    windows.open(&[Path::new("--select"), &ours.join(kept)]);
    windows.expect("one to copy", &[shown(&ours, 2, Some(kept))]);
    press_with_ctrl(b'C'.into());
    thread::sleep(Duration::from_millis(500));
    front(explorer.0);
    picture("explorer");
    press_with_ctrl(b'V'.into());
    there("copied to Explorer", &theirs, &[kept]);
    assert_eq!(fs::read(theirs.join(kept)).unwrap(), b"kept");
    there("still here", &ours, &[kept, moved]);

    front(own);
    windows.open(&[Path::new("--select"), &ours.join(moved)]);
    windows.expect("one to cut", &[shown(&ours, 2, Some(moved))]);
    press_with_ctrl(b'X'.into());
    thread::sleep(Duration::from_millis(500));
    front(explorer.0);
    press_with_ctrl(b'V'.into());
    there("moved to Explorer", &theirs, &[kept, moved]);
    there("no longer here", &ours, &[kept]);
    assert_eq!(fs::read(theirs.join(moved)).unwrap(), b"moved");

    // Back, all of them at once.
    thread::sleep(Duration::from_secs(1));
    for (key, to) in [(b'C', &copied), (b'X', &cut)] {
        front(explorer.0);
        press_with_ctrl(b'A'.into());
        thread::sleep(Duration::from_millis(300));
        press_with_ctrl(key.into());
        thread::sleep(Duration::from_millis(700));
        front(own);
        windows.open(&[to]);
        windows.expect("where they go", &[shown(to, 0, None)]);
        press_with_ctrl(b'V'.into());
        there("pasted from Explorer", to, &[kept, moved]);
        assert_eq!(fs::read(to.join(moved)).unwrap(), b"moved");
        let left: &[&str] = if key == b'C' { &[kept, moved] } else { &[] };
        there("left in Explorer", &theirs, left);
    }
    picture("back from explorer");
    assert!(app.0.try_wait().unwrap().is_none());
}

/// WIN-D03 and WIN-D04 with Explorer itself.
#[test]
#[ignore = "opens windows and moves the pointer"]
fn files_are_dragged_to_explorer_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let windows = Windows::new();
    let start = root.join("start");
    fs::create_dir(&start).unwrap();
    let app = with_the_keyboard_and_pipe(&start, windows.key);
    let mouse = Mouse::new(&app);
    let own = mouse.window;
    let names = |folder: &Path| -> Vec<String> {
        (fs::read_dir(folder).unwrap())
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    for to_explorer in [true, false] {
        for (held, name) in [
            (None, "plain"),
            (Some(VK_CONTROL), "ctrl"),
            (Some(VK_SHIFT), "shift"),
        ] {
            let what = format!("{name} {}", if to_explorer { "there" } else { "back" });
            let [ours, theirs] = ["ours", "theirs"].map(|n| root.join(format!("{n} {what}")));
            fs::create_dir(&ours).unwrap();
            fs::create_dir(&theirs).unwrap();
            let (from, to) = if to_explorer {
                (&ours, &theirs)
            } else {
                (&theirs, &ours)
            };
            fs::write(from.join("a file.txt"), "text").unwrap();
            windows.open(&[&ours]);
            let explorer = Explorer::open(&theirs);
            let (source, target) = if to_explorer {
                (own, explorer.0)
            } else {
                (explorer.0, own)
            };
            // SAFETY: plain calls with windows that are open.
            unsafe {
                SetWindowPos(target, HWND_TOPMOST, 300, 60, 720, 600, SWP_NOACTIVATE);
                SetWindowPos(source, HWND_TOPMOST, 0, 0, 680, 600, 0);
            }
            thread::sleep(Duration::from_secs(2));
            let point = if to_explorer {
                click(500, 430);
                // SAFETY: no arguments.
                assert_eq!(unsafe { GetForegroundWindow() }, own, "{what}");
                until("The file name cell", 10, || {
                    mouse.reader.middle(own, "item", "a file.txt")
                })
            } else {
                let point = (350, 180);
                // Its title bar, to have it in front; the window of the last round may still be
                // closing. Then the row: Explorer drags one by any part of it once it is selected.
                let click = |(x, y)| {
                    // SAFETY: it only moves the pointer.
                    unsafe { SetCursorPos(x, y) };
                    button(MOUSEEVENTF_LEFTDOWN);
                    button(MOUSEEVENTF_LEFTUP);
                    thread::sleep(Duration::from_secs(1));
                    // SAFETY: no arguments.
                    unsafe { GetForegroundWindow() }
                };
                let in_front = (0..5).any(|_| click((400, 25)) == source);
                assert!(in_front, "{what}");
                assert_eq!(click(point), source, "{what}");
                point
            };
            let hold = |flags| {
                if let Some(key) = held {
                    key_goes(key, flags);
                }
            };
            hold(0);
            drag(point, LEFT, &format!("drag {what}"));
            // Let go after the drop, as a person does: Explorer looks at the key as it is then.
            thread::sleep(Duration::from_millis(500));
            hold(KEYEVENTF_KEYUP);
            let start = Instant::now();
            while names(to).is_empty() && start.elapsed() < Duration::from_secs(8) {
                thread::sleep(Duration::from_millis(100));
            }
            thread::sleep(Duration::from_millis(500));
            picture(&format!("after {what}"));
            println!("{what}: from {:?} to {:?}", names(from), names(to));
            assert_eq!(names(to), ["a file.txt"], "{what}");
            // Explorer moves on the same drive. Here it is copied unless a key says otherwise,
            // since it may still belong to the other program (S22).
            let stays = name == "ctrl" || name == "plain" && !to_explorer;
            assert_eq!(names(from).len(), usize::from(stays), "{what}");
            if to_explorer || name != "ctrl" {
                continue;
            }
            // With the right button a menu asks, which is left again.
            drag(point, RIGHT, "drag right back");
            thread::sleep(Duration::from_secs(1));
            picture("after right back");
            press(VK_ESCAPE);
            thread::sleep(Duration::from_millis(500));
            assert_eq!(names(to), ["a file.txt"]);
        }
    }
    drop(app);
}

/// B9's spring-loading with a drag from Explorer itself (WIN-D03): a folder it is held over opens,
/// and the one in that too. A drop stays there; Escape goes back to where the pane was.
#[test]
#[ignore = "opens windows and moves the pointer"]
fn a_drag_from_explorer_opens_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (ours, theirs) = (root.join("ours"), root.join("theirs"));
    let outer = ours.join("outer");
    let inner = outer.join("inner");
    fs::create_dir_all(&inner).unwrap();
    fs::create_dir(&theirs).unwrap();
    fs::write(theirs.join("a file.txt"), "text").unwrap();
    let windows = Windows::new();
    let app = with_the_keyboard_and_pipe(&ours, windows.key);
    let own = windows_of(app.0.id())[0].0;
    let explorer = Explorer::open(&theirs);
    // SAFETY: plain calls with windows that are open.
    unsafe {
        SetWindowPos(own, HWND_TOPMOST, 300, 60, 720, 600, SWP_NOACTIVATE);
        SetWindowPos(explorer.0, HWND_TOPMOST, 0, 0, 680, 600, 0);
    }
    thread::sleep(Duration::from_secs(2));
    let go = |(x, y): (i32, i32)| {
        // SAFETY: it only moves the pointer.
        unsafe { SetCursorPos(x, y) };
        thread::sleep(Duration::from_millis(60));
    };
    let (file, row, below) = ((350, 180), (850, 193), (850, 420));
    let slowly = |from: (i32, i32), to: (i32, i32)| {
        for step in 0..=16 {
            let part = |from: i32, to: i32| from + (to - from) * step / 16;
            go((part(from.0, to.0), part(from.1, to.1)));
        }
    };
    for drops in [false, true] {
        // Explorer's title bar and then the row, to have both chosen.
        for place in [(400, 25), file] {
            go(place);
            button(MOUSEEVENTF_LEFTDOWN);
            button(MOUSEEVENTF_LEFTUP);
            thread::sleep(Duration::from_secs(1));
        }
        windows.expect("before the drag", &[shown(&ours, 1, None)]);
        button(MOUSEEVENTF_LEFTDOWN);
        slowly(file, row);
        windows.expect("the folder opens", &[shown(&outer, 1, None)]);
        picture("drag held over a folder");
        slowly(row, below);
        slowly(below, row);
        windows.expect("the folder in it opens", &[shown(&inner, 0, None)]);
        slowly(row, below);
        if drops {
            button(MOUSEEVENTF_LEFTUP);
            until("dropped", 15, || {
                inner.join("a file.txt").exists().then_some(())
            });
            thread::sleep(Duration::from_secs(1));
            picture("drag dropped in a folder that opened");
            let line = windows.pipe.locations().unwrap().remove(0);
            assert!(line.starts_with(&shown(&inner, 1, None)), "{line}");
            assert!(theirs.join("a file.txt").exists());
        } else {
            press(VK_ESCAPE);
            button(MOUSEEVENTF_LEFTUP);
            windows.expect("back after Escape", &[shown(&ours, 1, None)]);
            assert_eq!(fs::read_dir(&inner).unwrap().count(), 0);
        }
    }
    drop(app);
}

/// `m7-search.sh` on Windows (WIN-CI03).
#[test]
#[ignore = "opens windows and types"]
fn files_are_found_with_the_keyboard() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let work = root.join("work");
    let deep = work.join("sub").join("deeper");
    fs::create_dir_all(&deep).unwrap();
    fs::write(work.join("report.txt"), "one").unwrap();
    fs::write(work.join("sub").join("report two.txt"), "an invoice").unwrap();
    fs::write(deep.join("old report.txt"), "three").unwrap();
    fs::write(deep.join("photo.png"), "").unwrap();
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let expect = |what: &str, place: &str, count: usize| windows.counts(what, place, count);
    let here = work.display().to_string();
    expect("the folder", &here, 2);
    press_with_ctrl(b'F'.into());
    thread::sleep(Duration::from_millis(500));
    write("report");
    expect("typing filters the folder", &here, 1);
    press(VK_RETURN);
    expect("every level", &format!("search:{here}?report"), 3);
    picture("search");
    for (query, count) in [("kind:image", 1), ("content:invoice", 1)] {
        press_with_ctrl(b'F'.into());
        thread::sleep(Duration::from_millis(300));
        press_with_ctrl(b'A'.into());
        write(query);
        press(VK_RETURN);
        expect(query, &format!("search:{here}?{query}"), count);
    }
    press_with_ctrl(b'F'.into());
    thread::sleep(Duration::from_millis(300));
    press(VK_ESCAPE);
    expect("the folder again", &here, 2);
    assert!(app.0.try_wait().unwrap().is_none());
}

/// WIN-Q02: a search in the home folder is answered by Windows' index, which is in the status bar.
#[test]
#[ignore = "opens windows, types, writes in the home folder and needs Windows Search"]
fn windows_search_answers() {
    if std::env::var_os("XXPLORER_TEST_INDEX").is_none() {
        return;
    }
    let home = std::env::var_os("USERPROFILE").unwrap();
    let dir = tempfile::Builder::new()
        .prefix("xxindex")
        .tempdir_in(home)
        .unwrap();
    let work = xx_core::paths::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(work.join("sub")).unwrap();
    fs::write(work.join("zebra one.txt"), "").unwrap();
    fs::write(work.join(r"sub\two zebras.txt"), "").unwrap();
    let windows = Windows::new();
    let _app = with_the_keyboard_and_pipe(&work, windows.key);
    let wanted = format!("search:{}?ebra#windows\t2", work.display());
    // New files take the index a moment, and it isn't asked before it knows everything.
    let start = Instant::now();
    loop {
        press_with_ctrl(b'F'.into());
        thread::sleep(Duration::from_millis(300));
        press_with_ctrl(b'A'.into());
        write("ebra");
        press(VK_RETURN);
        thread::sleep(Duration::from_secs(3));
        let lines = windows.pipe.locations().unwrap_or_default();
        if lines.len() == 1 && lines[0] == wanted {
            println!("the index answers after {:?}", start.elapsed());
            break;
        }
        if start.elapsed() > Duration::from_secs(240) {
            picture("failed");
            panic!("{lines:?}, not {wanted:?}");
        }
    }
    picture("search with the index");
}

/// WIN-P06: in a provider's folder, here with this test as the provider, files say how they stand,
/// and the menu frees their space or keeps them. Its items are clicked where a screen reader is told
/// they are.
#[test]
#[ignore = "opens windows and types"]
fn cloud_files_say_how_they_stand() {
    use xx_core::cloud::online_only;
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("Cloud");
    fs::create_dir(&root).unwrap();
    let mut cloud = xx_winapi::test_cloud::Cloud::new(&root).unwrap();
    cloud.frees_space();
    cloud.folder("Album").unwrap();
    let here = cloud.file("here.txt", b"here").unwrap();
    let online = cloud.file("online.txt", b"online").unwrap();
    fs::read(&here).unwrap();
    fs::write(root.join("new.txt"), "new").unwrap();
    let app = with_the_keyboard(&root);
    let window = windows_of(app.0.id())[0].0;
    let reader = screen_reader::ScreenReader::new();
    let marks = |state: &str| {
        (reader.read(window).iter())
            .filter(|node| node.name == state)
            .count()
    };
    until("the marks", 15, || {
        (marks("Online only") == 1 && marks("Waiting to upload") == 1).then_some(())
    });
    screen_reader::print("a cloud folder", &reader.read(window));
    picture("cloud folder");
    assert_eq!(cloud.downloads(), 1, "only what this test read");

    let menu = |what: &str| {
        press_with(&[VK_SHIFT], VK_F10);
        thread::sleep(Duration::from_secs(1));
        picture(&format!("cloud {what}"));
        let kind = if what.starts_with("Always") {
            "menu item checkbox"
        } else {
            "menu item"
        };
        let (x, y) = reader.middle(window, kind, what).unwrap_or_else(|| {
            screen_reader::print(what, &reader.read(window));
            panic!("no {what}");
        });
        println!("{what} is at {x}, {y}");
        click(x, y);
        thread::sleep(Duration::from_secs(1));
        picture(&format!("cloud after {what}"));
    };
    // Album, here, new, online.
    press(VK_HOME);
    press(VK_DOWN);
    menu("Free up space");
    let start = Instant::now();
    while !online_only(&here) {
        if start.elapsed() > Duration::from_secs(8) {
            screen_reader::print("not freed", &reader.read(window));
            println!("standing: {:?}", xx_winapi::cloud::standing(&here));
            panic!("its space isn't free");
        }
        thread::sleep(Duration::from_millis(50));
    }
    until("two marks", 15, || {
        (marks("Online only") == 2).then_some(())
    });
    press(VK_END);
    menu("Always keep on this device");
    until("it is here", 15, || (!online_only(&online)).then_some(()));
    assert!(xx_winapi::cloud::is_kept(&online));
    until("one mark", 15, || (marks("Online only") == 1).then_some(()));
    picture("cloud folder afterwards");
    assert_eq!((cloud.downloads(), cloud.listings()), (2, 0));
}

/// WIN-V06: a failed Download now explains that the provider must be restarted.
#[test]
#[ignore = "opens a window and takes the keyboard"]
fn a_stopped_cloud_provider_is_explained_in_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("Cloud provider fixture");
    fs::create_dir(&root).unwrap();
    let mut cloud = xx_winapi::test_cloud::Cloud::new(&root).unwrap();
    let file = cloud.file("online.txt", b"online").unwrap();
    cloud.disconnect().unwrap();

    let app = with_the_keyboard(&root);
    let mouse = Mouse::new(&app);
    let download = || {
        mouse.click("online.txt");
        press_with(&[VK_SHIFT], VK_F10);
        let (x, y) = until("Download now is offered", 10, || {
            mouse
                .reader
                .middle(mouse.window, "menu item", "Download now")
        });
        click(x, y);
    };
    download();
    until("The job explains the stopped provider", 10, || {
        mouse
            .reader
            .read(mouse.window)
            .iter()
            .any(|node| {
                node.kind == "status"
                    && node
                        .name
                        .contains("Open the app that syncs this folder, then try again.")
            })
            .then_some(())
    });
    assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));

    cloud.connect().unwrap();
    download();
    until("The restarted provider downloaded the file", 20, || {
        (!xx_core::cloud::online_only(&file)).then_some(())
    });
    assert_eq!(fs::read(file).unwrap(), b"online");
    assert_eq!(cloud.downloads(), 1);
}

/// WIN-P06: a provider's folder that is in Windows' list, as OneDrive's is, is in the sidebar, and
/// what a search finds in it is marked there.
#[test]
#[ignore = "opens a window, takes the keyboard and the mouse, and adds to Windows' list"]
fn cloud_folders_are_in_the_sidebar_and_in_searches() {
    struct Listed(String);
    impl Drop for Listed {
        fn drop(&mut self) {
            println!(
                "out of the list: {}",
                reg(&["delete", &self.0, "/f"]).is_some()
            );
        }
    }
    if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
        println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let work = root.join("work");
    let home = work.join("Cloud");
    fs::create_dir_all(&home).unwrap();
    fs::write(work.join("report one.txt"), "one").unwrap();
    let cloud = xx_winapi::test_cloud::Cloud::new(&home).unwrap();
    cloud.file("report two.txt", b"two").unwrap();
    cloud.folder("Album").unwrap();
    cloud.file("Album\\report three.txt", b"three").unwrap();
    fs::write(home.join("report four.txt"), "four").unwrap();
    let user = xx_winapi::refusal::user().unwrap().text();
    let listed = Listed(format!(
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager\xxplorer tests!{user}!1"
    ));
    let name = [
        "add",
        &listed.0,
        "/v",
        "DisplayNameResource",
        "/d",
        "Test Cloud",
        "/f",
    ];
    assert!(reg(&name).is_some());
    let folders = format!(r"{}\UserSyncRoots", listed.0);
    let place = [
        "add",
        &folders,
        "/v",
        &user,
        "/d",
        home.to_str().unwrap(),
        "/f",
    ];
    assert!(reg(&place).is_some());

    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    let here = work.display().to_string();
    windows.counts("the folder", &here, 2);
    mouse.wait("Test Cloud", true);
    press_with_ctrl(b'F'.into());
    thread::sleep(Duration::from_millis(500));
    write("report");
    press(VK_RETURN);
    windows.counts("the search", &format!("search:{here}?report"), 4);
    let marks = |state: &str| {
        (mouse.reader.read(mouse.window).iter())
            .filter(|node| node.name == state)
            .count()
    };
    until("the marks", 15, || {
        (marks("Online only") == 2 && marks("Waiting to upload") == 1).then_some(())
    });
    picture("cloud files in a search");
    mouse.sidebar("Test Cloud");
    windows.counts("the cloud folder", &home.display().to_string(), 3);
    picture("cloud folder from the sidebar");
    assert_eq!(cloud.downloads(), 0);

    drop(listed);
    until("it leaves the sidebar", 15, || {
        mouse.find("Test Cloud", true).is_none().then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());
}

/// A new tag from the menu goes to the file, shows in the sidebar and finds the file again.
#[test]
#[ignore = "opens a window and takes the keyboard and the mouse"]
fn a_file_is_tagged_and_found_by_its_tag() {
    let dir = tempfile::tempdir().unwrap();
    let work = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("work");
    fs::create_dir(&work).unwrap();
    let file = work.join("letter.txt");
    fs::write(&file, "x").unwrap();
    let before = fs::metadata(&file).unwrap().modified().unwrap();
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    windows.counts("the folder", &work.display().to_string(), 1);
    let item = |name: &str| {
        let at = until(name, 10, || {
            // One with a tick is no "menu item" to Windows.
            mouse.find(name, false)
        });
        click(at.0, at.1);
        thread::sleep(Duration::from_millis(500));
    };
    mouse.menu_at(mouse.wait("letter.txt", false));
    item("Tags");
    picture("tags menu");
    item("New tag…");
    // Nobody else has this one.
    let tag = format!("test{}", windows.key);
    answer(&tag);
    until("the tag", 15, || {
        (xx_core::tags::read(&file) == [tag.as_str()]).then_some(())
    });
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
    picture("tagged");
    mouse.sidebar(&tag);
    let found = until("the file by its tag", 60, || {
        let lines = windows.pipe.locations().unwrap_or_default();
        let line = lines.first()?.clone();
        (line.starts_with("search:") && line.split('\t').nth(1) == Some("1")).then_some(line)
    });
    assert!(found.contains(&format!("?tag:{tag}")), "{found}");
    mouse.wait("letter.txt", false);
    picture("found by its tag");

    windows.open(&[&work]);
    windows.counts("back", &work.display().to_string(), 1);
    mouse.menu_at(mouse.wait("letter.txt", false));
    item("Tags");
    picture("ticked tag");
    item(&tag);
    until("no tag", 15, || {
        xx_core::tags::read(&file).is_empty().then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());
}

/// WIN-T04: Rotate Right changes the picture in place, and Ctrl+Z after restarting puts it back.
#[test]
#[ignore = "opens a window, and takes the keyboard and the mouse"]
fn a_picture_is_turned_and_turned_back() {
    let dir = tempfile::tempdir().unwrap();
    let work = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("work");
    fs::create_dir(&work).unwrap();
    let path = work.join("photo.jpg");
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    fs::copy(windows.join("Web/Wallpaper/Windows/img0.jpg"), &path).unwrap();
    let before = fs::read(&path).unwrap();
    let windows = Windows::new();
    let app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    windows.counts("the folder", &work.display().to_string(), 1);
    mouse.menu_at(mouse.wait("photo.jpg", false));
    picture("turn menu");
    let at = mouse
        .reader
        .middle(mouse.window, "menu item", "Rotate Right");
    let (x, y) = at.expect("Rotate Right");
    click(x, y);
    let turned = until("it is turned", 15, || {
        fs::read(&path).ok().filter(|now| *now != before)
    });
    // Only its mark changed, not the picture.
    assert!(turned.len() < before.len() + 1000);
    thread::sleep(Duration::from_secs(1));
    picture("turned");
    drop(app);
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    windows.counts("the folder after restart", &work.display().to_string(), 1);
    press_with_ctrl(b'Z'.into());
    until("Undo", 15, || {
        fs::read(&path).is_ok_and(|now| now == before).then_some(())
    });
    until("no stage", 5, || {
        (fs::read_dir(&work).unwrap().count() == 1).then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());
}

/// A shortcut to a folder is gone through in the same window, gets another target from its menu,
/// and Undo brings the first one back.
#[test]
#[ignore = "opens a window and takes the keyboard and the mouse"]
fn a_shortcut_to_a_folder_opens_here_and_leads_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let work = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("work");
    let (old, new) = (work.join("old"), work.join("new"));
    fs::create_dir_all(&old).unwrap();
    fs::create_dir_all(&new).unwrap();
    for file in [old.join("one"), old.join("two"), new.join("one")] {
        fs::write(file, "x").unwrap();
    }
    let link = work.join("there.lnk");
    fs::write(&link, xx_winapi::shortcut::encode(&old).unwrap()).unwrap();
    let leads_to = || {
        let found = xx_winapi::shortcut::targets(std::slice::from_ref(&link));
        found.unwrap().remove(0).map(|target| target.path)
    };
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    let [work, old, new_shown] = [&work, &old, &new].map(|path| path.display().to_string());
    windows.counts("the folder", &work, 3);
    press(VK_END);
    press(VK_RETURN);
    windows.counts("through the shortcut", &old, 2);

    windows.open(&[Path::new(&work)]);
    windows.counts("back", &work, 3);
    mouse.menu_at(mouse.wait("there.lnk", false));
    picture("shortcut menu");
    let at = (mouse.reader).middle(mouse.window, "menu item", "Change target…");
    let (x, y) = at.expect("Change target…");
    click(x, y);
    thread::sleep(Duration::from_millis(700));
    picture("shortcut target");
    press_with_ctrl(b'A'.into());
    answer("new");
    until("another target", 15, || {
        (leads_to() == Some(new.clone())).then_some(())
    });
    thread::sleep(Duration::from_secs(1));
    picture("shortcut changed");
    press_with_ctrl(b'Z'.into());
    until("Undo", 15, || {
        (leads_to() == Some(PathBuf::from(&old))).then_some(())
    });
    fs::write(&link, xx_winapi::shortcut::encode(&new).unwrap()).unwrap();
    windows.open(&[Path::new(&work)]);
    windows.counts("the folder again", &work, 3);
    press(VK_END);
    press(VK_RETURN);
    windows.counts("through it again", &new_shown, 1);
    assert!(app.0.try_wait().unwrap().is_none());
}

/// A picture is converted in the Convert dialog, with the libvips that the user has. The original
/// goes to the Recycle Bin and comes back with Undo.
#[test]
#[ignore = "opens a window, takes the keyboard and the mouse, and needs libvips"]
fn a_picture_is_converted() {
    if Command::new("vips").arg("--version").output().is_err() {
        println!("skipped: no libvips");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let work = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("work");
    fs::create_dir(&work).unwrap();
    let made = Command::new("vips")
        .args(["gaussnoise", "photo.png[compression=1]", "640", "480"])
        .current_dir(&work)
        .status();
    assert!(made.unwrap().success());
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    let here = work.display().to_string();
    windows.counts("the folder", &here, 1);
    press(VK_HOME);
    press_with(&[VK_CONTROL, VK_SHIFT], b'E'.into());
    let accept = mouse.wait("Convert 1 image", false);
    thread::sleep(Duration::from_secs(1));
    picture("convert");
    // Where it goes and what becomes of the original are further down.
    // SAFETY: moves the pointer over the options and turns the wheel.
    unsafe {
        SetCursorPos(400, 560);
        mouse_event(MOUSEEVENTF_WHEEL, 0, 0, -120 * 20, 0);
    }
    thread::sleep(Duration::from_millis(700));
    mouse.click("Move originals to Recycle Bin afterwards");
    thread::sleep(Duration::from_millis(500));
    picture("convert-options");
    click(accept.0, accept.1);
    until("the original's removal", 20, || {
        (!work.join("photo.png").exists()).then_some(())
    });
    picture("converted");
    // The preset puts it in a folder beside the picture.
    let result = work.join("converted").join("photo.webp");
    until("the picture", 20, || result.exists().then_some(()));
    assert_eq!(&fs::read(&result).unwrap()[8..12], b"WEBP");
    until("no stage", 5, || {
        (fs::read_dir(work.join("converted")).unwrap().count() == 1).then_some(())
    });
    // Undo brings the original back. The new file took no other's place, so it stays.
    windows.counts("the folder without it", &here, 1);
    press_with_ctrl(b'Z'.into());
    until("Undo", 15, || work.join("photo.png").exists().then_some(()));
    windows.counts("the folder with it", &here, 2);
    picture("convert-undone");
    assert!(result.exists());
    assert!(app.0.try_wait().unwrap().is_none());
}

/// How many of the files' area's pixels have a colour of their own, looking at every second one.
fn colourful() -> usize {
    let (left, top, width, height) = (205, 100, 770, 580);
    // SAFETY: the contexts and the bitmap are made and freed here, and the buffer holds the rows
    // that `layout` describes.
    let pixels = unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let old = SelectObject(memory, bitmap);
        BitBlt(memory, 0, 0, width, height, screen, left, top, SRCCOPY);
        SelectObject(memory, old);
        let mut layout: BITMAPINFO = std::mem::zeroed();
        layout.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        layout.bmiHeader.biWidth = width;
        layout.bmiHeader.biHeight = -height;
        layout.bmiHeader.biPlanes = 1;
        layout.bmiHeader.biBitCount = 32;
        layout.bmiHeader.biCompression = BI_RGB;
        let mut pixels = vec![0_u8; (width * height * 4) as usize];
        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            pixels.as_mut_ptr().cast(),
            &mut layout,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        assert_eq!(rows, height);
        pixels
    };
    (pixels.as_chunks::<4>().0.iter().step_by(2))
        .filter(|[blue, green, red, _]| {
            let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
            most - least > 90
        })
        .count()
}

/// WIN-S05: the "Windows" icon style has the Shell's icons, those of programs and shortcuts too.
#[test]
#[ignore = "opens windows and types"]
fn files_have_the_icons_of_windows() {
    let dir = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("Icons");
    fs::create_dir_all(folder.join("folder")).unwrap();
    let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    fs::copy(windows.join("regedit.exe"), folder.join("program.exe")).unwrap();
    for name in [
        "text.txt",
        "page.html",
        "settings.ini",
        "unknown.qqq",
        "none",
    ] {
        fs::write(folder.join(name), "text").unwrap();
    }
    let made = Command::new("powershell")
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-Command"])
        .arg(
            "$link = (New-Object -ComObject WScript.Shell).CreateShortcut($env:XX_LINK); \
             $link.TargetPath = \"$env:SystemRoot\\regedit.exe\"; $link.Save()",
        )
        .env("XX_LINK", folder.join("shortcut.lnk"))
        .status();
    assert!(made.unwrap().success());
    let [plain, theirs] = ["line", "system"].map(|style| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
        let key = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        command
            .env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
            .env("XXPLORER_ICONS", style);
        let _app = with_the_keyboard_from(&mut command, &folder);
        press_with_ctrl(b'1'.into());
        thread::sleep(Duration::from_secs(2));
        let list = colourful();
        picture(&format!("icons {style} list"));
        press_with_ctrl(b'2'.into());
        thread::sleep(Duration::from_secs(2));
        let large = colourful();
        picture(&format!("icons {style} large"));
        // The app remembers the view, and other tests expect the list.
        press_with_ctrl(b'1'.into());
        thread::sleep(Duration::from_secs(2));
        [list, large]
    });
    println!("pixels with a colour: {plain:?} as lines, {theirs:?} from Windows");
    assert!(theirs[0] > plain[0] + 100, "in the list");
    assert!(theirs[1] > plain[1] + 1000, "as icons");
}

/// WIN-X07: scripts the window's own font doesn't have come from Windows' other fonts, and names
/// that run from right to left do. A person looks at the picture.
#[test]
#[ignore = "opens windows and types"]
fn names_in_every_script_are_drawn() {
    let dir = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(dir.path())
        .unwrap()
        .join("Names");
    fs::create_dir(&folder).unwrap();
    for name in [
        "1 latin Žluťoučký kůň.txt",
        "2 greek Ελληνικά.txt",
        "3 cyrillic Привет.txt",
        "4 chinese 简体中文 繁體.txt",
        "5 japanese ひらがな カタカナ.txt",
        "6 korean 한국어.txt",
        "7 arabic العربية.txt",
        "8 hebrew עברית.txt",
        "9 hindi हिन्दी.txt",
        "a thai ภาษาไทย.txt",
        "b emoji 🎉🐈‍⬛👩🏽‍🚀🇫🇮.txt",
        "c accent apart e\u{301}o\u{308}.txt",
        "d no symbol \u{e000}.txt",
        "مرحبا بالعالم.txt",
    ] {
        fs::write(folder.join(name), "text").unwrap();
    }
    let _app = with_the_keyboard(&folder);
    picture("names");
}

/// WIN-A05: Extract Here with the keyboard, and Undo.
#[test]
#[ignore = "opens windows and types"]
fn an_archive_is_extracted_and_undone() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (made, folder) = (root.join("made"), root.join("archives"));
    fs::create_dir(&made).unwrap();
    fs::create_dir(&folder).unwrap();
    files_to_look_at(&made);
    fs::rename(made.join("hello.zip"), folder.join("hello.zip")).unwrap();
    let mut app = with_the_keyboard(&folder);
    Mouse::new(&app).click("hello.zip");
    press_with_ctrl(b'K'.into());
    thread::sleep(Duration::from_millis(500));
    for letter in "EXTRACT HERE".bytes() {
        press(letter.into());
    }
    thread::sleep(Duration::from_millis(500));
    picture("extract palette");
    press(VK_RETURN);
    let out = folder.join("hello");
    let there = || out.join("rust.rs").exists().then_some(());
    let start = Instant::now();
    while there().is_none() && start.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(100));
    }
    picture("extracted");
    let notes = fs::read(out.join("notes.md")).unwrap();
    assert_eq!(notes, fs::read(made.join("notes.md")).unwrap());
    press(VK_ESCAPE);
    thread::sleep(Duration::from_secs(1));
    press_with_ctrl(b'Z'.into());
    let start = Instant::now();
    while out.exists() && start.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(100));
    }
    picture("extraction undone");
    assert!(!out.exists(), "Undo takes the folder back");
    assert!(folder.join("hello.zip").exists());
    assert!(app.0.try_wait().unwrap().is_none());
}

/// WIN-A05: the password that Extract Here asks for, and Extract To with a name of its own.
#[test]
#[ignore = "opens a window and takes the keyboard"]
fn archives_are_extracted_with_a_password_and_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (made, folder) = (root.join("made"), root.join("locked"));
    fs::create_dir(&made).unwrap();
    fs::create_dir(&folder).unwrap();
    files_to_look_at(&made);
    fs::rename(made.join("hello.zip"), folder.join("hello.zip")).unwrap();
    // Made with `zip -P horse`.
    let secret = include_bytes!("fixtures/secret.zip");
    fs::write(folder.join("secret.zip"), secret).unwrap();
    let names = || {
        let mut names: Vec<_> = (fs::read_dir(&folder).unwrap().flatten())
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let both = ["hello.zip", "secret.zip"];
    let mut app = with_the_keyboard(&folder);
    let mouse = Mouse::new(&app);
    let command = |archive: &str, words: &str| {
        mouse.click(archive);
        press_with_ctrl(b'K'.into());
        thread::sleep(Duration::from_millis(500));
        write(words);
        thread::sleep(Duration::from_millis(500));
        press(VK_RETURN);
        thread::sleep(Duration::from_secs(2));
    };
    command("secret.zip", "EXTRACT HERE");
    let password = |value, prompt: &str| {
        until("The password prompt is ready", 10, || {
            mouse
                .reader
                .read(mouse.window)
                .iter()
                .any(|node| node.name.contains(prompt))
                .then_some(())
        });
        let (x, y) = until("The password field", 10, || {
            mouse.reader.middle(mouse.window, "edit", "Password")
        });
        click(x, y);
        write(value);
        mouse.click("Extract");
    };
    picture("extract password");
    assert_eq!(names(), both, "nothing without the password");
    password("NOPE", "This archive needs a password");
    picture("extract wrong password");
    assert_eq!(names(), both, "nothing with a wrong password");
    password("HORSE", "The password is wrong");
    let file = folder.join(r"secret\a.txt");
    until("The locked files", 20, || file.exists().then_some(()));
    assert_eq!(fs::read(&file).unwrap(), b"kept to yourself");
    thread::sleep(Duration::from_secs(1));
    picture("extracted with password");
    press(VK_ESCAPE);
    thread::sleep(Duration::from_secs(1));

    command("hello.zip", "EXTRACT TO");
    picture("extract to");
    // Browse, the box for a folder of its own, its name.
    for _ in 0..3 {
        press(VK_TAB);
    }
    press_with_ctrl(b'A'.into());
    write("CON");
    press(VK_RETURN);
    thread::sleep(Duration::from_secs(1));
    picture("extract to a device");
    assert_eq!(names(), ["hello.zip", "secret", "secret.zip"]);
    press_with_ctrl(b'A'.into());
    write("OTHER");
    press(VK_RETURN);
    let notes = folder.join(r"other\notes.md");
    until("The other folder", 20, || notes.exists().then_some(()));
    thread::sleep(Duration::from_secs(1));
    picture("extracted to");
    assert_eq!(
        fs::read(notes).unwrap(),
        fs::read(made.join("notes.md")).unwrap()
    );
    assert!(app.0.try_wait().unwrap().is_none());
    // The password isn't kept anywhere.
    holds_no(b"horse", &xx_core::paths::state_home().join("xxplorer"));
}

/// WIN-A05: test and extract a split archive starting at its last volume.
#[test]
#[ignore = "opens a window and takes the keyboard"]
fn a_split_archive_is_tested_and_retried_after_a_missing_volume() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (made, folder) = (root.join("made"), root.join("split archives"));
    fs::create_dir(&made).unwrap();
    fs::create_dir(&folder).unwrap();
    let members = [
        ("one.txt", b"the first member"),
        ("two.txt", b"the other member"),
    ];
    for (name, bytes) in members {
        fs::write(made.join(name), bytes).unwrap();
    }
    assert!(
        Command::new("tar")
            .args(["-a", "-cf", "split.zip", "one.txt", "two.txt"])
            .current_dir(&made)
            .status()
            .unwrap()
            .success()
    );
    let archive = fs::read(made.join("split.zip")).unwrap();
    let parts: Vec<_> = archive.chunks(archive.len().div_ceil(3)).collect();
    let names = ["split.zip.001", "split.zip.002", "split.zip.003"];
    assert_eq!(parts.len(), names.len());
    for (name, part) in names.into_iter().zip(&parts) {
        fs::write(folder.join(name), part).unwrap();
    }

    let app = with_the_keyboard(&folder);
    let mouse = Mouse::new(&app);
    let command = |words| {
        mouse.click(names[2]);
        until("The last volume is selected", 10, || {
            mouse
                .reader
                .read(mouse.window)
                .iter()
                .any(|node| node.name == names[2] && node.selected)
                .then_some(())
        });
        press_with_ctrl(b'K'.into());
        thread::sleep(Duration::from_millis(500));
        write(words);
        thread::sleep(Duration::from_millis(500));
        press(VK_RETURN);
    };
    let console = |what, words: &[&str]| {
        until(what, 20, || {
            let nodes = mouse.reader.read(mouse.window);
            words
                .iter()
                .all(|word| nodes.iter().any(|node| node.name.contains(word)))
                .then_some(())
        });
    };

    command("TEST ARCHIVE");
    console(
        "The integrity check passed",
        &["Extraction log", "one.txt", "two.txt", "no errors found"],
    );
    assert_eq!(
        fs::read_dir(&folder).unwrap().count(),
        3,
        "Test writes no files here"
    );
    press(VK_ESCAPE);
    until("The test console closed", 10, || {
        (!mouse
            .reader
            .read(mouse.window)
            .iter()
            .any(|node| node.name == "Extraction log"))
        .then_some(())
    });

    fs::remove_file(folder.join(names[1])).unwrap();
    until("The file list noticed the missing volume", 20, || {
        let nodes = mouse.reader.read(mouse.window);
        let has = |name| nodes.iter().any(|node| node.name == name);
        (has(names[2]) && !has(names[1])).then_some(())
    });
    command("EXTRACT HERE");
    console(
        "The console identifies the missing volume",
        &["split.zip.002", "nothing was published"],
    );
    assert_eq!(
        fs::read_dir(&folder).unwrap().count(),
        2,
        "No output from an incomplete set"
    );

    fs::write(folder.join(names[1]), parts[1]).unwrap();
    mouse.click("Retry");
    let out = folder.join("split");
    until("The split archive was extracted", 20, || {
        out.join("two.txt").is_file().then_some(())
    });
    for (name, bytes) in members {
        assert_eq!(fs::read(out.join(name)).unwrap(), bytes);
    }
    for (name, part) in names.into_iter().zip(parts) {
        assert_eq!(fs::read(folder.join(name)).unwrap(), part);
    }
}

fn click(x: i32, y: i32) {
    // SAFETY: moves the pointer.
    unsafe { SetCursorPos(x, y) };
    thread::sleep(Duration::from_millis(100));
    button(MOUSEEVENTF_LEFTDOWN);
    button(MOUSEEVENTF_LEFTUP);
    thread::sleep(Duration::from_millis(500));
}

fn holds_no(secret: &[u8], folder: &Path) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            holds_no(secret, &path);
        } else if let Ok(bytes) = fs::read(&path) {
            let there = bytes.windows(secret.len()).any(|part| part == secret);
            assert!(!there, "{path:?}");
        }
    }
}

/// WIN-CI03: each section of Settings, for a person to look at, and a switch that is saved.
#[test]
#[ignore = "opens a window and takes the keyboard"]
fn settings_are_shown_and_changed() {
    if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
        println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
        return;
    }
    let config = xx_core::paths::config_home().join("xxplorer/config.toml");
    assert!(!config.exists(), "{config:?} is somebody's");
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let mut app = with_the_keyboard(&root);
    press_with_ctrl(b'K'.into());
    answer("settings");
    thread::sleep(Duration::from_secs(1));
    for section in 0..13 {
        click(215, 186 + 27 * section);
        picture(&format!("settings {section:02} a"));
        // SAFETY: moves the pointer, and turns the wheel to the end.
        unsafe {
            SetCursorPos(600, 400);
            mouse_event(MOUSEEVENTF_WHEEL, 0, 0, -6000, 0);
        }
        thread::sleep(Duration::from_millis(500));
        picture(&format!("settings {section:02} b"));
    }

    // Files & folders: "Show hidden items".
    click(215, 186 + 27 * 2);
    for on in [true, false] {
        click(485, 166);
        until("The setting", 10, || {
            let text = fs::read_to_string(&config).ok()?;
            let line = text.lines().find(|line| line.starts_with("show_hidden"))?;
            line.ends_with(&on.to_string()).then_some(())
        });
        picture(&format!("settings hidden items {on}"));
    }
    fs::remove_file(config).unwrap();
    assert!(app.0.try_wait().unwrap().is_none());
}

/// A file of xxplorer's own that a test makes, on an account of the test's own; gone at its end.
struct OwnFile(PathBuf);

impl OwnFile {
    /// None unless `XXPLORER_TEST_ACCOUNT` says that the account is the test's.
    fn new(path: PathBuf) -> Option<Self> {
        if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
            println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
            return None;
        }
        assert!(!path.exists(), "{path:?} is somebody's");
        Some(Self(path))
    }

    fn text(&self) -> String {
        fs::read_to_string(&self.0).unwrap_or_default()
    }
}

impl Drop for OwnFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The mouse, on what a screen reader is told is in the window.
struct Mouse {
    window: HWND,
    reader: screen_reader::ScreenReader,
}

/// Where the sidebar ends: some of its places have the names of things beside it.
const SIDEBAR: i32 = 230;

impl Mouse {
    fn new(app: &App) -> Self {
        // The keyboard launcher may also restore other windows from the session.
        // SAFETY: no arguments. Only use the handle after checking that the test app owns it.
        let window = unsafe { GetForegroundWindow() };
        assert!(
            windows_of(app.0.id())
                .iter()
                .any(|(hwnd, _)| *hwnd == window)
        );
        Self {
            window,
            reader: screen_reader::ScreenReader::new(),
        }
    }

    fn find(&self, name: &str, sidebar: bool) -> Option<(i32, i32)> {
        (self.reader.read(self.window).into_iter())
            .find(|node| node.name == name && (node.at.0 < SIDEBAR) == sidebar)
            .map(|node| node.at)
    }

    fn wait(&self, name: &str, sidebar: bool) -> (i32, i32) {
        let start = Instant::now();
        loop {
            if let Some(at) = self.find(name, sidebar) {
                println!("{name} is at {at:?}");
                return at;
            }
            if start.elapsed() > Duration::from_secs(10) {
                screen_reader::print(name, &self.reader.read(self.window));
                picture("failed");
                panic!("no {name}");
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn click(&self, name: &str) {
        let (x, y) = self.wait(name, false);
        click(x, y);
    }

    fn sidebar(&self, name: &str) {
        let (x, y) = self.wait(name, true);
        click(x, y);
    }

    fn menu_at(&self, (x, y): (i32, i32)) {
        // SAFETY: moves the pointer.
        unsafe { SetCursorPos(x, y) };
        thread::sleep(Duration::from_millis(100));
        RIGHT.into_iter().for_each(button);
        thread::sleep(Duration::from_millis(700));
    }
}

/// `settings-s1-hidden.sh` on Windows (WIN-P05): what counts as hidden, Ctrl+H for each folder,
/// also after a restart, and the settings as they are edited by hand.
#[test]
#[ignore = "opens windows and types"]
fn hidden_items_are_shown_and_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let work = root.join("work");
    let src = work.join("src");
    fs::create_dir_all(src.join(".git")).unwrap();
    fs::create_dir(work.join(".cache")).unwrap();
    fs::write(src.join("main.rs"), "").unwrap();
    for name in [
        ".bashrc",
        "listed",
        "notes.txt",
        "notes.txt~",
        "secret.txt",
        "system.txt",
    ] {
        fs::write(work.join(name), "").unwrap();
    }
    fs::write(work.join(".hidden"), "listed\n").unwrap();
    for (mark, name) in [("+h", "secret.txt"), ("+s", "system.txt")] {
        let marked = Command::new("attrib")
            .arg(mark)
            .arg(work.join(name))
            .status();
        assert!(marked.unwrap().success());
    }
    let (here, inside) = (work.display().to_string(), src.display().to_string());
    let windows = Windows::new();
    let chosen = || {
        let lines = windows.pipe.locations().unwrap_or_default();
        lines[0].split('\t').nth(2).unwrap_or_default().to_owned()
    };
    let ctrl_h = || press_with_ctrl(b'H'.into());

    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    windows.counts("notes.txt, notes.txt~ and src", &here, 3);
    ctrl_h();
    windows.counts("everything", &here, 9);
    picture("hidden items");
    press(VK_HOME);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(chosen(), inside, "hidden items come last");
    press(VK_END);
    thread::sleep(Duration::from_millis(500));
    let last = chosen();
    let hidden = [".bashrc", ".hidden", "listed", "secret.txt", "system.txt"];
    assert!(
        hidden
            .iter()
            .any(|name| work.join(name) == Path::new(&last)),
        "{last:?} is last"
    );
    press(VK_HOME);
    press(VK_RETURN);
    windows.counts("src hides its own", &inside, 1);
    press_with(&[VK_MENU], VK_LEFT);
    windows.counts("Back", &here, 9);
    press_with_ctrl(b'Q'.into());
    let ended = until("it quits", 20, || app.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    drop(app);
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    windows.counts("after a restart", &here, 9);

    let config = xx_core::paths::config_home().join("xxplorer/config.toml");
    let Some(config) = OwnFile::new(config) else {
        return;
    };
    fs::create_dir_all(config.0.parent().unwrap()).unwrap();
    let write = |lines: &str| fs::write(&config.0, format!("[files]\n{lines}\n")).unwrap();
    write("hidden_folders = \"hide\"");
    windows.counts("without .cache", &here, 8);
    write("hidden_folders = \"hide\"\nhide_patterns = [\"*~\"]");
    thread::sleep(Duration::from_secs(1));
    windows.counts("a pattern is hidden, so it shows", &here, 8);
    ctrl_h();
    windows.counts("notes.txt and src", &here, 2);
    write("hide_patterns = [\"*~\"]\nhonour_hidden_file = false");
    windows.counts("and listed", &here, 3);
    write("show_hidden = true");
    windows.counts("everything again", &here, 9);
    windows.open(&[&src]);
    windows.counts("everything in src", &inside, 2);
    assert!(app.0.try_wait().unwrap().is_none());
}

/// `my-computer.sh` on Windows (WIN-Q06): the page's own items and sections, and a pinned file.
#[test]
#[ignore = "opens a window, and takes the keyboard and the mouse"]
fn my_computer_shows_folders_drives_and_pinned_files() {
    let Some(pinned) = OwnFile::new(xx_core::pinned::default_file()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    fs::write(root.join("budget.txt"), "").unwrap();
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&root, windows.key);
    let mouse = Mouse::new(&app);
    windows.counts("the folder", &root.display().to_string(), 1);
    let page = || {
        mouse.sidebar("My Computer");
        until("My Computer", 15, || {
            let lines = windows.pipe.locations().ok()?;
            let count = lines[0].strip_prefix("computer:\t")?;
            count.parse::<usize>().ok()
        })
    };

    press(VK_HOME);
    press_with(&[VK_SHIFT], VK_F10);
    thread::sleep(Duration::from_millis(700));
    mouse.click("Pin to My Computer");
    until("it is pinned", 10, || {
        let file = xx_core::pinned::Pinned::load(pinned.0.clone());
        file.is_pinned(&root.join("budget.txt")).then_some(())
    });
    let all = page();
    let region = mouse.wait("My Computer", false);
    mouse.wait("budget.txt", false);
    picture("my computer");

    // The home folder's list is under the page, and out of reach.
    let documents = KnownFolder::Documents.path().unwrap();
    press_with_ctrl(b'A'.into());
    press(VK_DELETE);
    thread::sleep(Duration::from_secs(1));
    assert!(documents.is_dir());
    assert_eq!(page(), all, "nothing was deleted");

    for hidden in [true, false] {
        mouse.menu_at((region.0, 140));
        picture(&format!("my computer menu {hidden}"));
        assert_eq!(mouse.find("Format a Drive…", false), None, "WIN-H06");
        mouse.click("Drives");
        until("the section is kept", 10, || {
            let file = xx_core::pinned::Pinned::load(pinned.0.clone());
            (file.section_hidden("drives") == hidden).then_some(())
        });
        let now = page();
        assert!(
            if hidden { now < all } else { now == all },
            "{now} of {all}"
        );
    }

    mouse.click("Unpin budget.txt");
    until("it is gone", 10, || {
        mouse.find("budget.txt", false).is_none().then_some(())
    });
    assert!(!pinned.text().contains("budget"), "{}", pinned.text());

    mouse.click("Documents");
    let there = format!("{}\t", documents.display());
    until("Documents", 15, || {
        let lines = windows.pipe.locations().ok()?;
        lines[0].starts_with(&there).then_some(())
    });
    assert!(app.0.try_wait().unwrap().is_none());
}

/// `gallery.sh` on Windows (WIN-Q06), with the Pictures folder moved, as OneDrive does.
#[test]
#[ignore = "opens a window, takes the keyboard and the mouse, and moves the Pictures folder"]
fn the_gallery_shows_the_pictures_folder() {
    let config = xx_core::paths::config_home().join("xxplorer/config.toml");
    let Some(config) = OwnFile::new(config) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let pictures = root.join("Cloud").join("Bilder");
    let library = "Photos Library.photoslibrary";
    for file in [
        "d.png",
        "clip.mp4",
        "family/c.jpg",
        "Trip/b.jpg",
        "Trip/beach/a.jpg",
        &format!("{library}/originals/0/e.jpg"),
        // Neither of these is a picture of the user's.
        &format!("{library}/resources/derivatives/e_1.jpg"),
        "Viewer Library/thumbs/ab/x.jpg",
    ] {
        let file = pictures.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "not really").unwrap();
    }
    let work = root.join("work");
    fs::create_dir_all(work.join("more")).unwrap();
    fs::write(work.join("more/f.jpg"), "elsewhere").unwrap();
    let folder = Setting::new(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
        "My Pictures",
    );
    folder.set("REG_EXPAND_SZ", pictures.to_str().unwrap());

    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    let here = work.display().to_string();
    windows.counts("the folder", &here, 1);
    mouse.sidebar("Gallery");
    windows.counts("the Gallery", "gallery:", 6);
    picture("gallery");
    let trip = pictures.join("Trip");
    mouse.click("Trip, 2 items");
    windows.counts("an album", &format!("gallery:{}", trip.display()), 2);
    mouse.click("beach, 1 item");
    let beach = trip.join("beach");
    windows.counts("its album", &format!("gallery:{}", beach.display()), 1);
    press_with(&[VK_MENU], VK_LEFT);
    windows.counts("Back", &format!("gallery:{}", trip.display()), 2);
    press_with(&[VK_MENU], VK_LEFT);
    windows.counts("Back again", "gallery:", 6);
    mouse.click("Videos");
    windows.counts("the video", "gallery:", 1);
    mouse.click("All");
    windows.counts("everything", "gallery:", 6);
    press_with_ctrl(b'A'.into());
    press(VK_DELETE);
    thread::sleep(Duration::from_secs(1));
    windows.counts("nothing was deleted", "gallery:", 6);
    assert!(pictures.join("d.png").exists() && trip.join("b.jpg").exists());

    windows.open(&[&work]);
    windows.counts("the folder again", &here, 1);
    press(VK_HOME);
    press_with(&[VK_SHIFT], VK_F10);
    thread::sleep(Duration::from_millis(700));
    mouse.click("Tools");
    picture("gallery menu");
    mouse.click("Add to Gallery");
    until("the folder is saved", 10, || {
        let folders = xx_core::config::Config::parse(&config.text())
            .0
            .gallery
            .folders?;
        (folders == [pictures.clone(), work.join("more")]).then_some(())
    });
    mouse.sidebar("Gallery");
    windows.counts("with the other folder", "gallery:", 7);
    picture("gallery with another folder");
    assert!(app.0.try_wait().unwrap().is_none());
}

/// A search that is saved is in the sidebar, runs in its folder from there, and is there after a
/// restart until it is removed (WIN-Q06).
#[test]
#[ignore = "opens windows, and takes the keyboard and the mouse"]
fn searches_are_saved() {
    let Some(saved) = OwnFile::new(xx_core::searches::default_file()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let work = root.join("work");
    fs::create_dir_all(work.join("sub")).unwrap();
    for name in ["report.txt", "sub/old report.txt", "sub/photo.png"] {
        fs::write(work.join(name), "").unwrap();
    }
    let here = work.display().to_string();
    let found = format!("search:{here}?report");
    let windows = Windows::new();
    let mut app = with_the_keyboard_and_pipe(&work, windows.key);
    let mouse = Mouse::new(&app);
    windows.counts("the folder", &here, 2);
    press_with_ctrl(b'F'.into());
    thread::sleep(Duration::from_millis(500));
    write("report");
    press(VK_RETURN);
    windows.counts("the search", &found, 2);
    mouse.click("More options");
    mouse.click("Save search…");
    thread::sleep(Duration::from_millis(700));
    press_with_ctrl(b'A'.into());
    answer("my reports");
    until("it is saved", 10, || {
        saved.text().contains("my reports").then_some(())
    });
    mouse.wait("my reports", true);
    picture("saved search");
    press_with_ctrl(b'Q'.into());
    let ended = until("it quits", 20, || app.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    drop(app);

    let mut app = with_the_keyboard_and_pipe(&root, windows.key);
    let mouse = Mouse::new(&app);
    windows.counts("another folder", &root.display().to_string(), 1);
    mouse.sidebar("my reports");
    windows.counts("it runs in its folder", &found, 2);
    mouse.menu_at(mouse.wait("my reports", true));
    let at = mouse.reader.middle(mouse.window, "menu item", "Remove");
    let (x, y) = at.expect("Remove");
    click(x, y);
    until("it is gone", 10, || {
        mouse.find("my reports", true).is_none().then_some(())
    });
    assert!(!saved.text().contains("my reports"), "{}", saved.text());
    assert!(app.0.try_wait().unwrap().is_none());
}

/// `xxdu-standalone` on Windows (WIN-U03): a report read back is the same, Disk Usage is an app
/// of its own whose later starts open a window in the first, and what it moves to the Recycle Bin
/// comes back with Undo.
#[test]
#[ignore = "opens windows and takes the keyboard"]
fn disk_usage_is_an_app_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let (first, next) = (root.join("first"), root.join("next one"));
    let large = first.join("large.bin");
    fs::create_dir_all(first.join("inner")).unwrap();
    fs::create_dir(&next).unwrap();
    fs::write(&large, vec![1; 3 << 20]).unwrap();
    fs::write(first.join("inner/small Ελ.txt"), vec![2; 100 << 10]).unwrap();
    fs::write(next.join("note.txt"), "text").unwrap();
    // For "Clean up".
    let built = first.join(r"app\target");
    fs::create_dir_all(&built).unwrap();
    fs::write(first.join(r"app\Cargo.toml"), "[package]").unwrap();
    fs::write(built.join("app.exe"), vec![3; 200 << 10]).unwrap();

    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let xxdu = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xxdu"));
        command.env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string());
        command
    };
    let run = |arguments: &[&Path]| {
        let ran = xxdu().args(arguments).output().unwrap();
        let said = String::from_utf8_lossy(&ran.stdout).into_owned();
        println!("{said}{}", String::from_utf8_lossy(&ran.stderr));
        (ran.status.code().unwrap(), said)
    };
    let [one, two] = ["one.json", "two.json"].map(|name| root.join(name));
    for report in [&one, &two] {
        assert_eq!(run(&[Path::new("--export"), report, &first]).0, 0);
    }
    let (code, said) = run(&[Path::new("--compare"), &one, &two]);
    assert!(code == 0 && said.contains("same: "), "{said}");
    assert!(
        said.contains("  large.bin") && !said.contains('?'),
        "{said}"
    );
    assert_eq!(run(&[Path::new("--export"), &two, &next]).0, 0);
    assert_eq!(run(&[Path::new("--compare"), &one, &two]).0, 1);
    // Not a folder but a device.
    assert_eq!(run(&[Path::new(r"\\.\PhysicalDrive0")]).0, 2);

    let pipe = Instance::for_test(Service::DiskUsage, key).unwrap();
    let lines = |what: &str, wanted: &dyn Fn(&[String]) -> bool| {
        let mut last = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(40) {
            last = pipe.locations().unwrap_or_default();
            if wanted(&last) {
                println!("{what}: {last:?}");
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        picture("disk usage failed");
        panic!("{what}: {last:?}");
    };
    let scanned = |folder: &Path| format!("du\t{}\tdone\t", folder.display());
    let chosen = format!("\t{}", large.display());

    let mut app = App(xxdu().arg(&first).spawn().unwrap());
    lines("the first folder", &|lines| {
        lines.len() == 1 && lines[0].starts_with(&scanned(&first))
    });
    let window = windows_of(app.0.id())[0].0;
    println!("its title is {:?}", windows_of(app.0.id()));
    // SAFETY: plain calls with this app's window, and the pointer.
    unsafe {
        SetWindowPos(window, HWND_TOPMOST, 0, 0, 1000, 720, 0);
        SetCursorPos(500, 12);
    }
    thread::sleep(Duration::from_secs(1));
    // Windows lets nobody take the keyboard but the person, so click the title bar.
    button(MOUSEEVENTF_LEFTDOWN);
    button(MOUSEEVENTF_LEFTUP);
    until("the keyboard", 10, || {
        // SAFETY: no arguments.
        (unsafe { GetForegroundWindow() } == window).then_some(())
    });
    picture("disk usage");
    press(VK_DOWN);
    lines("the largest is chosen", &|lines| {
        lines[0].ends_with(&chosen)
    });
    press(VK_DELETE);
    until("it is in the Recycle Bin", 20, || {
        (!large.exists()).then_some(())
    });
    thread::sleep(Duration::from_secs(2));
    picture("disk usage deleted");
    press_with_ctrl(b'Z'.into());
    until("it is back", 20, || large.exists().then_some(()));
    assert_eq!(fs::read(&large).unwrap(), vec![1; 3 << 20]);
    thread::sleep(Duration::from_secs(2));

    click(851, 87);
    thread::sleep(Duration::from_secs(1));
    press(VK_DOWN);
    picture("disk usage clean up");
    let chosen = format!("\t{}", built.display());
    lines("the build output is chosen", &|lines| {
        lines[0].ends_with(&chosen)
    });
    press(VK_DELETE);
    until("the build output is in the Recycle Bin", 20, || {
        (!built.exists()).then_some(())
    });
    assert!(first.join(r"app\Cargo.toml").exists());

    let mut second = App(xxdu().arg(&next).spawn().unwrap());
    let ended = until("the second start", 15, || second.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
    lines("another window in the first", &|lines| {
        lines.len() == 2 && lines.iter().any(|line| line.starts_with(&scanned(&next)))
    });
    picture("disk usage twice");
    let windows: Vec<HWND> = (windows_of(app.0.id()).into_iter())
        .map(|(window, _)| window)
        .collect();
    assert_eq!(windows.len(), 2);
    for window in windows {
        // SAFETY: a message to this app's window, as its Close button sends.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
    let ended = until("it ends", 20, || app.0.try_wait().unwrap());
    assert!(ended.success(), "{ended}");
}

/// T-MIG-01's other half: files of a newer xxplorer are left alone, and it says so (WIN-C03).
/// It writes into this account's own xxplorer folder, so only a test machine asks for it.
#[test]
#[ignore = "changes the account's xxplorer folder"]
fn files_of_a_newer_version_are_refused() {
    if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
        println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
        return;
    }
    let folder = xx_core::paths::state_home().join("xxplorer");
    let file = folder.join(xx_core::data_format::FILE);
    let session = folder.join(xx_core::session::SessionStore::FILE);
    let before = fs::read(&file).expect("the tests before started the app");
    let saved = fs::read(&session).unwrap();
    assert!(String::from_utf8_lossy(&before).starts_with("format = "));
    let newer = "format = 99\nwritten_by = \"9.9.9\"\n";
    fs::write(&file, newer).unwrap();
    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let mut app = App(Command::new(env!("CARGO_BIN_EXE_xxplorer"))
        .env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
        .stdout(Stdio::null())
        .spawn()
        .unwrap());
    let process = app.0.id();
    let start = Instant::now();
    let titles = loop {
        let titles: Vec<_> = windows_of(process).into_iter().map(|w| w.1).collect();
        if !titles.is_empty() || start.elapsed() > Duration::from_secs(40) {
            break titles;
        }
        thread::sleep(Duration::from_millis(50));
    };
    picture("newer files");
    let waiting = app.0.try_wait().unwrap().is_none();
    let left = fs::read_to_string(&file).unwrap();
    drop(app);
    fs::write(&file, before).unwrap();
    assert_eq!(titles, ["xxplorer can't start"]);
    assert!(waiting, "it ended before the message was read");
    assert_eq!(left, newer);
    assert_eq!(fs::read(&session).unwrap(), saved);
}

#[test]
fn the_programs_have_their_icon_and_details() {
    for (program, id, title) in [
        (env!("CARGO_BIN_EXE_xxplorer"), "Xxplorer", "xxplorer"),
        (
            env!("CARGO_BIN_EXE_xxdu"),
            "DiskUsage",
            "xxplorer Disk Usage",
        ),
        (
            env!("CARGO_BIN_EXE_xximg"),
            "DiskImager",
            "xxplorer Disk Imager",
        ),
        (
            env!("CARGO_BIN_EXE_xxplorer-thumbnailer"),
            "Xxplorer",
            "xxplorer Thumbnailer",
        ),
    ] {
        let bytes = fs::read(program).unwrap();
        for size in [16, 256] {
            let icon = format!(
                "{}/../../assets/icons/hicolor/{size}x{size}/apps/dev.xxplorer.{id}.png",
                env!("CARGO_MANIFEST_DIR")
            );
            let icon = fs::read(icon).unwrap();
            let mut starts = places(&bytes, &icon[..64]);
            assert!(
                starts.any(|at| bytes[at..].starts_with(&icon)),
                "{program} has no icon of {size}"
            );
        }
        let script = "$v = (Get-Item $env:PROGRAM).VersionInfo; \
            \"$($v.FileDescription)|$($v.ProductName)|$($v.ProductVersion)\"";
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .env("PROGRAM", program)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("{title}|xxplorer|{}", env!("CARGO_PKG_VERSION"))
        );
        let manifest = embedded_manifest(program);
        for (setting, expected) in [
            ("long paths", ">true</longPathAware>"),
            ("DPI awareness", ">PerMonitorV2</dpiAwareness>"),
            ("execution level", "level=\"asInvoker\""),
            ("supported OS", "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"),
        ] {
            assert!(
                manifest.contains(expected),
                "{program} manifest lacks {setting}"
            );
        }
    }
}

fn embedded_manifest(program: &str) -> String {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LoadLibraryExW, LoadResource, LockResource,
        SizeofResource,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::RT_MANIFEST;

    let wide: Vec<_> = program.encode_utf16().chain([0]).collect();
    // Win32 interprets this argument as resource ID 1, the process manifest.
    let application_manifest = std::ptr::without_provenance::<u16>(1);
    // SAFETY: the path is NUL-terminated. The executable is mapped as data without running
    // its code. Each handle is checked, and the resource is copied before the module is freed.
    unsafe {
        let module = LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE,
        );
        assert!(!module.is_null(), "could not open resources in {program}");
        let resource = FindResourceW(module, application_manifest, RT_MANIFEST);
        assert!(!resource.is_null(), "{program} has no application manifest");
        let size = SizeofResource(module, resource) as usize;
        let data = LoadResource(module, resource);
        assert!(!data.is_null(), "could not load the manifest in {program}");
        let data = LockResource(data).cast::<u8>();
        assert!(!data.is_null(), "could not read the manifest in {program}");
        let manifest = std::slice::from_raw_parts(data, size).to_vec();
        assert_ne!(FreeLibrary(module), 0);
        String::from_utf8(manifest).expect("the application manifest is UTF-8")
    }
}

fn places<'a>(bytes: &'a [u8], start: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = start[0];
    (0..bytes.len()).filter(move |&at| bytes[at] == first && bytes[at..].starts_with(start))
}

/// One value of this account's registry, put back at the end.
struct Setting {
    key: &'static str,
    value: &'static str,
    /// Its kind and data.
    before: Option<(String, String)>,
}

impl Setting {
    fn new(key: &'static str, value: &'static str) -> Self {
        let before = reg(&["query", key, "/v", value]).and_then(|said| {
            let line = (said.lines()).find_map(|line| line.trim().strip_prefix(value))?;
            let (kind, data) = line.trim().split_once(char::is_whitespace)?;
            Some((kind.to_owned(), data.trim().to_owned()))
        });
        println!("{value} was {before:?}");
        Self { key, value, before }
    }

    fn set(&self, kind: &str, data: &str) {
        let to = [
            "add", self.key, "/v", self.value, "/t", kind, "/d", data, "/f",
        ];
        assert!(reg(&to).is_some(), "{} {}", self.key, self.value);
        tell_windows();
    }
}

impl Drop for Setting {
    fn drop(&mut self) {
        let done = match &self.before {
            Some((kind, data)) => reg(&[
                "add", self.key, "/v", self.value, "/t", kind, "/d", data, "/f",
            ]),
            None => reg(&["delete", self.key, "/v", self.value, "/f"]),
        };
        println!("{} is back: {}", self.value, done.is_some());
        tell_windows();
    }
}

fn reg(arguments: &[&str]) -> Option<String> {
    let ran = Command::new("reg").args(arguments).output().unwrap();
    (ran.status.success()).then(|| String::from_utf8_lossy(&ran.stdout).into_owned())
}

/// As Windows' Settings does after a change of the colours.
fn tell_windows() {
    let what: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
    // SAFETY: the text outlives the call, which waits a second at most for each window.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            std::ptr::null_mut(),
        );
    }
}

/// The colours that Windows' Settings picks, as `0xAABBGGRR`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Colours {
    start: u32,
    accent: u32,
}

/// Windows' Settings changes the accent colour with this too. It has a number and no name.
fn uxtheme(number: usize) -> unsafe extern "system" fn() -> isize {
    let name: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
    // SAFETY: a library of Windows itself, which stays loaded.
    unsafe {
        let library = LoadLibraryW(name.as_ptr());
        GetProcAddress(library, number as *const u8).expect("uxtheme has it")
    }
}

fn accent() -> u32 {
    let mut now = Colours::default();
    // SAFETY: 120 is GetUserColorPreference(colours, reload), which fills in the colours.
    unsafe {
        let get: unsafe extern "system" fn(*mut Colours, i32) -> i32 =
            std::mem::transmute(uxtheme(120));
        assert!(get(&mut now, 0) >= 0);
    }
    now.accent
}

fn set_accent(colour: u32) {
    let wanted = Colours {
        start: colour,
        accent: colour,
    };
    // SAFETY: 122 is SetUserColorPreference(colours, force), which reads the colours.
    unsafe {
        let set: unsafe extern "system" fn(*const Colours, i32) -> i32 =
            std::mem::transmute(uxtheme(122));
        assert!(set(&wanted, 1) >= 0);
    }
}

fn contrast_theme(on: bool) {
    let mut wanted = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    // SAFETY: Windows fills in the structure, then reads it; its text stays Windows' own.
    unsafe {
        let size = wanted.cbSize;
        let at = (&raw mut wanted).cast();
        assert_ne!(SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, at, 0), 0);
        wanted.dwFlags = match on {
            true => wanted.dwFlags | HCF_HIGHCONTRASTON,
            false => wanted.dwFlags & !HCF_HIGHCONTRASTON,
        };
        let at = (&raw mut wanted).cast();
        assert_ne!(
            SystemParametersInfoW(SPI_SETHIGHCONTRAST, size, at, SPIF_SENDCHANGE),
            0
        );
    }
}

/// WIN-X02 and WIN-X03: light and dark, the accent colour, the text size and a contrast theme
/// change in Windows while the window is open.
#[test]
#[ignore = "opens a window and changes this account's colours"]
fn the_window_follows_windows_settings() {
    if std::env::var_os("XXPLORER_TEST_ACCOUNT").is_none() {
        println!("skipped: XXPLORER_TEST_ACCOUNT is not set");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("colours");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("one.txt"), "1").unwrap();
    let config = xx_core::paths::config_home().join("xxplorer/config.toml");
    assert!(!config.exists(), "{config:?} is somebody's");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "[appearance]\ntheme = \"system\"\naccent = \"plasma\"\n",
    )
    .unwrap();

    let light = Setting::new(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    );
    let text = Setting::new(r"HKCU\Software\Microsoft\Accessibility", "TextScaleFactor");
    light.set("REG_DWORD", "1");
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxplorer"));
    let app = with_the_keyboard_from(command.env("XXPLORER_WINDOWS_TEST_PIPE", "77"), &folder);
    press(VK_HOME);
    // The sidebar's lower corner.
    let ground = || brightness(20, 690);
    let turns = |what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            if start.elapsed() > Duration::from_secs(20) {
                picture("failed");
                panic!("{what}: {}", ground());
            }
            thread::sleep(Duration::from_millis(100));
        }
        println!("{what}: {} ms", start.elapsed().as_millis());
        picture(what);
    };
    turns("colours light", &|| ground() > 600);

    // The bar beside the chosen row has the accent colour.
    let bar = |[red, green, blue]: [u8; 3]| green > 100 && red < 90 && blue < 90;
    let before = accent();
    set_accent(0xff00_a000);
    turns("colours green", &|| {
        (100..200).any(|y| bar(pixel(202, y)) || bar(pixel(203, y)))
    });
    set_accent(before);

    light.set("REG_DWORD", "0");
    turns("colours dark", &|| ground() < 100);
    light.set("REG_DWORD", "1");
    turns("colours light again", &|| ground() > 600);

    // Windows says nothing of the text size here: it is read when the window comes back. The
    // sidebar grows with the text.
    let edge = || (150..400).find(|&x| brightness(x, 690) != ground());
    let narrow = edge();
    text.set("REG_DWORD", "150");
    let window = windows_of(app.0.id())[0].0;
    let mut other = App(Command::new("notepad").spawn().unwrap());
    until("Another window", 20, || {
        // SAFETY: no arguments.
        (unsafe { GetForegroundWindow() } != window).then_some(())
    });
    let _ = other.0.kill();
    front(window);
    turns("colours large text", &|| edge() > narrow);

    contrast_theme(true);
    turns("colours contrast", &|| ground() == 0);
    contrast_theme(false);
    turns("colours contrast over", &|| ground() != 0);
    fs::remove_file(config).unwrap();
}

/// Windows equivalent of properties-tabs.sh (WIN-V05).
#[test]
#[ignore = "opens Windows desktop windows and uses the mouse and keyboard"]
fn properties_show_folder_totals_file_checksums_and_security() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let folder = root.join("Photos");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("first.txt"), [b'a'; 8192]).unwrap();
    fs::write(folder.join("second.txt"), [b'b'; 8192]).unwrap();
    let stem = format!("properties-{}", root.file_name().unwrap().to_string_lossy());
    let name = format!("{stem}.txt");
    fs::write(root.join(&name), b"abc").unwrap();

    let app = with_the_keyboard(&root);
    let window = windows_of(app.0.id())[0].0;
    let reader = screen_reader::ScreenReader::new();
    let activate = |kind, name| {
        let (x, y) = until(name, 10, || reader.middle(window, kind, name));
        click(x, y);
    };
    let expect = |what: &str, predicate: &dyn Fn(&screen_reader::Node) -> bool| {
        until(what, 10, || {
            reader.read(window).iter().any(predicate).then_some(())
        });
    };
    activate("option", "Photos");
    press_with(&[VK_MENU], VK_RETURN);
    expect("Folder total", &|n| n.name.contains("2 files"));
    expect("Folder allocation", &|n| n.name.ends_with(" on disk"));
    press(VK_ESCAPE);

    press_with_ctrl(0x41); // A
    press_with(&[VK_MENU], VK_RETURN);
    expect("Selected file and folder", &|n| {
        n.name == "Selected: 1 folder, 1 file"
    });
    expect("Combined total", &|n| {
        n.name.starts_with("Size: ") && n.name.contains("3 files")
    });
    press(VK_ESCAPE);

    activate("option", &name);
    press_with(&[VK_MENU], VK_RETURN);
    expect("File owner", &|n| n.name.starts_with("Owner: "));
    expect("Effective access", &|n| {
        n.name == "Permissions: You can read, change and delete it"
    });
    activate("tab item", "Checksums");
    activate("button", "Calculate checksums");
    expect("SHA-256 of abc", &|n| {
        n.name == "SHA-256: ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    });

    activate("tab item", "General");
    activate("button", "Windows Properties…");
    let dialog = until("Windows Properties for the fixture", 10, || {
        [&name, &stem].into_iter().find_map(|name| {
            let title: Vec<_> = format!("{name} Properties")
                .encode_utf16()
                .chain([0])
                .collect();
            // SAFETY: the class and the fixture's exact title are NUL-terminated.
            let window = unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(
                    windows_sys::w!("#32770"),
                    title.as_ptr(),
                )
            };
            (!window.is_null()).then_some(window)
        })
    });
    let _close = Explorer(dialog);
    until("Select Security in the native dialog", 10, || {
        reader.select_tab(dialog, "Security")
    });
    until("Advanced security in the native dialog", 10, || {
        reader.middle(dialog, "button", "Advanced")
    });
}

/// Windows Drive Properties shows health and opens the native Tools page (WIN-H07).
#[test]
#[ignore = "opens a Windows desktop window"]
fn drive_properties_show_the_storage_providers_health() {
    let mount = std::env::var_os("XXPLORER_TEST_HEALTH_ROOT").map_or_else(
        || xx_core::paths::root_of(&KnownFolder::Windows.path().unwrap()).to_owned(),
        PathBuf::from,
    );
    let mounted = xx_sys::mounts::current_volumes()
        .into_iter()
        .find(|volume| volume.mount_point.as_ref() == Some(&mount))
        .expect("the local drive is listed");
    let label = mounted.label;
    let tools = xx_sys::drive_tools::windows_drive_tools(&mount).expect("a local Windows mount");
    let health: Vec<_> = if tools.drives.is_empty() {
        vec!["Status: Not reported".to_owned()]
    } else {
        tools
            .drives
            .iter()
            .map(|drive| format!("{}: {}", drive.name, drive.verdict.label()))
            .collect()
    };
    let telemetry = match tools.drives.as_slice() {
        [drive] if drive.worn_percent.is_some() => Some(drive),
        _ => None,
    };
    if std::env::var_os("XXPLORER_TEST_REQUIRE_NVME").is_some() {
        assert!(
            telemetry.is_some(),
            "expected a native NVMe log for this drive"
        );
    }

    let fixture = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(fixture.path()).unwrap();
    fs::create_dir(root.join("ordinary folder")).unwrap();
    let windows = Windows::new();
    let app = App(windows
        .command(&[&root])
        .env("XXPLORER_MULTI_INSTANCE", "1")
        .spawn()
        .unwrap());
    let title = root.file_name().unwrap().to_string_lossy();
    let window = until("the test window", 40, || {
        windows_of(app.0.id())
            .into_iter()
            .find(|(_, name)| name.starts_with(title.as_ref()))
            .map(|(window, _)| window)
    });
    // SAFETY: this positions only the window created by the test.
    assert_ne!(
        unsafe { SetWindowPos(window, HWND_TOPMOST, 0, 0, 1000, 820, 0) },
        0
    );
    // SAFETY: this activates only the window created by the test.
    unsafe { SetForegroundWindow(window) };
    let client_point = |(x, y)| {
        let mut point = POINT { x, y };
        let mut client = RECT::default();
        // SAFETY: convert UI Automation's screen coordinates for the owned fixture window.
        unsafe {
            assert_ne!(ScreenToClient(window, &mut point), 0);
            assert_ne!(GetClientRect(window, &mut client), 0);
        }
        ((0..client.right).contains(&point.x) && (0..client.bottom).contains(&point.y))
            .then_some(point)
    };
    let click_control = |point: POINT, messages: [u32; 2]| {
        let x = i16::try_from(point.x).unwrap();
        let y = i16::try_from(point.y).unwrap();
        let position = LPARAM::from(x) | (LPARAM::from(y) << 16);
        for message in messages {
            // SAFETY: each mouse message and its coordinates go to the fixture window.
            assert_ne!(unsafe { PostMessageW(window, message, 0, position) }, 0);
        }
    };
    let left = [WM_LBUTTONDOWN, WM_LBUTTONUP];
    let right = [WM_RBUTTONDOWN, WM_RBUTTONUP];
    let reader = screen_reader::ScreenReader::new();
    let control = |name: &str| {
        until(name, 15, || {
            reader
                .read(window)
                .into_iter()
                .filter(|node| node.name == name)
                .find_map(|node| client_point(node.at))
        })
    };
    click_control(control("ordinary folder"), right);
    click_control(control("Properties"), left);
    until("ordinary folder Properties", 10, || {
        let nodes = reader.read(window);
        nodes
            .iter()
            .any(|node| node.kind == "tab item" && node.name == "General")
            .then(|| {
                assert!(
                    !nodes
                        .iter()
                        .any(|node| (node.kind == "tab item" && node.name == "Drive")
                            || node.name == "Check or Optimize…")
                );
            })
    });
    click_control(control("Close"), left);
    until("ordinary folder Properties closed", 10, || {
        (!reader
            .read(window)
            .iter()
            .any(|node| node.kind == "tab item" && node.name == "General"))
        .then_some(())
    });

    let usage_label = format!("{label}, ");
    let volume = until("the local volume sidebar row", 15, || {
        reader
            .read(window)
            .into_iter()
            .filter(|node| {
                node.kind == "button" && (node.name == label || node.name.starts_with(&usage_label))
            })
            .find_map(|node| client_point(node.at))
    });
    click_control(volume, right);
    let properties = control("Properties");
    if mounted.kind == xx_sys::mounts::VolumeKind::Root {
        assert!(
            !reader
                .read(window)
                .iter()
                .any(|node| node.name == "Format…")
        );
    }
    click_control(properties, left);
    until("the Drive tab reports the backing disk health", 20, || {
        let nodes = reader.read(window);
        (nodes
            .iter()
            .any(|node| node.kind == "tab item" && node.name == "Drive")
            && health.iter().all(|expected| {
                nodes
                    .iter()
                    .flat_map(|node| [&node.name, &node.value])
                    .any(|text| text.starts_with(expected))
            }))
        .then_some(())
    });
    if let Some(drive) = telemetry {
        let wear = format!(
            "Wear: {}% of its rated endurance",
            drive.worn_percent.unwrap()
        );
        let nodes = reader.read(window);
        let speech = || nodes.iter().flat_map(|node| [&node.name, &node.value]);
        assert!(speech().any(|text| *text == wear));
        assert!(speech().any(|text| text.starts_with("Powered on: ")));
        if let Some(why) = drive.verdict.detail() {
            assert!(speech().any(|text| text.contains(why)));
        }
        if drive.temperature_c.is_some() {
            assert!(speech().any(|text| text.starts_with(&drive.name) && text.contains(" °C")));
        }
    }

    click_control(control("Check or Optimize…"), left);
    let tools = until("native drive Properties opens on Tools", 20, || {
        windows_of(app.0.id())
            .into_iter()
            .filter(|(candidate, _)| *candidate != window)
            .find_map(|(candidate, _)| {
                reader
                    .read(candidate)
                    .iter()
                    .any(|node| node.kind == "tab item" && node.name == "Tools" && node.selected)
                    .then_some(candidate)
            })
    });
    let _close = Explorer(tools);
    let nodes = reader.read(tools);
    for label in ["Check", "Optimize"] {
        assert!(
            nodes
                .iter()
                .any(|node| node.kind == "button" && node.name == label)
        );
    }
}

/// WIN-CI05: measure when external changes reach the folder shown by the app.
#[test]
#[ignore = "opens a Windows desktop window"]
fn external_changes_reach_the_open_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    let old = root.join("watch-old.txt");
    let new = root.join("watch-new.txt");
    fs::write(root.join("unchanged.txt"), "watch fixture").unwrap();
    fs::write(&old, "watch fixture").unwrap();

    let key = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let app = App(Command::new(env!("CARGO_BIN_EXE_xxplorer"))
        .env("XXPLORER_WINDOWS_TEST_PIPE", key.to_string())
        .stdout(Stdio::null())
        .arg(&root)
        .spawn()
        .unwrap());
    let name = root.file_name().unwrap().to_string_lossy();
    let window = until("The watched folder's window", 40, || {
        windows_of(app.0.id())
            .into_iter()
            .find_map(|(window, title)| title.starts_with(name.as_ref()).then_some(window))
    });
    let reader = screen_reader::ScreenReader::new();
    let shown = |old: bool, new: bool| {
        let nodes = reader.read(window);
        let has = |name| {
            nodes
                .iter()
                .any(|node| node.kind == "option" && node.name == name)
        };
        (has("unchanged.txt") && has("watch-old.txt") == old && has("watch-new.txt") == new)
            .then_some(())
    };
    until("Initial folder contents", 10, || shown(true, false));
    fs::remove_file(&old).unwrap();
    until("Watcher ready", 10, || shown(false, false));

    for _ in 0..5 {
        fs::write(&old, "watch fixture").unwrap();
        until("Created file visible", 10, || shown(true, false));

        fs::rename(&old, &new).unwrap();
        until("Rename visible", 10, || shown(false, true));

        fs::remove_file(&new).unwrap();
        until("Removed file gone", 10, || shown(false, false));
    }
}

/// WIN-N07: drive letters owned by existing WinFsp providers open from Network.
#[test]
#[ignore = "opens a window and needs three explicit WinFsp test mounts"]
fn winfsp_drives_open_from_network_places() {
    let Ok(roots) = std::env::var("XXPLORER_TEST_WINFSP_MOUNTS") else {
        println!("skipped: XXPLORER_TEST_WINFSP_MOUNTS is not set");
        return;
    };
    let roots: Vec<_> = roots.split(';').map(PathBuf::from).collect();
    let fixtures = [
        ("win-n07-memfs.txt", "NTFS"),
        ("win-n07-rclone-fixed.txt", "fuse.rclone"),
        ("win-n07-rclone-network.txt", "WinFsp"),
    ];
    assert_eq!(roots.len(), fixtures.len());
    let native = xx_winapi::volumes::drive_letters();
    let volumes = xx_sys::mounts::current_volumes();
    let fixture = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(fixture.path()).unwrap();
    let title = folder.file_name().unwrap().to_string_lossy();
    let windows = Windows::new();
    let app = App(windows
        .command(&[&folder])
        .env("XXPLORER_MULTI_INSTANCE", "1")
        .spawn()
        .unwrap());
    let window = until("the Network fixture window", 40, || {
        windows_of(app.0.id())
            .into_iter()
            .find_map(|(window, name)| name.starts_with(title.as_ref()).then_some(window))
    });
    let reader = screen_reader::ScreenReader::new();
    for (root, (file, filesystem)) in roots.iter().zip(fixtures) {
        assert!(root.is_absolute() && root.parent().is_none());
        let drive = native
            .iter()
            .find(|drive| root == Path::new(&format!("{}:\\", drive.letter)));
        assert!(
            drive.is_some_and(|drive| drive.winfsp),
            "{root:?} is not a WinFsp fixture"
        );
        let volume = volumes
            .iter()
            .find(|volume| volume.mount_point.as_ref() == Some(root))
            .expect("the fixture is listed");
        assert_eq!(volume.kind, xx_sys::mounts::VolumeKind::Network);
        assert_eq!(volume.fs_type, filesystem);
        assert!(!volume.can_unmount && !volume.can_eject);
        let label = &volume.label;
        until("the mounted drive is in the Network section", 15, || {
            let nodes = reader.read(window);
            let index = nodes
                .iter()
                .position(|node| node.kind == "button" && &node.name == label)?;
            let section = nodes[..index].iter().rfind(|node| node.kind == "heading")?;
            assert_eq!(section.name, "Network", "sidebar location of {label}");
            Some(())
        });
        until(
            "the mounted drive's sidebar action is available",
            10,
            || reader.invoke(window, "button", label),
        );
        until("the existing mount opens from Network", 15, || {
            reader
                .read(window)
                .iter()
                .any(|node| node.kind == "option" && node.name == file)
                .then_some(())
        });
    }
}

/// WIN-X06: what Narrator learns of the window, its dialogs and menus.
#[test]
#[ignore = "opens windows and types"]
fn a_screen_reader_reads_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("Inner")).unwrap();
    for name in ["apple.txt", "pear.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    let app = with_the_keyboard(&root);
    let window = windows_of(app.0.id())[0].0;
    let reader = screen_reader::ScreenReader::new();
    let look = |what: &str| {
        thread::sleep(Duration::from_millis(1500));
        let nodes = reader.read(window);
        screen_reader::print(what, &nodes);
        for node in &nodes {
            let named = [
                "button",
                "edit",
                "list item",
                "menu item",
                "check box",
                "combo box",
            ];
            assert!(
                !named.contains(&node.kind.as_str()) || !node.name.is_empty(),
                "{what}: a nameless {node:?}"
            );
        }
        nodes
    };
    let at = || reader.focused().map(|node| node.name).unwrap_or_default();
    let chosen = |nodes: &[screen_reader::Node]| -> Vec<String> {
        (nodes.iter().filter(|node| node.selected))
            .map(|node| node.name.clone())
            .collect()
    };
    let has = |nodes: &[screen_reader::Node], kind: &str, name: &str| {
        assert!(
            nodes
                .iter()
                .any(|node| node.kind == kind && node.name == name),
            "no {kind} {name:?}"
        );
    };

    // The window describes itself only once someone asks.
    until("a description", 15, || {
        let nodes = reader.read(window);
        nodes.iter().any(|node| node.name == "Home").then_some(())
    });
    let folder = look("a folder");
    for name in [
        "Home",
        "Desktop",
        "Recycle Bin",
        "Back",
        "Forward",
        "New tab",
        "Hide sidebar",
        "More options",
    ] {
        has(&folder, "button", name);
    }
    for name in ["Inner", "apple.txt", "pear.txt"] {
        has(&folder, "option", name);
    }
    for name in ["Places", "Recent", "Search for", "Devices"] {
        has(&folder, "heading", name);
    }
    assert_eq!(chosen(&folder), [""; 0]);

    // Give the file list the keyboard even when saved jobs cover the bottom of the window.
    let (x, y) = until("the first file-list row", 10, || {
        reader.middle(window, "option", "Inner")
    });
    click(x, y);
    press(VK_HOME);
    press(VK_DOWN);
    assert_eq!(chosen(&look("the second item")), ["apple.txt"]);
    // SAFETY: no arguments. Distinguish keyboard takeover from a UI Automation focus failure.
    assert_eq!(unsafe { GetForegroundWindow() }, window);
    assert_eq!(at(), "apple.txt");

    press_with(&[VK_SHIFT], VK_F10);
    has(&look("its menu"), "menu item", "Move to Recycle Bin");
    if std::env::var_os("XXPLORER_TEST_MENU_A11Y").is_some() {
        // Run against the mkit context-menu candidate until its pin advances.
        let before = at();
        press(VK_DOWN);
        until("UI Automation follows the menu arrow", 10, || {
            let row = reader.focused()?;
            (row.kind == "menu item" && row.name != before).then_some(())
        });
        until("UI Automation invokes the Rename menu item", 10, || {
            reader.invoke(window, "menu item", "Rename…")
        });
    } else {
        press(VK_ESCAPE);
        press(VK_F2);
    }
    let name = look("renaming");
    assert!(
        name.iter()
            .any(|node| node.focused && node.value == "apple.txt")
    );
    press(VK_ESCAPE);

    press_with(&[VK_SHIFT], VK_DELETE);
    let dialog = look("deleting");
    has(&dialog, "text", "Permanently delete 1 selected item?");
    has(&dialog, "button", "Delete");
    press(VK_ESCAPE);
    until("the delete dialog has closed", 10, || {
        (!reader
            .read(window)
            .iter()
            .any(|node| node.kind == "dialog" && node.name == "Delete permanently"))
        .then_some(())
    });
    until("keyboard focus is back in the file list", 10, || {
        reader
            .read(window)
            .iter()
            .any(|node| node.name == "apple.txt" && node.focused)
            .then_some(())
    });

    press_with_ctrl(b'K'.into());
    until("the palette input has keyboard focus", 20, || {
        reader
            .read(window)
            .iter()
            .any(|node| node.name == "Type a command or folder" && node.focused)
            .then_some(())
    });
    write("appearance");
    until("the palette selected Settings: Appearance", 10, || {
        let nodes = reader.read(window);
        let typed = nodes
            .iter()
            .any(|node| node.name == "Type a command or folder" && node.value == "appearance");
        let result = nodes
            .iter()
            .any(|node| node.name == "Settings: Appearance" && node.selected);
        (typed && result).then_some(())
    });
    press(VK_RETURN);
    let settings = look("settings");
    assert!(chosen(&settings).contains(&"Appearance".to_owned()));
}
