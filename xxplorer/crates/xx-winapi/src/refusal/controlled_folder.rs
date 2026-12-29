//! Attribute a local denial to Controlled Folder Access only when Defender records a block.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr::null_mut;

use windows::Data::Xml::Dom::{XmlDocument, XmlElement};
use windows::core::{HSTRING, Interface, w};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::System::EventLog::{
    EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    EvtRender, EvtRenderEventXml,
};

struct EventHandle(EVT_HANDLE);
const RECENT_BLOCKS: &str = "*[System[EventID=1123 and TimeCreated[timediff(@SystemTime) >= 0 and timediff(@SystemTime) <= 10000]]]";

impl EventHandle {
    fn query(filter: &str) -> Option<Self> {
        let filter = crate::openers::wide(OsStr::new(filter));
        // SAFETY: both strings are NUL-terminated. Session zero uses the local log.
        let query = unsafe {
            EvtQuery(
                0,
                w!("Microsoft-Windows-Windows Defender/Operational").as_ptr(),
                filter.as_ptr(),
                EvtQueryChannelPath | EvtQueryReverseDirection,
            )
        };
        (query != 0).then(|| Self(query))
    }

    fn next(&self) -> Option<Self> {
        let (mut event, mut count) = (0, 0);
        // SAFETY: the buffer can hold one event and the count is writable.
        let read = unsafe { EvtNext(self.0, 1, &mut event, 50, 0, &mut count) };
        (read != 0 && count == 1).then(|| Self(event))
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the handle returned by the Windows Event Log API.
        unsafe { EvtClose(self.0) };
    }
}

pub(super) fn blocked(target: &Path) -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    let Some(query) = EventHandle::query(RECENT_BLOCKS) else {
        return false;
    };
    std::iter::from_fn(|| query.next())
        .take(16)
        .filter_map(|event| event_xml(&event))
        .any(|xml| matches_event(&xml, &program, target))
}

fn event_xml(event: &EventHandle) -> Option<HSTRING> {
    let render = |size, buffer, used| {
        let mut properties = 0;
        // SAFETY: an owned event and a buffer of the supplied size (or null and zero to size it).
        unsafe {
            EvtRender(
                0,
                event.0,
                EvtRenderEventXml,
                size,
                buffer,
                used,
                &mut properties,
            )
        }
    };
    let (mut needed, mut used) = (0, 0);
    render(0, null_mut(), &mut needed);
    if std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || !(2..=256 * 1024).contains(&needed)
        || !needed.is_multiple_of(2)
    {
        return None;
    }
    let mut buffer = vec![0u16; needed as usize / 2];
    if render(needed, buffer.as_mut_ptr().cast(), &mut used) == 0 || !used.is_multiple_of(2) {
        return None;
    }
    let units = buffer.get(..used as usize / 2)?;
    Some(HSTRING::from_wide(units.strip_suffix(&[0])?))
}

fn matches_event(xml: &HSTRING, program: &Path, target: &Path) -> bool {
    let matches = || -> windows::core::Result<bool> {
        let document = XmlDocument::new()?;
        document.LoadXml(xml)?;
        let fields = document.GetElementsByTagName(&HSTRING::from("Data"))?;
        let value = |name: &str| {
            (0..fields.Length().ok()?).find_map(|at| {
                let node = fields.GetAt(at).ok()?.cast::<XmlElement>().ok()?;
                (node.GetAttribute(&HSTRING::from("Name")).ok()? == name)
                    .then(|| node.InnerText().ok())
                    .flatten()
            })
        };
        let same = |name, path| {
            value(name).is_some_and(|listed| {
                let listed = OsString::from_wide(&listed);
                let listed = Path::new(&listed);
                listed.is_absolute()
                    && crate::names::verbatim(path) == crate::names::verbatim(listed)
            })
        };
        Ok(same("Process Name", program) && same("Path", target))
    };
    matches().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recorded_program_and_item_match() {
        let event = HSTRING::from(
            r#"<Event xmlns="http://schemas.microsoft.com/win/2004/08/events"><EventData>
            <Data Name="Path">C:\test\a &amp; b.txt</Data>
            <Data Name="Process Name">C:\Apps\xxplorer.exe</Data></EventData></Event>"#,
        );
        let program = Path::new(r"C:\Apps\xxplorer.exe");
        let item = Path::new(r"\\?\C:\test\a & b.txt");
        assert!(matches_event(&event, program, item));
        assert!(!matches_event(&event, program, Path::new(r"C:\test")));
        assert!(!matches_event(
            &event,
            program,
            Path::new(r"C:\test\A & b.txt")
        ));
        assert!(!matches_event(
            &event,
            Path::new(r"C:\Other\xxplorer.exe"),
            item
        ));
        assert!(!matches_event(&HSTRING::from("<Event/>"), program, item));
    }

    #[test]
    #[ignore = "reads the local Windows Defender Event Log without changing its configuration"]
    fn reads_a_native_defender_event() {
        assert!(EventHandle::query(RECENT_BLOCKS).is_some());
        let query = EventHandle::query("*[System[EventID=5007]]").expect("Defender log");
        let event = query.next().expect("existing Defender configuration event");
        let xml = event_xml(&event).expect("Windows rendered the event XML");
        let document = XmlDocument::new().unwrap();
        document.LoadXml(&xml).unwrap();
        assert_eq!(
            document
                .GetElementsByTagName(&HSTRING::from("EventID"))
                .unwrap()
                .GetAt(0)
                .unwrap()
                .InnerText()
                .unwrap(),
            "5007"
        );
    }
}
