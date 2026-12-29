//! For tests: a folder that Windows keeps in step with a cloud provider, as OneDrive's is, with
//! this process as the provider. Its files are real placeholders, and every download is counted
//! (WIN-P06).

use std::ffi::c_void;
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use std::{mem, ptr, slice};

use windows_sys::Win32::Foundation::{HANDLE, STATUS_SUCCESS};
use windows_sys::Win32::Storage::CloudFilters::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_UNPINNED, FILE_BASIC_INFO,
};
use windows_sys::core::GUID;

use crate::errors::check;

/// 2020-01-01, in 100 ns since 1601.
const DATE: i64 = 132_223_104_000_000_000;

#[derive(Default)]
struct Asked {
    downloads: AtomicUsize,
    listings: AtomicUsize,
}

/// While this lives, Windows asks this process for what isn't on the computer.
pub struct Cloud {
    root: PathBuf,
    key: CF_CONNECTION_KEY,
    /// Windows holds its address until the connection ends.
    asked: Box<Asked>,
    /// Frees the space of what is marked for it, until told to stop.
    freeing: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    /// Windows can mix up two that come and go at once under one provider's name.
    _alone: MutexGuard<'static, ()>,
}

pub enum ProviderReport {
    ConnectivityLost,
    Error,
}

static ALONE: Mutex<()> = Mutex::new(());

impl Cloud {
    /// Make the empty folder `root` a provider's. It must be on NTFS.
    pub fn new(root: &Path) -> io::Result<Self> {
        let alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
        let path = wide(root);
        let name = wide(Path::new("xxplorer tests"));
        let version = wide(Path::new("1"));
        // SAFETY: plain data, for which zeros are valid.
        let mut registration: CF_SYNC_REGISTRATION = unsafe { mem::zeroed() };
        registration.StructSize = size_of::<CF_SYNC_REGISTRATION>() as u32;
        registration.ProviderName = name.as_ptr();
        registration.ProviderVersion = version.as_ptr();
        registration.ProviderId = GUID::from_u128(0x5d2c_8a0e_6d0b_4c52_9b51_1f3c_77aa_0e61);
        // SAFETY: as above.
        let mut policies: CF_SYNC_POLICIES = unsafe { mem::zeroed() };
        policies.StructSize = size_of::<CF_SYNC_POLICIES>() as u32;
        policies.Hydration.Primary = CF_HYDRATION_POLICY_FULL;
        policies.Population.Primary = CF_POPULATION_POLICY_FULL;
        policies.InSync = CF_INSYNC_POLICY_NONE;
        policies.HardLink = CF_HARDLINK_POLICY_NONE;
        policies.PlaceholderManagement = CF_PLACEHOLDER_MANAGEMENT_POLICY_DEFAULT;
        // SAFETY: every pointer lives through the call.
        check(unsafe {
            CfRegisterSyncRoot(
                path.as_ptr(),
                &registration,
                &policies,
                CF_REGISTER_FLAG_DISABLE_ON_DEMAND_POPULATION_ON_ROOT,
            )
        })?;
        let mut cloud = Self {
            root: root.to_owned(),
            key: 0,
            asked: Box::default(),
            freeing: None,
            _alone: alone,
        };
        cloud.connect()?;
        Ok(cloud)
    }

    /// Start serving requests for this fixture's registered root.
    pub fn connect(&mut self) -> io::Result<()> {
        if self.key != 0 {
            return Ok(());
        }
        let path = wide(&self.root);
        let callbacks = [
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_DATA,
                Callback: Some(fetch_data),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_FETCH_PLACEHOLDERS,
                Callback: Some(fetch_placeholders),
            },
            CF_CALLBACK_REGISTRATION {
                Type: CF_CALLBACK_TYPE_NONE,
                Callback: None,
            },
        ];
        // SAFETY: the table ends as required, and the counters outlive the connection: dropping
        // this fixture disconnects before it frees them.
        check(unsafe {
            CfConnectSyncRoot(
                path.as_ptr(),
                callbacks.as_ptr(),
                ptr::from_ref(&*self.asked).cast(),
                CF_CONNECT_FLAG_NONE,
                &mut self.key,
            )
        })
    }

    /// A file that is online only, and holds `contents` (1 to 4096 bytes) once downloaded.
    pub fn file(&self, name: &str, contents: &[u8]) -> io::Result<PathBuf> {
        assert!((1..=4096).contains(&contents.len()));
        self.placeholder(name, contents, false, CF_PLACEHOLDER_CREATE_FLAG_NONE)
    }

    /// A hydrated placeholder that starts out of sync, without having fetched anything.
    pub fn local_placeholder(&self, name: &str, contents: &[u8]) -> io::Result<PathBuf> {
        assert!((1..=4096).contains(&contents.len()));
        let path = self.root.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(contents)?;
        // SAFETY: a live handle to the fixture file with write access and a live identity buffer.
        check(unsafe {
            CfConvertToPlaceholder(
                file.as_raw_handle(),
                contents.as_ptr().cast(),
                contents.len() as u32,
                CF_CONVERT_FLAG_NONE,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })?;
        Ok(path)
    }

    /// A folder whose list is here.
    pub fn folder(&self, name: &str) -> io::Result<PathBuf> {
        let flag = CF_PLACEHOLDER_CREATE_FLAG_DISABLE_ON_DEMAND_POPULATION;
        self.placeholder(name, b"folder", true, flag)
    }

    /// A folder whose list has to be asked for. It turns out empty.
    pub fn unlisted_folder(&self, name: &str) -> io::Result<PathBuf> {
        self.placeholder(name, b"folder", true, CF_PLACEHOLDER_CREATE_FLAG_NONE)
    }

    /// From now on free the space of files that are marked for it, as OneDrive does.
    pub fn frees_space(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        let (root, stopped) = (self.root.clone(), stop.clone());
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let _ = free_marked(&root);
                thread::sleep(Duration::from_millis(50));
            }
        });
        self.freeing = Some((stop, thread));
    }

    /// How often Windows asked for a file's contents.
    pub fn downloads(&self) -> usize {
        self.asked.downloads.load(Ordering::SeqCst)
    }

    /// How often Windows asked for a folder's list.
    pub fn listings(&self) -> usize {
        self.asked.listings.load(Ordering::SeqCst)
    }

    /// Publish a root-wide status through the real Windows Cloud Files connection.
    pub fn report_status(&self, status: ProviderReport) -> io::Result<()> {
        let status = match status {
            ProviderReport::ConnectivityLost => CF_PROVIDER_STATUS_CONNECTIVITY_LOST,
            ProviderReport::Error => CF_PROVIDER_STATUS_ERROR,
        };
        // SAFETY: Windows validates the connection key, which belongs to this fixture.
        check(unsafe { CfUpdateSyncProviderStatus(self.key, status) })
    }

    /// Stop serving requests while keeping the root registered and its placeholders intact.
    pub fn disconnect(&mut self) -> io::Result<()> {
        if self.key != 0 {
            // SAFETY: the key is for this provider and the callback data is still live.
            check(unsafe { CfDisconnectSyncRoot(self.key) })?;
            self.key = 0;
        }
        Ok(())
    }

    /// The contents travel as the identity, which Windows gives back when it asks for them.
    fn placeholder(
        &self,
        name: &str,
        identity: &[u8],
        folder: bool,
        flags: CF_PLACEHOLDER_CREATE_FLAGS,
    ) -> io::Result<PathBuf> {
        let path = self.root.join(name);
        let parent = wide(path.parent().expect("a name in the root"));
        let name = wide(Path::new(path.file_name().expect("a name")));
        let mut info = CF_PLACEHOLDER_CREATE_INFO {
            RelativeFileName: name.as_ptr(),
            FsMetadata: CF_FS_METADATA {
                BasicInfo: FILE_BASIC_INFO {
                    CreationTime: DATE,
                    LastAccessTime: DATE,
                    LastWriteTime: DATE,
                    ChangeTime: DATE,
                    FileAttributes: if folder {
                        FILE_ATTRIBUTE_DIRECTORY
                    } else {
                        FILE_ATTRIBUTE_NORMAL
                    },
                },
                FileSize: if folder { 0 } else { identity.len() as i64 },
            },
            FileIdentity: identity.as_ptr().cast(),
            FileIdentityLength: identity.len() as u32,
            Flags: flags | CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
            Result: 0,
            CreateUsn: 0,
        };
        let mut made = 0;
        // SAFETY: one entry, whose pointers live through the call.
        check(unsafe {
            CfCreatePlaceholders(
                parent.as_ptr(),
                &mut info,
                1,
                CF_CREATE_FLAG_NONE,
                &mut made,
            )
        })?;
        check(info.Result)?;
        Ok(path)
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.freeing.take() {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
        }
        let path = wide(&self.root);
        // Disconnecting waits for callbacks before their counters are freed.
        let _ = self.disconnect();
        // SAFETY: this is the NUL-terminated path of this fixture's registered root.
        unsafe { CfUnregisterSyncRoot(path.as_ptr()) };
    }
}

fn free_marked(folder: &Path) -> io::Result<()> {
    const ELSEWHERE: u32 = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN;
    for entry in std::fs::read_dir(folder)?.flatten() {
        let path = entry.path();
        let attributes = std::fs::symlink_metadata(&path)?.file_attributes();
        if attributes & ELSEWHERE != 0 {
            // Nothing is here.
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            free_marked(&path)?;
        } else if attributes & FILE_ATTRIBUTE_UNPINNED != 0 {
            // A file that is open is tried again later.
            let _ = free_space(&path);
        }
    }
    Ok(())
}

/// Give back the space the file's contents take here. Windows refuses if the provider doesn't have
/// them as they are, or if a program has the file open.
fn free_space(file: &Path) -> io::Result<()> {
    struct Protected(HANDLE);
    impl Drop for Protected {
        fn drop(&mut self) {
            // SAFETY: CfOpenFileWithOplock gave it to us.
            unsafe { CfCloseHandle(self.0) };
        }
    }
    let path = wide(file);
    let mut handle = ptr::null_mut();
    // Alone, so that nobody writes to the file meanwhile.
    let flags = CF_OPEN_FILE_FLAG_EXCLUSIVE | CF_OPEN_FILE_FLAG_WRITE_ACCESS;
    // SAFETY: the path ends in NUL, and the handle is writable.
    check(unsafe { CfOpenFileWithOplock(path.as_ptr(), flags, &mut handle) })?;
    let handle = Protected(handle);
    // SAFETY: a live handle, the whole file, and no overlapped call.
    check(unsafe {
        CfDehydratePlaceholder(handle.0, 0, -1, CF_DEHYDRATE_FLAG_NONE, ptr::null_mut())
    })
}

/// An answer to what `info` asked for.
fn answer(info: &CF_CALLBACK_INFO, kind: CF_OPERATION_TYPE) -> CF_OPERATION_INFO {
    CF_OPERATION_INFO {
        StructSize: size_of::<CF_OPERATION_INFO>() as u32,
        Type: kind,
        ConnectionKey: info.ConnectionKey,
        TransferKey: info.TransferKey,
        CorrelationVector: info.CorrelationVector,
        SyncStatus: ptr::null(),
        RequestKey: info.RequestKey,
    }
}

unsafe extern "system" fn fetch_data(
    info: *const CF_CALLBACK_INFO,
    _: *const CF_CALLBACK_PARAMETERS,
) {
    // SAFETY: Windows gives valid data for the length of the call, and the context is the
    // `Asked` of a `Cloud` that is still connected.
    let (info, asked) = unsafe { (&*info, &*(*info).CallbackContext.cast::<Asked>()) };
    asked.downloads.fetch_add(1, Ordering::SeqCst);
    // SAFETY: the identity is as long as it says.
    let contents = unsafe {
        slice::from_raw_parts(
            info.FileIdentity.cast::<u8>(),
            info.FileIdentityLength as usize,
        )
    };
    let mut parameters = CF_OPERATION_PARAMETERS {
        ParamSize: size_of::<CF_OPERATION_PARAMETERS>() as u32,
        Anonymous: CF_OPERATION_PARAMETERS_0 {
            TransferData: CF_OPERATION_PARAMETERS_0_0 {
                Flags: 0,
                CompletionStatus: STATUS_SUCCESS,
                Buffer: contents.as_ptr().cast::<c_void>(),
                Offset: 0,
                Length: contents.len() as i64,
            },
        },
    };
    // SAFETY: both structures and the buffer live through the call.
    let result = unsafe {
        CfExecute(
            &answer(info, CF_OPERATION_TYPE_TRANSFER_DATA),
            &mut parameters,
        )
    };
    if result < 0 {
        eprintln!("the test's cloud couldn't send a file: {result:#x}");
    }
}

unsafe extern "system" fn fetch_placeholders(
    info: *const CF_CALLBACK_INFO,
    _: *const CF_CALLBACK_PARAMETERS,
) {
    // SAFETY: as in `fetch_data`.
    let (info, asked) = unsafe { (&*info, &*(*info).CallbackContext.cast::<Asked>()) };
    asked.listings.fetch_add(1, Ordering::SeqCst);
    let mut parameters = CF_OPERATION_PARAMETERS {
        ParamSize: size_of::<CF_OPERATION_PARAMETERS>() as u32,
        Anonymous: CF_OPERATION_PARAMETERS_0 {
            TransferPlaceholders: CF_OPERATION_PARAMETERS_0_4 {
                Flags: CF_OPERATION_TRANSFER_PLACEHOLDERS_FLAG_DISABLE_ON_DEMAND_POPULATION,
                CompletionStatus: STATUS_SUCCESS,
                PlaceholderTotalCount: 0,
                PlaceholderArray: ptr::null_mut(),
                PlaceholderCount: 0,
                EntriesProcessed: 0,
            },
        },
    };
    // SAFETY: both structures live through the call.
    let result = unsafe {
        CfExecute(
            &answer(info, CF_OPERATION_TYPE_TRANSFER_PLACEHOLDERS),
            &mut parameters,
        )
    };
    if result < 0 {
        eprintln!("the test's cloud couldn't send a list: {result:#x}");
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
