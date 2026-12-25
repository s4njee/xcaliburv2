//! For tests: a folder that Windows keeps in step with a cloud provider, as OneDrive's is, with
//! this process as the provider. Its files are real placeholders, and every download is counted
//! (WIN-P06).

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{mem, ptr, slice};

use windows_sys::Win32::Foundation::STATUS_SUCCESS;
use windows_sys::Win32::Storage::CloudFilters::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
};
use windows_sys::core::{GUID, HRESULT};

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
}

impl Cloud {
    /// Make the empty folder `root` a provider's. It must be on NTFS.
    pub fn new(root: &Path) -> io::Result<Self> {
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
        };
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
        // `cloud` disconnects before it frees them.
        check(unsafe {
            CfConnectSyncRoot(
                path.as_ptr(),
                callbacks.as_ptr(),
                ptr::from_ref(&*cloud.asked).cast(),
                CF_CONNECT_FLAG_NONE,
                &mut cloud.key,
            )
        })?;
        Ok(cloud)
    }

    /// A file that is online only, and holds `contents` (1 to 4096 bytes) once downloaded.
    pub fn file(&self, name: &str, contents: &[u8]) -> io::Result<PathBuf> {
        assert!((1..=4096).contains(&contents.len()));
        self.placeholder(name, contents, false, CF_PLACEHOLDER_CREATE_FLAG_NONE)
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

    /// Make a placeholder an ordinary file or folder.
    pub fn revert(path: &Path) -> io::Result<()> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        let file = std::fs::OpenOptions::new()
            .access_mode(0x0002 | 0x0080 | 0x0100)
            .custom_flags(0x0220_0000)
            .open(path)?;
        // SAFETY: a live handle, used without overlapped I/O.
        check(unsafe {
            CfRevertPlaceholder(file.as_raw_handle(), CF_REVERT_FLAG_NONE, ptr::null_mut())
        })
    }

    /// How often Windows asked for a file's contents.
    pub fn downloads(&self) -> usize {
        self.asked.downloads.load(Ordering::SeqCst)
    }

    /// How often Windows asked for a folder's list.
    pub fn listings(&self) -> usize {
        self.asked.listings.load(Ordering::SeqCst)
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
        let path = wide(&self.root);
        // SAFETY: the key is this connection's, or 0, which Windows refuses. Disconnecting waits
        // for the callbacks, so nothing reads the counters afterwards.
        unsafe {
            CfDisconnectSyncRoot(self.key);
            CfUnregisterSyncRoot(path.as_ptr());
        }
    }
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

fn check(result: HRESULT) -> io::Result<()> {
    if result < 0 {
        // An HRESULT that wraps a Win32 error reads as that error.
        let code = if (result as u32) >> 16 == 0x8007 {
            result & 0xffff
        } else {
            result
        };
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}
