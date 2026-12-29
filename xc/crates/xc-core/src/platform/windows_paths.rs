//! Extraction operations rooted at directory handles rather than reconstructed paths.

use super::{Metadata, MetadataExt, file_metadata, plain_file};
use cap_std::fs::Dir;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle},
};
use std::path::{Component, Path};
use std::ptr::{null, null_mut};
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_INFORMATION_CLASS, FILE_NON_DIRECTORY_FILE,
        FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, FileLinkInformation,
        FileRenameInformation, NTCREATEFILE_CREATE_DISPOSITION, NtCreateFile, NtSetInformationFile,
    },
};
use windows_sys::Win32::{
    Foundation::{
        GENERIC_READ, GENERIC_WRITE, HANDLE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError,
        UNICODE_STRING,
    },
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO_EX, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FileDispositionInfoEx, SYNCHRONIZE,
        SetFileInformationByHandle,
    },
    System::IO::IO_STATUS_BLOCK,
};

const COMPONENT_LIMIT: usize = 255;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    if !matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
        || !crate::entry::safe_component(name)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one Windows path component",
        ));
    }
    let wide: Vec<_> = name.encode_wide().collect();
    if wide.len() > COMPONENT_LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(wide)
}

fn open_at(
    parent: HANDLE,
    name: &OsStr,
    access: u32,
    share: u32,
    disposition: NTCREATEFILE_CREATE_DISPOSITION,
    kind: u32,
) -> io::Result<File> {
    let mut wide = component(name)?;
    let bytes = (wide.len() * size_of::<u16>()) as u16;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut status = IO_STATUS_BLOCK::default();
    let mut file = null_mut();
    // SAFETY: the parent, counted component and buffers are live for this synchronous call.
    // The source name has one component and FILE_OPEN_REPARSE_POINT opens the entry itself.
    let result = unsafe {
        NtCreateFile(
            &mut file,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    native_result(result)?;
    // SAFETY: successful NtCreateFile returns an owned handle.
    Ok(unsafe { File::from_raw_handle(file) })
}

fn native_result(status: i32) -> io::Result<()> {
    if status < 0 {
        // SAFETY: this function only receives a status returned by a native file operation.
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn open_relative_directory(root: &Dir, path: &Path) -> io::Result<File> {
    walk_directory(root, path, false)
}

pub(crate) fn create_relative_directories(root: &Dir, path: &Path) -> io::Result<()> {
    walk_directory(root, path, true).map(drop)
}

fn walk_directory(root: &Dir, path: &Path, create: bool) -> io::Result<File> {
    let mut directory = root.try_clone()?.into_std_file();
    for component in path.components() {
        let name = match component {
            Component::CurDir => continue,
            Component::Normal(name) => name,
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        };
        let open = || {
            open_at(
                directory.as_raw_handle(),
                name,
                GENERIC_READ,
                SHARE,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            )
        };
        let opened = if create {
            match open_at(
                directory.as_raw_handle(),
                name,
                GENERIC_READ,
                SHARE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE,
            ) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => open()?,
                result => result?,
            }
        } else {
            open()?
        };
        plain_file(&opened, true)?;
        directory = opened;
    }
    Ok(directory)
}

fn parent_of<'a>(root: &Dir, path: &'a Path) -> io::Result<(File, &'a OsStr)> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let parent = open_relative_directory(root, crate::parent_of(path))?;
    Ok((parent, name))
}

pub(crate) fn create_relative_directory(root: &Dir, path: &Path) -> io::Result<()> {
    let (parent, name) = parent_of(root, path)?;
    open_at(
        parent.as_raw_handle(),
        name,
        GENERIC_READ,
        SHARE,
        FILE_CREATE,
        FILE_DIRECTORY_FILE,
    )
    .map(drop)
}

pub(crate) fn open_relative_file(
    root: &Dir,
    path: &Path,
    write: bool,
    create: bool,
) -> io::Result<File> {
    let (parent, name) = parent_of(root, path)?;
    let access = if write {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    let disposition = if create { FILE_CREATE } else { FILE_OPEN };
    let file = open_at(
        parent.as_raw_handle(),
        name,
        access,
        SHARE,
        disposition,
        FILE_NON_DIRECTORY_FILE,
    )?;
    plain_file(&file, false)?;
    Ok(file)
}

pub(crate) fn relative_metadata(root: &Dir, path: &Path) -> io::Result<Metadata> {
    if path == Path::new(".") || path.as_os_str().is_empty() {
        return root.dir_metadata();
    }
    let (parent, name) = parent_of(root, path)?;
    let file = open_at(
        parent.as_raw_handle(),
        name,
        FILE_READ_ATTRIBUTES,
        SHARE,
        FILE_OPEN,
        0,
    )?;
    file_metadata(&file)
}

/// Rename one entry between two held directories, with a kernel-enforced no-replace option.
pub(crate) fn rename_checked(
    from: &Dir,
    source: &Path,
    to: &Dir,
    target: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<()> {
    let file = open_at(
        from.as_raw_handle(),
        source.as_os_str(),
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ,
        FILE_OPEN,
        0,
    )?;
    check_identity(&file, expected)?;
    name_file(
        &file,
        to.as_raw_handle(),
        target.as_os_str(),
        FileRenameInformation,
    )
}

pub(crate) fn hard_link_relative(
    from: &Dir,
    source: &Path,
    to: &Dir,
    target: &Path,
) -> io::Result<()> {
    let (from, source) = parent_of(from, source)?;
    let (to, target) = parent_of(to, target)?;
    let file = open_at(
        from.as_raw_handle(),
        source,
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
        FILE_SHARE_READ,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE,
    )?;
    plain_file(&file, false)?;
    name_file(&file, to.as_raw_handle(), target, FileLinkInformation)
}

fn name_file(
    file: &File,
    to: HANDLE,
    target: &OsStr,
    class: FILE_INFORMATION_CLASS,
) -> io::Result<()> {
    let target = component(target)?;
    #[repr(C)]
    struct Name {
        replace: u32,
        root: HANDLE,
        bytes: u32,
        name: [u16; COMPONENT_LIMIT],
    }
    let mut name = Name {
        replace: 0,
        root: to,
        bytes: (target.len() * size_of::<u16>()) as u32,
        name: [0; COMPONENT_LIMIT],
    };
    name.name[..target.len()].copy_from_slice(&target);
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the aligned input matches FILE_RENAME_INFORMATION and FILE_LINK_INFORMATION.
    // Both handles remain live throughout the synchronous call.
    native_result(unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            std::ptr::from_ref(&name).cast(),
            size_of::<Name>() as u32,
            class,
        )
    })
}

fn check_identity(file: &File, expected: Option<(u64, u64)>) -> io::Result<()> {
    if let Some(expected) = expected {
        let metadata = file_metadata(file)?;
        if expected != (metadata.dev(), metadata.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "entry changed during extraction",
            ));
        }
    }
    Ok(())
}

pub(crate) fn remove_checked(
    root: &Dir,
    path: &Path,
    expected: Option<(u64, u64)>,
) -> io::Result<()> {
    let (parent, name) = parent_of(root, path)?;
    let file = open_at(
        parent.as_raw_handle(),
        name,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ,
        FILE_OPEN,
        0,
    )?;
    check_identity(&file, expected)?;
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: this disposition applies to the selected file or directory handle only.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            std::ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
