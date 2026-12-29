//! How items in iCloud Drive and other File Provider folders stand with their provider
//! (MAC-C2): `NSURL`'s "ubiquitous item" values, which any program may read.
//!
//! **Measured on macOS 26.6:** each question is a message to another process, about 2 ms for a
//! cloud item however many values are asked for, and 0.7 ms each from four threads. An item
//! outside the cloud costs 0.05 ms. Asking downloads nothing.
//!
//! On Windows, OneDrive and the like tell Windows itself, which any program may ask (WIN-P06).

use std::path::{Path, PathBuf};

use xx_core::cloud::{CloudStatus, pretended_status};

/// Threads worth asking from at once: more weren't faster.
pub const READERS: usize = 4;

/// Whether this system has cloud items at all: on Linux, while a sync client runs (V19).
pub fn available() -> bool {
    #[cfg(target_os = "linux")]
    if crate::sync_clients::session().any() {
        return true;
    }
    can_be_online_only()
}

/// Whether items here can be without contents, and downloaded when read.
pub fn can_be_online_only() -> bool {
    cfg!(any(target_os = "macos", windows)) || xx_core::cloud::pretending()
}

/// A provider's folder, by the name people know it by (MAC-C4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPlace {
    pub name: String,
    pub path: PathBuf,
}

pub const ICLOUD_DRIVE: &str = "iCloud Drive";
/// Every app's iCloud files are in a folder here, and iCloud Drive's own in one of them.
const CONTAINERS: &str = "Library/Mobile Documents";
const DRIVE_FOLDER: &str = "Library/Mobile Documents/com~apple~CloudDocs";
/// Where File Provider apps (Dropbox, Google Drive, OneDrive…) have their folders.
const PROVIDERS: &str = "Library/CloudStorage";

/// The cloud folders in `home`: iCloud Drive first, then the other providers by name. Reads
/// nothing inside them, which macOS would ask the user's permission for.
///
/// Windows has a list of them, wherever they are. [`below_a_root`] and [`place_of`] know what was
/// read last.
pub fn places(home: &Path) -> Vec<CloudPlace> {
    #[cfg(windows)]
    {
        let _ = home;
        roots::read()
    }
    #[cfg(not(windows))]
    {
        places_in(home)
    }
}

#[cfg(any(not(windows), test))]
fn places_in(home: &Path) -> Vec<CloudPlace> {
    if !can_be_online_only() {
        return Vec::new();
    }
    let mut providers: Vec<(String, String, PathBuf)> = std::fs::read_dir(home.join(PROVIDERS))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir() && !e.file_name().as_encoded_bytes().starts_with(b"."))
        .map(|e| {
            let (name, account) = provider(&e.file_name().to_string_lossy());
            (name, account, e.path())
        })
        .collect();
    providers.sort();
    let drive = home.join(DRIVE_FOLDER);
    let mut places = Vec::new();
    if drive.is_dir() {
        places.push(CloudPlace {
            name: ICLOUD_DRIVE.into(),
            path: drive,
        });
    }
    for (name, account, path) in &providers {
        // Two accounts of one provider are told apart by the account.
        let several = providers.iter().filter(|(n, ..)| n == name).count() > 1;
        places.push(CloudPlace {
            name: if several && !account.is_empty() {
                format!("{name} ({account})")
            } else {
                name.clone()
            },
            path: path.clone(),
        });
    }
    places
}

/// The folders that apps keep in iCloud Drive, such as Pages, by the apps' names. Finder mixes
/// them into iCloud Drive. macOS asks the user's permission before the first time.
pub fn app_folders(home: &Path) -> std::io::Result<Vec<CloudPlace>> {
    let drive = home.join(DRIVE_FOLDER);
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(home.join(CONTAINERS))? {
        let path = entry?.path();
        // Those the user isn't meant to see, and the empty ones, are marked as hidden.
        if path == drive || is_hidden(&path) || !path.join("Documents").is_dir() {
            continue;
        }
        folders.push(CloudPlace {
            name: container_name(&path),
            path: path.join("Documents"),
        });
    }
    folders.sort_by_cached_key(|place| place.name.to_lowercase());
    Ok(folders)
}

fn is_hidden(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.st_flags() & libc::UF_HIDDEN != 0)
    }
    #[cfg(not(target_os = "macos"))]
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

/// The app's name for its folder in iCloud Drive, in the user's language. Asked for once: paths
/// are drawn often.
fn container_name(folder: &Path) -> String {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    static NAMES: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Mutex::default);
    let mut names = NAMES.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(name) = names.get(folder) {
        return name.clone();
    }
    let file_name = folder.file_name().unwrap_or_default().to_string_lossy();
    #[cfg(target_os = "macos")]
    let name = macos::localized_name(folder).filter(|name| *name != file_name);
    // "com~apple~Pages"
    let plain = || file_name.rsplit('~').next().unwrap_or_default().to_owned();
    #[cfg(target_os = "macos")]
    let name = name.unwrap_or_else(plain);
    #[cfg(not(target_os = "macos"))]
    let name = plain();
    names.insert(folder.to_owned(), name.clone());
    name
}

/// The cloud folder `path` is in, by its path alone.
pub fn place_of(path: &Path, home: &Path) -> Option<CloudPlace> {
    #[cfg(windows)]
    if let Some(place) = roots::place_of(path) {
        return Some(place);
    }
    if !can_be_online_only() {
        return None;
    }
    let drive = home.join(DRIVE_FOLDER);
    if path.starts_with(&drive) {
        return Some(CloudPlace {
            name: ICLOUD_DRIVE.into(),
            path: drive,
        });
    }
    let containers = home.join(CONTAINERS);
    if let Ok(inside) = path.strip_prefix(&containers) {
        let container = containers.join(inside.components().next()?);
        let documents = container.join("Documents");
        return path.starts_with(&documents).then(|| CloudPlace {
            name: container_name(&container),
            path: documents,
        });
    }
    let providers = home.join(PROVIDERS);
    let folder = path.strip_prefix(&providers).ok()?.components().next()?;
    Some(CloudPlace {
        name: provider(&folder.as_os_str().to_string_lossy()).0,
        path: providers.join(folder),
    })
}

/// The provider's own folder that `path` is in, such as OneDrive's.
#[cfg(windows)]
pub fn sync_root(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .take_while(|at| xx_winapi::file_identity::is_cloud_item(at).unwrap_or(false))
        .last()
}

/// The providers' folders that Windows lists, as they were read last.
#[cfg(windows)]
mod roots {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::sync::{PoisonError, RwLock};

    use super::CloudPlace;

    static KNOWN: RwLock<Vec<CloudPlace>> = RwLock::new(Vec::new());

    pub fn read() -> Vec<CloudPlace> {
        let found = xx_winapi::cloud::roots().unwrap_or_else(|error| {
            tracing::warn!("reading the cloud folders: {error}");
            Vec::new()
        });
        let places = named(found.into_iter().map(|root| (root.name, root.path)));
        KNOWN
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&places);
        places
    }

    /// By name. Two of one name are told apart by their folders.
    pub fn named(found: impl Iterator<Item = (String, std::path::PathBuf)>) -> Vec<CloudPlace> {
        let mut found: Vec<_> = found
            .map(|(name, path)| CloudPlace { name, path })
            .collect();
        found.sort_by_cached_key(|place| (place.name.to_lowercase(), place.path.clone()));
        found.dedup_by(|a, b| same(a.path.as_os_str(), b.path.as_os_str()));
        let names: Vec<String> = found.iter().map(|place| place.name.clone()).collect();
        for place in &mut found {
            let twice = names.iter().filter(|name| **name == place.name).count() > 1;
            if let (true, Some(folder)) = (twice, place.path.file_name()) {
                place.name = format!("{} ({})", place.name, folder.to_string_lossy());
            }
        }
        found
    }

    pub fn place_of(path: &Path) -> Option<CloudPlace> {
        let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner);
        known.iter().find(|place| is_in(path, &place.path)).cloned()
    }

    /// Whether `path` is `folder` or in it. The list may write it in other capitals.
    pub fn is_in(path: &Path, folder: &Path) -> bool {
        let mut parts = path.components();
        folder.components().all(|wanted| {
            (parts.next()).is_some_and(|part| same(part.as_os_str(), wanted.as_os_str()))
        })
    }

    fn same(a: &OsStr, b: &OsStr) -> bool {
        a == b || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
}

/// "GoogleDrive-ann@example.com" is Google Drive, for ann@example.com.
fn provider(folder: &str) -> (String, String) {
    let (name, account) = folder.split_once('-').unwrap_or((folder, ""));
    let name = match name {
        "GoogleDrive" => "Google Drive",
        "ProtonDrive" => "Proton Drive",
        name => name,
    };
    (name.to_owned(), account.to_owned())
}

/// Whether `path` is below one of the folders the system keeps cloud items in. Asks nobody.
pub fn below_a_root(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::sync::LazyLock;
        static ROOTS: LazyLock<Option<[PathBuf; 2]>> = LazyLock::new(|| {
            let library = std::env::home_dir()?.join("Library");
            Some(["Mobile Documents", "CloudStorage"].map(|name| library.join(name)))
        });
        if (ROOTS.iter().flatten()).any(|root| path.starts_with(root)) {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    if crate::sync_clients::session().has(path) {
        return true;
    }
    #[cfg(windows)]
    if roots::place_of(path).is_some_and(|place| place.path != path) {
        return true;
    }
    pretended_status(path, false).is_some()
}

/// Whether what is in `folder` belongs to a cloud provider, as iCloud Drive and a synced Desktop
/// do.
pub fn is_cloud_folder(folder: &Path) -> bool {
    #[cfg(target_os = "linux")]
    crate::sync_clients::session().refresh();
    if below_a_root(folder) || pretended_status(folder, true).is_some() {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        // A link to a cloud folder isn't a cloud item itself.
        let _local = xx_core::cloud::no_downloads();
        std::fs::canonicalize(folder)
            .is_ok_and(|folder| below_a_root(&folder) || status(&folder).is_some())
    }
    #[cfg(windows)]
    return xx_winapi::cloud::provider(folder).is_some();
    #[cfg(target_os = "linux")]
    std::fs::canonicalize(folder).is_ok_and(|folder| below_a_root(&folder))
}

/// The provider that has any of `paths`, so that deleting them deletes them everywhere. Asks
/// about each folder once.
#[cfg(windows)]
pub fn provider_of(paths: &[PathBuf], _: &Path) -> Option<String> {
    let mut folders: Vec<&Path> = paths.iter().filter_map(|path| path.parent()).collect();
    folders.sort_unstable();
    folders.dedup();
    folders.into_iter().find_map(xx_winapi::cloud::provider)
}

/// The provider that has any of `paths`, so that deleting them deletes them everywhere. Asks
/// about each folder once.
#[cfg(not(windows))]
pub fn provider_of(paths: &[PathBuf], home: &Path) -> Option<String> {
    if !available() {
        return None;
    }
    let mut folders: Vec<&Path> = paths.iter().filter_map(|path| path.parent()).collect();
    folders.sort_unstable();
    folders.dedup();
    let folder = folders.into_iter().find(|folder| is_cloud_folder(folder))?;
    let _local = xx_core::cloud::no_downloads();
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    #[cfg(target_os = "linux")]
    if let Some(client) = crate::sync_clients::session().name_of(&folder) {
        return Some(client.to_owned());
    }
    // So are an app's folder and a synced Desktop, whatever their paths say.
    let provider =
        place_of(&folder, home).filter(|place| place.path.starts_with(home.join(PROVIDERS)));
    Some(provider.map_or_else(|| ICLOUD_DRIVE.into(), |place| place.name))
}

/// None: the item isn't in the cloud.
pub fn status(path: &Path) -> Option<CloudStatus> {
    if let Some(status) = pretended_status(path, false) {
        return Some(status);
    }
    #[cfg(target_os = "macos")]
    {
        macos::facts(path).map(xx_core::cloud::CloudFacts::status)
    }
    #[cfg(target_os = "linux")]
    return crate::sync_clients::session().status(path);
    #[cfg(windows)]
    windows_status(path)
}

/// Only for what is in a provider's folder.
#[cfg(windows)]
fn windows_status(path: &Path) -> Option<CloudStatus> {
    use xx_core::cloud::{CloudFacts, is_online_only};
    let meta = std::fs::symlink_metadata(path).ok()?;
    let facts = match xx_winapi::cloud::standing(path).ok()? {
        Some(standing) => {
            let missing = is_online_only(path, &meta);
            let upload_error =
                if meta.is_file() && !missing && !standing.in_sync && !standing.excluded {
                    xx_winapi::cloud::provider_problem(path)
                        .flatten()
                        .map(str::to_owned)
                } else {
                    None
                };
            CloudFacts {
                missing,
                download_requested: missing && standing.kept && !meta.is_dir(),
                uploaded: Some(standing.in_sync),
                excluded: standing.excluded,
                upload_error,
                ..CloudFacts::default()
            }
        }
        // A new file is the provider's only once it was uploaded.
        None if meta.is_file() => CloudFacts {
            uploaded: Some(false),
            upload_error: xx_winapi::cloud::provider_problem(path.parent()?)?.map(str::to_owned),
            ..CloudFacts::default()
        },
        None => return None,
    };
    Some(facts.status())
}

/// Who has an iCloud item that is shared (MAC-C6). macOS names the owner and the last editor
/// only; its share sheet lists everyone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sharing {
    pub mine: bool,
    /// None: macOS gave no name.
    pub owner: Option<String>,
    pub editor: Option<String>,
    pub read_only: bool,
}

impl Sharing {
    /// The rows of Get Info.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        let owner = match (self.mine, &self.owner) {
            (true, _) => Some("You".to_owned()),
            (false, owner) => owner.clone(),
        };
        let access = (!self.mine).then(|| {
            let access = if self.read_only {
                "You can only view it"
            } else {
                "You can change it"
            };
            access.to_owned()
        });
        [
            ("Shared by", owner),
            ("Access", access),
            ("Last changed by", self.editor.clone()),
        ]
        .into_iter()
        .filter_map(|(label, text)| Some((label, text?)))
        .collect()
    }
}

/// None: the item isn't shared.
pub fn sharing(path: &Path) -> Option<Sharing> {
    if let Some(status) = pretended_status(path, false) {
        return status.shared.then(|| Sharing {
            mine: true,
            ..Sharing::default()
        });
    }
    #[cfg(target_os = "macos")]
    {
        macos::sharing(path)
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// The name Finder shows for `path`. Downloads nothing.
#[cfg(target_os = "macos")]
pub fn shown_name(path: &Path) -> Option<String> {
    macos::localized_name(path)
}

/// The picture macOS shows for a provider's folder, as a PNG of `size` pixels.
#[cfg(target_os = "macos")]
pub fn provider_icon(folder: &Path, size: u32) -> Option<Vec<u8>> {
    macos::icon(folder, size)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::NonNull;

    use objc2::rc::autoreleasepool;
    use objc2_foundation::{
        NSArray, NSError, NSNumber, NSString, NSURL, NSURLIsUbiquitousItemKey, NSURLResourceKey,
        NSURLUbiquitousItemDownloadRequestedKey, NSURLUbiquitousItemDownloadingErrorKey,
        NSURLUbiquitousItemDownloadingStatusKey, NSURLUbiquitousItemDownloadingStatusNotDownloaded,
        NSURLUbiquitousItemHasUnresolvedConflictsKey, NSURLUbiquitousItemIsDownloadingKey,
        NSURLUbiquitousItemIsExcludedFromSyncKey, NSURLUbiquitousItemIsSharedKey,
        NSURLUbiquitousItemIsUploadedKey, NSURLUbiquitousItemIsUploadingKey,
        NSURLUbiquitousItemUploadingErrorKey,
    };
    use xx_core::cloud::{CloudFacts, no_downloads};

    /// The name Finder shows. Downloads nothing and needs no permission.
    pub fn localized_name(path: &Path) -> Option<String> {
        let _local = no_downloads();
        autoreleasepool(|_| {
            // SAFETY: a constant string of the Foundation framework.
            let key = unsafe { objc2_foundation::NSURLLocalizedNameKey };
            let values = NSURL::from_directory_path(path)?
                .resourceValuesForKeys_error(&NSArray::from_slice(&[key]))
                .ok()?;
            let name = values.objectForKey(key)?.downcast::<NSString>().ok()?;
            Some(name.to_string())
        })
    }

    pub fn sharing(path: &Path) -> Option<super::Sharing> {
        use objc2_foundation::{
            NSPersonNameComponents, NSPersonNameComponentsFormatter,
            NSPersonNameComponentsFormatterOptions, NSPersonNameComponentsFormatterStyle,
            NSURLUbiquitousSharedItemCurrentUserPermissionsKey,
            NSURLUbiquitousSharedItemCurrentUserRoleKey,
            NSURLUbiquitousSharedItemMostRecentEditorNameComponentsKey,
            NSURLUbiquitousSharedItemOwnerNameComponentsKey,
            NSURLUbiquitousSharedItemPermissionsReadOnly, NSURLUbiquitousSharedItemRoleOwner,
        };
        let _local = no_downloads();
        autoreleasepool(|_| {
            // SAFETY: constant strings of the Foundation framework.
            let (keys, read_only, is_owner) = unsafe {
                (
                    [
                        NSURLUbiquitousItemIsSharedKey,
                        NSURLUbiquitousSharedItemCurrentUserRoleKey,
                        NSURLUbiquitousSharedItemCurrentUserPermissionsKey,
                        NSURLUbiquitousSharedItemOwnerNameComponentsKey,
                        NSURLUbiquitousSharedItemMostRecentEditorNameComponentsKey,
                    ],
                    NSURLUbiquitousSharedItemPermissionsReadOnly,
                    NSURLUbiquitousSharedItemRoleOwner,
                )
            };
            let values = NSURL::from_file_path(path)?
                .resourceValuesForKeys_error(&NSArray::from_slice(&keys))
                .ok()?;
            let [shared, role, permissions, owner, editor] = keys;
            let shared = values.objectForKey(shared)?;
            if !shared.downcast_ref::<NSNumber>()?.boolValue() {
                return None;
            }
            let is = |key: &NSURLResourceKey, value: &NSString| {
                values
                    .objectForKey(key)
                    .and_then(|found| found.downcast::<NSString>().ok())
                    .is_some_and(|found| *found == *value)
            };
            // No name at all is the user, or someone macOS has no name for.
            let name = |key: &NSURLResourceKey| {
                let parts = values.objectForKey(key)?;
                let text = NSPersonNameComponentsFormatter::localizedStringFromPersonNameComponents_style_options(
                    parts.downcast_ref::<NSPersonNameComponents>()?,
                    NSPersonNameComponentsFormatterStyle::Default,
                    NSPersonNameComponentsFormatterOptions::empty(),
                )
                .to_string();
                (!text.trim().is_empty()).then_some(text)
            };
            Some(super::Sharing {
                mine: is(role, is_owner),
                owner: name(owner),
                editor: name(editor),
                read_only: is(permissions, read_only),
            })
        })
    }

    pub fn icon(path: &Path, size: u32) -> Option<Vec<u8>> {
        use objc2::AnyThread;
        use objc2_app_kit::{
            NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace,
            NSGraphicsContext, NSWorkspace,
        };
        use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};
        autoreleasepool(|_| {
            let image =
                NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path.to_str()?));
            let side = size as isize;
            // SAFETY: without planes, the picture allocates its own memory.
            let picture = unsafe {
                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    std::ptr::null_mut(),
                    side,
                    side,
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    0,
                    0,
                )
            }?;
            let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&picture)?;
            NSGraphicsContext::saveGraphicsState_class();
            NSGraphicsContext::setCurrentContext(Some(&context));
            let zero = NSRect::new(NSPoint::new(0., 0.), NSSize::new(0., 0.));
            let whole = NSSize::new(size.into(), size.into());
            image.drawInRect_fromRect_operation_fraction(
                NSRect::new(zero.origin, whole),
                zero,
                NSCompositingOperation::Copy,
                1.,
            );
            NSGraphicsContext::restoreGraphicsState_class();
            // SAFETY: no properties.
            let png = unsafe {
                picture.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
            }?;
            Some(png.to_vec())
        })
    }

    pub fn facts(path: &Path) -> Option<CloudFacts> {
        let _local = no_downloads();
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        autoreleasepool(|_| {
            let start = NonNull::new(path.as_ptr().cast_mut())?;
            // SAFETY: the path is NUL-terminated and copied by the call.
            let url = unsafe {
                NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                    start, false, None,
                )
            };
            // SAFETY: constant strings of the Foundation framework.
            let keys: [&NSURLResourceKey; 11] = unsafe {
                [
                    NSURLIsUbiquitousItemKey,
                    NSURLUbiquitousItemDownloadingStatusKey,
                    NSURLUbiquitousItemIsDownloadingKey,
                    NSURLUbiquitousItemDownloadRequestedKey,
                    NSURLUbiquitousItemIsUploadingKey,
                    NSURLUbiquitousItemIsUploadedKey,
                    NSURLUbiquitousItemHasUnresolvedConflictsKey,
                    NSURLUbiquitousItemIsExcludedFromSyncKey,
                    NSURLUbiquitousItemDownloadingErrorKey,
                    NSURLUbiquitousItemUploadingErrorKey,
                    NSURLUbiquitousItemIsSharedKey,
                ]
            };
            let values = url
                .resourceValuesForKeys_error(&NSArray::from_slice(&keys))
                .ok()?;
            let flag = |key: &NSURLResourceKey| {
                let value = values.objectForKey(key)?;
                Some(value.downcast_ref::<NSNumber>()?.boolValue())
            };
            let error = |key: &NSURLResourceKey| {
                let value = values.objectForKey(key)?;
                let error = value.downcast_ref::<NSError>()?;
                Some(error.localizedDescription().to_string())
            };
            let [
                ubiquitous,
                download,
                downloading,
                requested,
                uploading,
                uploaded,
                conflict,
                excluded,
                download_error,
                upload_error,
                shared,
            ] = keys;
            if flag(ubiquitous) != Some(true) {
                return None;
            }
            let missing = values
                .objectForKey(download)
                .and_then(|value| value.downcast::<NSString>().ok())
                // SAFETY: a constant string of the Foundation framework.
                .is_some_and(|is| {
                    *is == *unsafe { NSURLUbiquitousItemDownloadingStatusNotDownloaded }
                });
            Some(CloudFacts {
                missing,
                downloading: flag(downloading) == Some(true),
                download_requested: flag(requested) == Some(true),
                uploading: flag(uploading) == Some(true),
                uploaded: flag(uploaded),
                conflict: flag(conflict) == Some(true),
                excluded: flag(excluded) == Some(true),
                shared: flag(shared) == Some(true),
                download_error: error(download_error),
                upload_error: error(upload_error),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_core::cloud::{CloudState, pretend_status};

    #[cfg(windows)]
    #[test]
    fn a_provider_problem_explains_pending_uploads_without_hydration() -> std::io::Result<()> {
        use xx_winapi::test_cloud::{Cloud, ProviderReport};

        let dir = tempfile::tempdir()?;
        let root = xx_core::paths::canonicalize(dir.path())?;
        let mut cloud = Cloud::new(&root)?;
        let online = cloud.file("online.txt", b"remote data")?;
        let changed = cloud.local_placeholder("changed.txt", b"edited data")?;
        let pending = root.join("pending.txt");
        std::fs::write(&pending, b"new data")?;
        assert_eq!(status(&pending).unwrap().state, CloudState::WaitingToUpload);
        assert_eq!(status(&changed).unwrap().state, CloudState::WaitingToUpload);

        cloud.report_status(ProviderReport::ConnectivityLost)?;
        let waiting = status(&pending).unwrap();
        assert_eq!(waiting.state, CloudState::Problem);
        assert_eq!(
            waiting.problem.as_deref(),
            Some("The cloud provider lost its connection")
        );
        assert_eq!(status(&changed).unwrap(), waiting);
        assert_eq!(status(&online).unwrap().state, CloudState::OnlineOnly);

        // The path API keeps the connectivity-loss report for the old connection.
        cloud.disconnect()?;
        cloud.connect()?;
        assert_eq!(status(&pending).unwrap().state, CloudState::WaitingToUpload);
        cloud.report_status(ProviderReport::Error)?;
        let blocked = status(&pending).unwrap();
        assert_eq!(blocked.state, CloudState::Problem);
        assert_eq!(
            blocked.problem.as_deref(),
            Some("The cloud provider reports a sync error")
        );
        assert_eq!(status(&changed).unwrap(), blocked);

        cloud.disconnect()?;
        cloud.connect()?;
        assert_eq!(status(&pending).unwrap().state, CloudState::WaitingToUpload);
        assert_eq!(status(&changed).unwrap().state, CloudState::WaitingToUpload);
        assert_eq!(status(&online).unwrap().state, CloudState::OnlineOnly);
        assert_eq!(cloud.downloads(), 0);
        assert_eq!(cloud.listings(), 0);
        Ok(())
    }

    #[test]
    fn ordinary_files_have_no_status() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(status(&file), None);
        assert_eq!(status(&temp.path().join("missing")), None);
        assert!(!is_cloud_folder(temp.path()) && !below_a_root(&file));
        pretend_status(&file, Some(CloudState::Uploading.into()));
        assert_eq!(status(&file), Some(CloudState::Uploading.into()));
        assert!(is_cloud_folder(temp.path()));
        pretend_status(&file, None);
        assert!(!is_cloud_folder(temp.path()));
    }

    #[test]
    fn cloud_folders_have_names() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        // Elsewhere than on a Mac, cloud folders only exist while some item pretends.
        pretend_status(&home.join("x"), Some(CloudState::Uploading.into()));
        assert_eq!(places_in(home), []);
        for folder in [
            "Library/Mobile Documents/com~apple~CloudDocs",
            "Library/CloudStorage/OneDrive-Personal",
            "Library/CloudStorage/OneDrive-Example",
            "Library/CloudStorage/GoogleDrive-ann@example.com",
            "Library/CloudStorage/Dropbox",
        ] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::fs::write(home.join("Library/CloudStorage/.DS_Store"), "").unwrap();
        let found = places_in(home);
        let names: Vec<_> = found.iter().map(|place| place.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "iCloud Drive",
                "Dropbox",
                "Google Drive",
                "OneDrive (Example)",
                "OneDrive (Personal)"
            ]
        );
        assert_eq!(
            place_of(&found[0].path.join("a/b"), home).as_ref(),
            Some(&found[0])
        );
        assert_eq!(place_of(&found[2].path, home).as_ref(), Some(&found[2]));
        assert_eq!(place_of(&home.join("Library/CloudStorage"), home), None);
        assert_eq!(place_of(&home.join("Documents"), home), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_folders_are_told_apart() {
        let found = [
            ("OneDrive", r"C:\Users\ann\OneDrive"),
            ("Dropbox", r"D:\Dropbox"),
            ("OneDrive", r"C:\Users\ann\OneDrive - Example"),
        ];
        let named = roots::named((found.into_iter()).map(|(name, at)| (name.into(), at.into())));
        let names: Vec<_> = named.iter().map(|place| place.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Dropbox",
                "OneDrive (OneDrive)",
                "OneDrive (OneDrive - Example)"
            ]
        );
        let is_in = |path: &str| roots::is_in(Path::new(path), &named[1].path);
        assert!(is_in(r"C:\Users\ann\OneDrive"));
        assert!(is_in(r"c:\users\Ann\onedrive\a\b.txt"));
        assert!(!is_in(r"C:\Users\ann\OneDrive - Example\a"));
        assert!(!is_in(r"C:\Users\ann"));
    }

    #[test]
    fn sharing_says_who_and_what_they_may_do() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(sharing(temp.path()), None);
        let file = temp.path().join("a");
        let status = CloudState::Downloaded.into();
        pretend_status(
            &file,
            Some(CloudStatus {
                shared: true,
                ..status
            }),
        );
        assert_eq!(
            sharing(&file).unwrap().rows(),
            [("Shared by", "You".into())]
        );
        pretend_status(&file, None);
        let theirs = Sharing {
            owner: Some("Ada Lovelace".into()),
            editor: Some("Grace Hopper".into()),
            read_only: true,
            ..Sharing::default()
        };
        assert_eq!(
            theirs.rows(),
            [
                ("Shared by", "Ada Lovelace".to_owned()),
                ("Access", "You can only view it".into()),
                ("Last changed by", "Grace Hopper".into()),
            ]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn the_provider_is_named_for_its_folders() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let file = |folder: &str| {
            let folder = home.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join("a");
            pretend_status(&file, Some(CloudState::Downloaded.into()));
            file
        };
        let pages = file("Library/Mobile Documents/com~apple~Pages/Documents");
        let dropbox = file("Library/CloudStorage/Dropbox");
        let desktop = file("Desktop");
        let own = home.join("own/b");
        let of = |path: &PathBuf| provider_of(&[own.clone(), path.clone()], &home);
        assert_eq!(of(&pages).as_deref(), Some(ICLOUD_DRIVE), "not the app");
        assert_eq!(of(&dropbox).as_deref(), Some("Dropbox"));
        assert_eq!(of(&desktop).as_deref(), Some(ICLOUD_DRIVE));
        assert_eq!(provider_of(std::slice::from_ref(&own), &home), None);
    }

    #[test]
    fn app_folders_have_their_apps_names() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        pretend_status(&home.join("x"), Some(CloudState::Uploading.into()));
        assert!(app_folders(home).is_err(), "there is no such folder");
        let containers = home.join("Library/Mobile Documents");
        for folder in [
            "com~apple~CloudDocs/a",
            "iCloud~org~Zed/Documents",
            "com~apple~Pages/Documents/b",
            "com~no~documents",
        ] {
            std::fs::create_dir_all(containers.join(folder)).unwrap();
        }
        let private = if cfg!(target_os = "macos") {
            "com~private"
        } else {
            ".com~private"
        };
        std::fs::create_dir_all(containers.join(private).join("Documents")).unwrap();
        #[cfg(target_os = "macos")]
        assert!(
            std::process::Command::new("chflags")
                .arg("hidden")
                .arg(containers.join(private))
                .status()
                .unwrap()
                .success()
        );
        let found = app_folders(home).unwrap();
        let names: Vec<_> = found.iter().map(|place| place.name.as_str()).collect();
        assert_eq!(names, ["Pages", "Zed"]);
        let pages = containers.join("com~apple~Pages");
        assert_eq!(found[0].path, pages.join("Documents"));
        assert_eq!(
            place_of(&pages.join("Documents/b"), home).as_ref(),
            Some(&found[0])
        );
        assert_eq!(place_of(&pages, home), None);
        assert_eq!(place_of(&containers, home), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_has_a_picture() {
        let temp = tempfile::tempdir().unwrap();
        let png = std::thread::scope(|scope| {
            let path = temp.path();
            scope.spawn(move || provider_icon(path, 64)).join().unwrap()
        })
        .unwrap();
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(&png[16..24], [0, 0, 0, 64, 0, 0, 0, 64], "64 × 64");
        assert!(png.len() > 500, "not empty: {} bytes", png.len());
    }

    /// `XXPLORER_CLOUD_ITEM=… cargo test -p xx-sys what_macos_says -- --ignored --nocapture`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs an item in a cloud folder in XXPLORER_CLOUD_ITEM"]
    fn what_macos_says_about_a_cloud_item() {
        let item = std::env::var_os("XXPLORER_CLOUD_ITEM").expect("XXPLORER_CLOUD_ITEM");
        let item = Path::new(&item);
        let before = xx_core::cloud::online_only(item);
        let status = status(item).expect("a cloud item");
        println!("{:?}: {}", item, status.text());
        assert!(is_cloud_folder(item.parent().unwrap()));
        assert_eq!(
            xx_core::cloud::online_only(item),
            before,
            "asking changes nothing"
        );
        assert_eq!(status.state == CloudState::OnlineOnly, before);
    }

    /// Uploads a file of its own, removes the local copy, downloads it again and deletes it,
    /// printing every state on the way. In Terminal, which may write to iCloud Drive:
    /// `XXPLORER_CLOUD_FOLDER=… cargo test -p xx-sys there_and_back -- --ignored --nocapture`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a folder in iCloud Drive in XXPLORER_CLOUD_FOLDER"]
    fn a_file_goes_to_the_cloud_there_and_back() {
        use crate::downloads;
        use std::time::{Duration, Instant};
        struct Delete(std::path::PathBuf);
        impl Drop for Delete {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let folder = std::env::var_os("XXPLORER_CLOUD_FOLDER").expect("XXPLORER_CLOUD_FOLDER");
        let file = Path::new(&folder).join(format!("xx-states-{}.bin", std::process::id()));
        // Noise from the system, so it can't be compressed away: 40 MB takes a while.
        let mut noise = std::fs::File::open("/dev/urandom").unwrap();
        let mut out = std::fs::File::create_new(&file).unwrap();
        let _delete = Delete(file.clone());
        std::io::copy(&mut std::io::Read::take(&mut noise, 40_000_000), &mut out).unwrap();
        drop(out);
        let follow = |until: CloudState| {
            let start = Instant::now();
            let mut last = None;
            let mut settled = 0;
            while start.elapsed() < Duration::from_secs(300) {
                let now = status(&file);
                if now != last {
                    let text = now.as_ref().map_or("Not a cloud item".into(), |s| s.text());
                    println!("{:>7.1} s  {text}", start.elapsed().as_secs_f32());
                    last = now;
                    settled = 0;
                }
                settled += 1;
                if settled >= 20 && last.as_ref().is_some_and(|s| s.state == until) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("still {last:?} after five minutes, not {until:?}");
        };
        let only = std::slice::from_ref(&file);
        let remove = || {
            println!("Remove Download");
            let failed = downloads::remove(only, &mut || Ok(())).unwrap();
            assert!(failed.is_empty(), "{failed:?}");
            follow(CloudState::OnlineOnly);
            assert!(xx_core::cloud::online_only(&file));
        };
        println!("A new file of 40 MB");
        follow(CloudState::Downloaded);
        remove();
        println!("Download Now, stopped on the way");
        let start = Instant::now();
        let stopped = downloads::fetch(only, &mut |progress| {
            println!("{:>7.1} s  {progress:?}", start.elapsed().as_secs_f32());
            match start.elapsed() > Duration::from_millis(1500) {
                true => Err(std::io::ErrorKind::Interrupted.into()),
                false => Ok(()),
            }
        });
        println!("stopped: {}", stopped.is_err());
        std::thread::sleep(Duration::from_secs(5));
        println!("online only again: {}", xx_core::cloud::online_only(&file));
        println!("Download Now");
        let start = Instant::now();
        let mut last = None;
        let done = downloads::fetch(only, &mut |progress| {
            if last.as_ref() != Some(&progress) {
                println!("{:>7.1} s  {progress:?}", start.elapsed().as_secs_f32());
                last = Some(progress);
            }
            Ok(())
        })
        .unwrap();
        assert!(done.failed.is_empty(), "{done:?}");
        assert!(!xx_core::cloud::online_only(&file));
        follow(CloudState::Downloaded);
        remove();
        println!("Keep Downloaded, which should download it by itself");
        downloads::set_kept(&file, true).unwrap();
        follow(CloudState::Downloaded);
        println!("macOS may refuse to remove it now");
        println!("{:?}", downloads::remove(only, &mut || Ok(())));
        downloads::set_kept(&file, false).unwrap();
        remove();
    }
}
