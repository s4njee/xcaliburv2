//! The Mac's end-to-end checks talk to the app over a Unix socket (MAC-T3), as those on Linux do
//! over D-Bus. Only builds with the `test-socket` feature have it, and only when
//! `XXPLORER_TEST_SOCKET` names where to put it. One command a line, one line of JSON back:
//!
//! - `locations`: the lines of D-Bus `Locations`
//! - `windows`: each window's title
//! - `key KEYS…`: press each, written as in the keymap (`cmd-shift-n`)
//! - `type TEXT`: press each character's key
//! - `menu ID`: a command of the item menu, run on the selection as the menu bar does
//! - `click X Y [right] [CLICKS]`: at a point of the front window, in its pixels
//! - `size W H`: resize the front window
//! - `usage`: seconds of processor time, bytes of memory and wakeups so far
//! - `draw`: draw the front window, and how many milliseconds that took on the UI thread
//! - `undo`: what Edit ▸ Undo would take back, null for nothing, false while it is busy
//! - `open PATH`: show a folder; the milliseconds until its first items are drawn, and all
//! - `scroll X Y DELTA FRAMES`: turn the wheel at a point by DELTA before each of FRAMES frames;
//!   the milliseconds each took on the UI thread
//! - `shot PATH`: the front window as a PNG (with the `test-shots` feature)
//! - `quit`

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PlatformInput, ScrollDelta, ScrollWheelEvent, point, size,
};
use serde_json::{Value, json};
use xx_sys::dbus::{LocationsSnapshot, OpenTarget, Request};
use xx_sys::test_input;

/// Where the socket goes, if this run is a check.
pub fn wanted() -> Option<PathBuf> {
    std::env::var_os("XXPLORER_TEST_SOCKET").map(PathBuf::from)
}

pub fn serve(path: PathBuf, snapshot: LocationsSnapshot, cx: &mut App) {
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("xxplorer: the test socket {}: {e}", path.display());
            std::process::exit(1);
        }
    };
    let (tx, rx) = async_channel::unbounded::<(String, std::sync::mpsc::Sender<Value>)>();
    std::thread::Builder::new()
        .name("test-socket".into())
        .spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let Ok(mut out) = stream.try_clone() else {
                    continue;
                };
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let (reply, answer) = std::sync::mpsc::channel();
                    if tx.send_blocking((line, reply)).is_err() {
                        return;
                    }
                    let answer = answer.recv().unwrap_or(Value::Null);
                    if writeln!(out, "{answer}").is_err() {
                        break;
                    }
                }
            }
        })
        .expect("a thread for the test socket");
    cx.spawn(async move |cx| {
        while let Ok((line, reply)) = rx.recv().await {
            // Not inside an update: AppKit hands the events straight back to GPUI.
            let answer = if let Some(keys) = line.strip_prefix("key ") {
                press(keys.split(' ').map(str::to_owned), cx)
            } else if let Some(text) = line.strip_prefix("type ") {
                let keys = text.chars().map(|c| match c {
                    ' ' => "space".to_owned(),
                    c => c.to_string(),
                });
                press(keys, cx)
            } else if let Some(path) = line.strip_prefix("open ") {
                open(path, &snapshot, cx).await
            } else {
                cx.update(|cx| run(&line, &snapshot, cx))
            };
            let _ = reply.send(match answer {
                Ok(value) => json!({ "ok": value }),
                Err(error) => json!({ "error": error }),
            });
            if line == "quit" {
                test_input::release_clipboard();
                // A job that is just ending would have it ask first.
                xx_sys::quit::allow();
                cx.update(|cx| cx.quit());
            }
        }
    })
    .detach();
}

/// The window keys go to: the active one, else the newest of what is open.
fn front(cx: &App) -> Result<AnyWindowHandle, String> {
    (cx.active_window())
        .or_else(|| cx.window_stack()?.first().copied())
        .ok_or_else(|| "no window is open".into())
}

fn press(keys: impl Iterator<Item = String>, cx: &mut gpui::AsyncApp) -> Result<Value, String> {
    for key in keys {
        let handle = cx.update(|cx| {
            let window = front(cx)?;
            // What the last key did decides where this one goes, and a window behind others
            // isn't drawn by itself.
            draw(window, cx)?;
            window
                .update(cx, |_, window, _| test_input::Target::of(window))
                .map_err(|e| e.to_string())?
        })?;
        test_input::press(&handle, &key)?;
    }
    Ok(Value::Null)
}

async fn open(
    path: &str,
    snapshot: &LocationsSnapshot,
    cx: &mut gpui::AsyncApp,
) -> Result<Value, String> {
    let start = Instant::now();
    cx.update(|cx| {
        let request = Request::Open {
            paths: vec![path.into()],
            select: false,
            target: OpenTarget::Current,
            activation_token: None,
        };
        crate::handle_request(request, cx);
    });
    let mut first = None;
    while start.elapsed() < Duration::from_secs(60) {
        let line = snapshot
            .lock()
            .unwrap()
            .first()
            .cloned()
            .unwrap_or_default();
        if let Some(count) = (line.strip_prefix(path)).and_then(|rest| rest.strip_prefix('\t')) {
            let whole = !count.contains('…');
            if whole || (first.is_none() && !count.starts_with('0')) {
                cx.update(|cx| draw(front(cx)?, cx))?;
                let now = milliseconds(start);
                let first = *first.get_or_insert(now);
                if whole {
                    return Ok(json!([first, now]));
                }
            }
        }
        cx.background_executor()
            .timer(Duration::from_millis(1))
            .await;
    }
    Err(format!("{path} was not listed in a minute"))
}

fn milliseconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.
}

fn draw(window: AnyWindowHandle, cx: &mut App) -> Result<(), String> {
    window
        .update(cx, |_, window, cx| window.draw(cx).clear(cx))
        .map_err(|e| e.to_string())
}

fn run(line: &str, snapshot: &LocationsSnapshot, cx: &mut App) -> Result<Value, String> {
    let words: Vec<&str> = line.split(' ').collect();
    let number = |at: usize| -> Result<f32, String> {
        (words.get(at).and_then(|w| w.parse().ok())).ok_or_else(|| format!("a number: {line}"))
    };
    match words[0] {
        "locations" => Ok(json!(*snapshot.lock().unwrap())),
        "undo" => {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            Ok(match history.last_operation() {
                Ok(last) => json!(last.as_ref().map(crate::menubar::undo_name)),
                // An operation has it locked.
                Err(_) => json!(false),
            })
        }
        "windows" => Ok(json!(cx.windows().len())),
        "usage" => {
            let usage = test_input::usage();
            Ok(json!({
                "cpu": usage.cpu_seconds,
                "memory": usage.memory_bytes,
                "wakeups": usage.wakeups,
            }))
        }
        "draw" => {
            let start = Instant::now();
            draw(front(cx)?, cx)?;
            Ok(json!(milliseconds(start)))
        }
        "scroll" => {
            let position = point(gpui::px(number(1)?), gpui::px(number(2)?));
            let (delta, frames) = (number(3)?, number(4)?);
            let window = front(cx)?;
            draw(window, cx)?;
            let mut took = Vec::new();
            for _ in 0..frames as usize {
                let start = Instant::now();
                let wheel = PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(gpui::px(0.), gpui::px(delta))),
                    ..Default::default()
                });
                window
                    .update(cx, |_, window, cx| {
                        window.dispatch_event(wheel, cx);
                    })
                    .map_err(|e| e.to_string())?;
                draw(window, cx)?;
                took.push(milliseconds(start));
            }
            Ok(json!(took))
        }
        "quit" => Ok(Value::Null),
        "menu" => {
            let command = crate::menubar::MenuCommand(words[1..].join(" ").into());
            front(cx)?
                .update(cx, |_, window, cx| {
                    window.dispatch_action(Box::new(command), cx);
                })
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "size" => {
            let to = size(gpui::px(number(1)?), gpui::px(number(2)?));
            front(cx)?
                .update(cx, |_, window, _| window.resize(to))
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "click" => {
            let position = point(gpui::px(number(1)?), gpui::px(number(2)?));
            let right = words.get(3) == Some(&"right");
            let button = if right {
                MouseButton::Right
            } else {
                MouseButton::Left
            };
            let clicks = words.last().and_then(|w| w.parse().ok());
            let clicks = clicks.filter(|_| words.len() > 3).unwrap_or(1);
            let window = front(cx)?;
            draw(window, cx)?;
            for event in [
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: clicks,
                    first_mouse: false,
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: clicks,
                }),
            ] {
                window
                    .update(cx, |_, window, cx| {
                        window.dispatch_event(event, cx);
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(Value::Null)
        }
        #[cfg(feature = "test-shots")]
        "shot" => {
            let path = line.trim_start_matches("shot ");
            let window = front(cx)?;
            draw(window, cx)?;
            let image = window
                .update(cx, |_, window, _| window.render_to_image())
                .and_then(|image| image)
                .map_err(|e| e.to_string())?;
            image.save(path).map_err(|e| e.to_string())?;
            Ok(json!([image.width(), image.height()]))
        }
        _ => Err(format!("no command {line:?}")),
    }
}
