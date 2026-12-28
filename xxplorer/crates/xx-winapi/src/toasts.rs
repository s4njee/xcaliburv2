//! Notifications (WIN-S10): a title, a line of text and buttons. Windows shows them only for an
//! app that it knows by its identity, which the installer's shortcut gives. A click comes back
//! only while this process runs.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
};
use windows::core::{HSTRING, IInspectable, Interface};

use crate::openers::failed;

/// The buttons of older ones do nothing any more.
const KEPT: usize = 64;
const GROUP: &str = "jobs";

/// Called with a notice's id, and its button's key, or None for the notice itself. On a thread of
/// Windows' own.
type Clicked = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

pub struct Toasts {
    notifier: ToastNotifier,
    clicked: Clicked,
    /// One that is dropped no longer says that it was clicked.
    shown: RefCell<VecDeque<ToastNotification>>,
}

impl Toasts {
    /// Notices of the app with this identity. Those of an earlier run go, since nobody would
    /// answer their buttons.
    pub fn new(
        app: &str,
        clicked: impl Fn(&str, Option<&str>) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let app = HSTRING::from(app);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app).map_err(failed)?;
        let _ = ToastNotificationManager::History().and_then(|history| history.ClearWithId(&app));
        Ok(Self {
            notifier,
            clicked: Arc::new(clicked),
            shown: RefCell::default(),
        })
    }

    /// Show a notice, instead of an earlier one with the same id. Each action has a key and a
    /// label.
    pub fn show(
        &self,
        id: &str,
        title: &str,
        text: &str,
        actions: &[(String, String)],
    ) -> io::Result<()> {
        self.show_toast(id, &layout(title, text, actions))
            .map_err(failed)
    }

    fn show_toast(&self, id: &str, layout: &str) -> windows::core::Result<()> {
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(layout))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        toast.SetTag(&HSTRING::from(id))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;
        let (clicked, of) = (self.clicked.clone(), id.to_owned());
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, about| {
                let about = about.ok()?.cast::<ToastActivatedEventArgs>()?;
                let key = about.Arguments()?.to_string();
                clicked(&of, (!key.is_empty()).then_some(&key));
                Ok(())
            },
        ))?;
        self.notifier.Show(&toast)?;
        let mut shown = self.shown.borrow_mut();
        if shown.len() == KEPT {
            shown.pop_front();
        }
        shown.push_back(toast);
        Ok(())
    }
}

fn layout(title: &str, text: &str, actions: &[(String, String)]) -> String {
    let mut buttons = String::new();
    for (key, label) in actions {
        buttons += &format!(
            r#"<action activationType="foreground" arguments="{}" content="{}"/>"#,
            escaped(key),
            escaped(label)
        );
    }
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><actions>{buttons}</actions></toast>"#,
        escaped(title),
        escaped(text)
    )
}

/// Names of files can hold what means something in XML, or can't be in it at all.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push(letter),
            '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            _ if letter.is_control() => out.push('\u{fffd}'),
            _ => out.push(letter),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW,
    };

    #[test]
    fn any_name_can_be_in_a_notice() {
        let odd = "a<b> & \"c\" \u{1}\u{1f600}\u{ffff}.txt";
        let actions = [("undo".to_owned(), "Undo \"it\" & more".to_owned())];
        let document = XmlDocument::new().unwrap();
        let layout = layout(odd, odd, &actions);
        document.LoadXml(&HSTRING::from(layout)).unwrap();
        let texts = document
            .GetElementsByTagName(&HSTRING::from("text"))
            .unwrap();
        let shown = texts.GetAt(0).unwrap().InnerText().unwrap().to_string();
        assert_eq!(shown, "a<b> & \"c\" \u{fffd}\u{1f600}\u{fffd}.txt");
    }

    /// Gives this test an identity in the account's registry for a moment.
    #[test]
    #[ignore = "shows a notification: only in an account made for tests"]
    fn a_notice_arrives_and_replaces_the_one_before() {
        const APP: &str = "dev.xxplorer.Test";
        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
        let key = wide(&format!(r"Software\Classes\AppUserModelId\{APP}"));
        let (value, name) = (wide("DisplayName"), wide("xxplorer test"));
        // SAFETY: every string ends with a NUL, and the size is that of the last one.
        let made = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                name.as_ptr().cast(),
                (name.len() * 2) as u32,
            )
        };
        assert_eq!(made, ERROR_SUCCESS);
        let arrived = || -> Vec<String> {
            let history = ToastNotificationManager::History().unwrap();
            let list = history.GetHistoryWithId(&HSTRING::from(APP)).unwrap();
            let tags = (0..list.Size().unwrap()).map(|at| list.GetAt(at).unwrap().Tag().unwrap());
            let mut tags: Vec<String> = tags.map(|tag| tag.to_string()).collect();
            tags.sort();
            tags
        };
        let wait = |tags: &[&str]| {
            let start = Instant::now();
            while arrived() != tags {
                assert!(start.elapsed() < Duration::from_secs(20), "{:?}", arrived());
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let actions = [
            ("show".to_owned(), "Show".to_owned()),
            ("undo".to_owned(), "Undo".to_owned()),
        ];
        let toasts = Toasts::new(APP, |_, _| {}).unwrap();
        toasts.show("job-1", "Copied", "one.txt", &actions).unwrap();
        toasts.show("job-1", "Copied", "two.txt", &actions).unwrap();
        toasts.show("job-2", "Moved", "three.txt", &[]).unwrap();
        wait(&["job-1", "job-2"]);
        // The next run starts without them.
        let _next = Toasts::new(APP, |_, _| {}).unwrap();
        wait(&[]);
        // SAFETY: the path ends with a NUL, and the key is this test's own.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
    }
}
