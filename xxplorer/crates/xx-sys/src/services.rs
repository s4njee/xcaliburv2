//! Services and Quick Actions for files (MAC-S7). macOS only.
//!
//! The menu bar's Services menu is the system's own: it asks this app what is selected, and runs
//! the one chosen. For the context menu there is no such help, so the installed ones come from
//! `pbs`, the system's list of them, and each bundle's own description.

// The old names are what services ask for, and nothing new compares types by name.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{
    NSApplication, NSFilenamesPboardType, NSPasteboard, NSPasteboardTypeFileURL, NSPerformService,
    NSWorkspace,
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSString, NSURL, ns_string};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
    /// What to ask the system for.
    name: String,
    /// The name in the user's language.
    pub title: String,
    /// Made with Automator: Finder lists these as Quick Actions.
    pub workflow: bool,
    /// The types it takes; every item has to be one of them.
    types: Vec<String>,
}

/// Every service that takes files and isn't switched off in System Settings. Reads a few dozen
/// small files; not for the main thread.
pub fn all() -> Vec<Service> {
    let out = Command::new("/System/Library/CoreServices/pbs")
        .arg("-dump_pboard")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else {
        return Vec::new();
    };
    let off = switched_off();
    let mut seen = HashSet::new();
    let mut services: Vec<Service> = bundles(&String::from_utf8_lossy(&out.stdout))
        .into_iter()
        .filter(|bundle| seen.insert(bundle.clone()))
        .flat_map(|bundle| autoreleasepool(|_| of_bundle(&bundle, &off)))
        .collect();
    services.sort_by_key(|service| service.title.to_lowercase());
    services
}

/// The bundles named in `pbs`'s list, which is a property list only nearly.
fn bundles(dump: &str) -> Vec<PathBuf> {
    (dump.lines())
        .filter_map(|line| line.trim().strip_prefix("NSBundlePath = "))
        .filter_map(|value| value.strip_suffix(';'))
        .map(|value| PathBuf::from(unescape(value.trim_matches('"'))))
        .collect()
}

/// `\U00e9` for é, and a backslash before quotes.
fn unescape(text: &str) -> String {
    let mut units = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        units.extend(rest[..at].encode_utf16());
        rest = &rest[at + 1..];
        let code = rest.strip_prefix(['U', 'u']).and_then(|hex| hex.get(..4));
        if let Some(unit) = code.and_then(|hex| u16::from_str_radix(hex, 16).ok()) {
            units.push(unit);
            rest = &rest[5..];
        } else if let Some(next) = rest.chars().next() {
            units.extend(next.encode_utf16(&mut [0; 2]).iter());
            rest = &rest[next.len_utf8()..];
        }
    }
    units.extend(rest.encode_utf16());
    String::from_utf16_lossy(&units)
}

type Dictionary = NSDictionary<NSString, AnyObject>;

fn dictionary(value: &AnyObject) -> Option<&Dictionary> {
    let value = value.downcast_ref::<NSDictionary>()?;
    // SAFETY: what these hold is looked at as `AnyObject` and checked each time; a property
    // list has only strings for keys.
    Some(unsafe { value.cast_unchecked() })
}

fn text(value: Option<Retained<AnyObject>>) -> Option<String> {
    Some(value?.downcast_ref::<NSString>()?.to_string())
}

/// A list, or one thing on its own as some have it.
fn list(value: Option<Retained<AnyObject>>) -> Vec<Retained<AnyObject>> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value.downcast::<NSArray>() {
        // SAFETY: as for dictionaries.
        Ok(array) => unsafe { array.cast_unchecked::<AnyObject>() }.to_vec(),
        Err(one) => vec![one],
    }
}

fn of_bundle(bundle: &Path, off: &HashSet<String>) -> Vec<Service> {
    let Some(bundle) = bundle
        .to_str()
        .and_then(|path| NSBundle::bundleWithPath(&NSString::from_str(path)))
    else {
        return Vec::new();
    };
    let id = bundle.bundleIdentifier().map(|id| id.to_string());
    let described = bundle.objectForInfoDictionaryKey(ns_string!("NSServices"));
    list(described)
        .iter()
        .filter_map(|service| dictionary(service))
        .filter_map(|service| {
            let names = service.objectForKey(ns_string!("NSMenuItem"))?;
            let name = text(dictionary(&names)?.objectForKey(ns_string!("default")))?;
            let message = text(service.objectForKey(ns_string!("NSMessage")))?;
            let key = format!("{} - {name} - {message}", id.as_deref().unwrap_or("(null)"));
            if off.contains(&key) {
                return None;
            }
            let strings = |key| -> Vec<String> {
                (list(service.objectForKey(key)).iter())
                    .filter_map(|value| Some(value.downcast_ref::<NSString>()?.to_string()))
                    .collect()
            };
            let mut types = strings(ns_string!("NSSendFileTypes"));
            let files = ["public.file-url", "NSFilenamesPboardType"];
            if types.is_empty()
                && strings(ns_string!("NSSendTypes"))
                    .iter()
                    .any(|kind| files.contains(&kind.as_str()))
            {
                types.push("public.item".into());
            }
            // One that gives something back would replace the files with it.
            if types.is_empty() || !strings(ns_string!("NSReturnTypes")).is_empty() {
                return None;
            }
            // Meant for one app: those for Finder suit a file manager in its place.
            let contexts = list(service.objectForKey(ns_string!("NSRequiredContext")));
            let for_us = contexts.is_empty()
                || contexts.iter().any(|context| {
                    let only = dictionary(context)
                        .and_then(|c| c.objectForKey(ns_string!("NSApplicationIdentifier")));
                    let apps = list(only);
                    apps.is_empty()
                        || apps.iter().any(|app| {
                            app.downcast_ref::<NSString>()
                                .is_some_and(|app| app.to_string() == "com.apple.finder")
                        })
                });
            if !for_us {
                return None;
            }
            let title = bundle.localizedStringForKey_value_table(
                &NSString::from_str(&name),
                Some(&NSString::from_str(&name)),
                Some(ns_string!("ServicesMenu")),
            );
            Some(Service {
                name,
                title: title.to_string(),
                workflow: message == "runWorkflowAsService",
                types,
            })
        })
        .collect()
}

/// Those the user took out of the context menu under Keyboard ▸ Keyboard Shortcuts ▸ Services.
fn switched_off() -> HashSet<String> {
    use objc2_core_foundation::{CFPreferencesCopyAppValue, CFString};
    let status = CFPreferencesCopyAppValue(
        &CFString::from_static_str("NSServicesStatus"),
        &CFString::from_static_str("pbs"),
    );
    let Some(status) = status else {
        return HashSet::new();
    };
    // SAFETY: the types of a property list are the same objects under both names.
    let status: &AnyObject = unsafe { &*std::ptr::from_ref(&*status).cast() };
    let Some(status) = dictionary(status) else {
        return HashSet::new();
    };
    (status.allKeys().iter())
        .filter(|key| {
            let value = status.objectForKey(key);
            let flag = |name| {
                let value = dictionary(value.as_deref()?)?.objectForKey(name)?;
                let number = value.downcast_ref::<objc2_foundation::NSNumber>()?;
                Some(number.boolValue())
            };
            flag(ns_string!("enabled_context_menu")) == Some(false)
        })
        .map(|key| key.to_string())
        .collect()
}

/// Which of `services` take all of `paths`.
pub fn for_files<'a>(services: &'a [Service], paths: &[PathBuf]) -> Vec<&'a Service> {
    let _local = xx_core::cloud::no_downloads();
    let workspace = NSWorkspace::sharedWorkspace();
    autoreleasepool(|_| {
        // Looking at the first hundreds is enough to know what a selection is.
        let types: HashSet<Retained<NSString>> = (paths.iter().take(300))
            .filter_map(|path| {
                let path = NSString::from_str(path.to_str()?);
                workspace.typeOfFile_error(&path).ok()
            })
            .collect();
        if types.is_empty() {
            return Vec::new();
        }
        (services.iter())
            .filter(|service| {
                types.iter().all(|kind| {
                    (service.types.iter()).any(|takes| {
                        workspace.type_conformsToType(kind, &NSString::from_str(takes))
                    })
                })
            })
            .collect()
    })
}

fn put(paths: &[PathBuf], pasteboard: &NSPasteboard) -> bool {
    let urls: Vec<Retained<NSURL>> = paths.iter().filter_map(NSURL::from_file_path).collect();
    pasteboard.clearContents();
    let urls = NSArray::from_retained_slice(&urls);
    // SAFETY: URLs can be written to a pasteboard.
    let urls = unsafe { urls.cast_unchecked() };
    pasteboard.writeObjects(urls)
}

/// Run `service` on `paths`. From the main thread, outside other work of the window: it may
/// wait for the app that does it.
pub fn run(service: &Service, paths: &[PathBuf]) -> bool {
    run_named(&service.name, paths)
}

/// [`run`] by the name every Mac knows the service under.
pub fn run_named(name: &str, paths: &[PathBuf]) -> bool {
    let pasteboard = NSPasteboard::pasteboardWithUniqueName();
    let done =
        put(paths, &pasteboard) && NSPerformService(&NSString::from_str(name), Some(&pasteboard));
    // SAFETY: nobody else knows its name.
    unsafe { objc2::msg_send![&*pasteboard, releaseGlobally] }
    done
}

thread_local! {
    /// What the menu bar's Services menu would work on.
    static OFFERED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Tell the Services menu what is selected. Main thread.
pub fn offer(paths: &[&Path]) {
    OFFERED.with_borrow_mut(|offered| {
        if !offered.iter().eq(paths) {
            *offered = paths.iter().map(|path| path.to_path_buf()).collect();
        }
    });
}

/// In the order of their names.
pub(crate) fn offered() -> Vec<PathBuf> {
    let mut paths = OFFERED.with_borrow(Clone::clone);
    paths.sort();
    paths
}

extern "C-unwind" fn valid_requestor(
    app: *mut AnyObject,
    _: Sel,
    send: *mut NSString,
    back: *mut NSString,
) -> *mut AnyObject {
    // SAFETY: AppKit passes live strings or nothing, and constants are constants.
    let files = unsafe {
        send.as_ref().is_some_and(|send| {
            send.isEqualToString(NSPasteboardTypeFileURL)
                || send.isEqualToString(NSFilenamesPboardType)
        })
    };
    let any = OFFERED.with_borrow(|offered| !offered.is_empty());
    if files && back.is_null() && any {
        app
    } else {
        std::ptr::null_mut()
    }
}

extern "C-unwind" fn write_selection(
    _: *mut AnyObject,
    _: Sel,
    pasteboard: *mut NSPasteboard,
    _: *mut AnyObject,
) -> Bool {
    let paths = offered();
    // SAFETY: AppKit passes a live pasteboard.
    let pasteboard = unsafe { pasteboard.as_ref() };
    Bool::new(pasteboard.is_some_and(|pasteboard| !paths.is_empty() && put(&paths, pasteboard)))
}

/// Make the menu bar's Services menu work on files. Once, after the app has its delegate.
pub fn install() {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let Some(delegate) = app.delegate() else {
        tracing::warn!("no Services: the app has no delegate");
        return;
    };
    let delegate: &AnyObject = delegate.as_ref();
    let class = std::ptr::from_ref(delegate.class()).cast_mut();
    // SAFETY: both functions have the signature their type strings and AppKit say, and the class
    // lives as long as the app. Where it already has such a method, nothing is added.
    unsafe {
        let requestor: extern "C-unwind" fn(_, _, _, _) -> _ = valid_requestor;
        let write: extern "C-unwind" fn(_, _, _, _) -> _ = write_selection;
        for (name, function, types) in [
            (
                sel!(validRequestorForSendType:returnType:),
                requestor as *const c_void,
                c"@@:@@",
            ),
            (
                sel!(writeSelectionToPasteboard:types:),
                write as *const c_void,
                c"B@:@@",
            ),
        ] {
            let function = std::mem::transmute::<*const c_void, Imp>(function);
            // `class_addMethod` leaves an inherited one alone, and adds over it here.
            objc2::ffi::class_addMethod(class, name, function, types.as_ptr());
        }
        let types = NSArray::from_slice(&[NSPasteboardTypeFileURL, NSFilenamesPboardType]);
        app.registerServicesMenuSendTypes_returnTypes(&types, &NSArray::new());
    }
}

/// The user's shortcuts, by name. Asks the Shortcuts app's tool; not for the main thread.
pub fn shortcuts() -> Vec<String> {
    let out = Command::new("/usr/bin/shortcuts")
        .arg("list")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else {
        return Vec::new();
    };
    let mut names: Vec<String> = (String::from_utf8_lossy(&out.stdout).lines())
        .map(str::to_owned)
        .filter(|name| !name.trim().is_empty())
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// Run the shortcut `name` with `paths` as its input, and wait for it. Why not, if it failed.
pub fn run_shortcut(name: &str, paths: &[PathBuf]) -> Result<(), String> {
    let mut command = Command::new("/usr/bin/shortcuts");
    command.arg("run").arg(name);
    for path in paths {
        command.arg("--input-path").arg(path);
    }
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = why.lines().last().unwrap_or_default();
    Err(why.trim_start_matches("Error: ").to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundles_of_the_systems_list() {
        let dump = r#"(
        {
        NSBundlePath = "/Users/u/Library/Services/R\U00e9sum\U00e9 \"x\".workflow";
        NSMenuItem =         {
            default = "Send";
        };
    },
        {
        NSBundlePath = "/System/Applications/TextEdit.app";
    },
        {
        NSBundlePath = NoQuotes;"#;
        let found = bundles(dump);
        assert_eq!(
            found[0],
            Path::new("/Users/u/Library/Services/Résumé \"x\".workflow")
        );
        assert_eq!(found[1], Path::new("/System/Applications/TextEdit.app"));
        assert_eq!(found[2], Path::new("NoQuotes"));
    }

    #[test]
    fn terminals_service_is_for_folders_only() {
        let services = all();
        let Some(terminal) = services.iter().find(|s| s.name == "New Terminal at Folder") else {
            // Taken out by the user.
            return;
        };
        assert!(!terminal.workflow);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let has = |paths: &[PathBuf]| for_files(&services, paths).contains(&terminal);
        assert!(has(&[folder.path().to_owned()]));
        assert!(!has(std::slice::from_ref(&file)));
        assert!(!has(&[folder.path().to_owned(), file]));
        assert!(!has(&["/nowhere".into()]));
    }

    #[test]
    fn unknown_services_and_shortcuts_say_so() {
        let service = Service {
            name: "xxplorer has no such service".into(),
            ..Service::default()
        };
        assert!(!run(&service, &["/tmp".into()]));
        assert!(run_shortcut("xxplorer has no such shortcut", &[]).is_err());
    }
}
