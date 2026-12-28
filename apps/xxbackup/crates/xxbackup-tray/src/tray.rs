//! The icon and its menu, as a StatusNotifierItem.

use crate::icon;
use crate::state::{Known, Mood};
use crate::{Happened, Scope, call};
use jiff::Timestamp;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem, SubMenu};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use xb_proto::{Call, Job};

pub struct Tray {
    scope: Scope,
    mood: Mood,
    text: String,
    plans: Vec<String>,
    /// Where the service listens.
    socket: Option<PathBuf>,
    events: Sender<Happened>,
}

pub type Handle = ksni::blocking::Handle<Tray>;

impl Tray {
    /// Shown as soon as the desktop has a tray, which can be after this
    /// program starts.
    pub fn show(scope: Scope, events: Sender<Happened>) -> Result<Handle, String> {
        let tray = Self {
            scope,
            mood: Mood::Warning,
            text: "Looking for the backup service".into(),
            plans: Vec::new(),
            socket: None,
            events,
        };
        let tray = tray.assume_sni_available(true).spawn();
        tray.map_err(|error| error.to_string())
    }

    pub fn know(&mut self, known: &Known, socket: Option<PathBuf>) {
        (self.mood, self.text) = known.say(Timestamp::now());
        self.plans = known.names();
        self.socket = socket;
    }

    /// Asks polkit first, which asks the user, so it does not wait here.
    fn run(&self, plan: &str) {
        let (Some(socket), name) = (self.socket.clone(), plan.to_owned()) else {
            return;
        };
        let events = self.events.clone();
        thread::spawn(move || {
            let run = Call::RunPlan { name };
            if let Err(error) = call::ask::<Vec<Job>>(&socket, run) {
                let _ = events.send(Happened::Problem(error));
            }
        });
    }

    fn open(&self) {
        let mut command = Command::new(call::program("xxbackup-desktop"));
        command.args(self.scope.flag());
        // So that Wayland lets the window come to the front.
        if let Some(token) = ksni::current_xdg_activation_token() {
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut child) => drop(thread::spawn(move || child.wait())),
            Err(error) => {
                let text = format!("xxbackup-desktop: {error}");
                let _ = self.events.send(Happened::Problem(text));
            }
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dev.xxbackup.Xxbackup".into()
    }

    fn title(&self) -> String {
        "xxbackup".into()
    }

    fn status(&self) -> ksni::Status {
        match self.mood {
            Mood::Warning | Mood::Failed => ksni::Status::NeedsAttention,
            Mood::Good | Mood::Running => ksni::Status::Active,
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let icon = |size| ksni::Icon {
            width: size,
            height: size,
            data: icon::draw(self.mood, size),
        };
        [22, 32, 48, 64].map(icon).into()
    }

    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "xxbackup".into(),
            description: escape(&self.text),
            ..ksni::ToolTip::default()
        }
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.open();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let run = |label: String, name: String| -> MenuItem<Self> {
            StandardItem {
                label: plain(&label),
                activate: Box::new(move |this: &mut Self| this.run(&name)),
                ..StandardItem::default()
            }
            .into()
        };
        let mut items = vec![
            StandardItem {
                label: plain(&self.text),
                enabled: false,
                ..StandardItem::default()
            }
            .into(),
            MenuItem::Separator,
        ];
        match self.plans.as_slice() {
            [] => {}
            [one] => items.push(run("Back up now".into(), one.clone())),
            several => items.push(
                SubMenu {
                    label: "Back up now".into(),
                    submenu: several
                        .iter()
                        .map(|name| run(name.clone(), name.clone()))
                        .collect(),
                    ..SubMenu::default()
                }
                .into(),
            ),
        }
        items.push(
            StandardItem {
                label: "Open xxbackup".into(),
                activate: Box::new(|this: &mut Self| this.open()),
                ..StandardItem::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Hide this icon".into(),
                activate: Box::new(|this: &mut Self| drop(this.events.send(Happened::Quit))),
                ..StandardItem::default()
            }
            .into(),
        );
        items
    }
}

/// In a menu an underscore is a sign for the keyboard.
fn plain(text: &str) -> String {
    text.replace('_', "__")
}

/// Plasma reads tool tips as rich text.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
