//! Shared filesystem checks for catalog entries and incomplete downloads.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs::File, path::Path, time::UNIX_EPOCH};

/// Creation time helps distinguish reused file numbers on filesystems that expose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileId {
    volume: u64,
    number: u64,
    created: Option<u128>,
}

pub(crate) fn identity(f: &File) -> Result<FileId> {
    identity_with_links(f, 1)
}

pub(crate) fn identity_with_links(f: &File, links: u64) -> Result<FileId> {
    let (volume, number) = location(f, links)?;
    let created = f
        .metadata()?
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    Ok(FileId {
        volume,
        number,
        created,
    })
}

// Compare open file identities and reject hard links on each supported OS.
#[cfg(unix)]
fn location(f: &File, links: u64) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = f.metadata()?;
    ensure!(m.nlink() == links, "file link count changed");
    Ok((m.dev(), m.ino()))
}
#[cfg(windows)]
fn location(f: &File, links: u64) -> Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the handle lives through the call. Windows initializes info on success.
    let info = unsafe {
        if GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    ensure!(
        u64::from(info.nNumberOfLinks) == links,
        "file link count changed"
    );
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
pub fn checked_file(path: &Path, append: bool) -> Result<File> {
    open_regular(path, append, false)
}

pub(crate) fn open_for_restart(path: &Path) -> Result<File> {
    open_regular(path, false, true)
}

fn open_regular(path: &Path, append: bool, write: bool) -> Result<File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular file"
    );
    let f = File::options()
        .read(true)
        .write(write)
        .append(append)
        .open(path)?;
    ensure!(
        f.metadata()?.is_file()
            && path.symlink_metadata()?.is_file()
            && location(&f, 1)? == location(&File::open(path)?, 1)?,
        "file changed"
    );
    Ok(f)
}
