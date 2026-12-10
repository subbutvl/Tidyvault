//! Physical file identity, used to recognise hard links (two paths, one copy of the data).
//! Platform-specific code lives here and nowhere else in the core crate.

use std::path::Path;

/// Returns a string identifying the underlying file data, or `None` if unavailable.
#[cfg(windows)]
pub fn file_identity(path: &Path) -> Option<String> {
    let handle = winapi_util::Handle::from_path_any(path).ok()?;
    let info = winapi_util::file::information(&handle).ok()?;
    Some(format!(
        "{:x}:{:x}",
        info.volume_serial_number(),
        info.file_index()
    ))
}

#[cfg(unix)]
pub fn file_identity(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    Some(format!("{:x}:{:x}", m.dev(), m.ino()))
}

#[cfg(not(any(windows, unix)))]
pub fn file_identity(_path: &Path) -> Option<String> {
    None
}

/// True for files on a network share. Windows has no Recycle Bin for network locations and
/// would delete such files permanently, so Tidyvault refuses to "recycle" them.
#[cfg(windows)]
pub fn is_network_path(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let letter = match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return true,
        Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l,
        _ => return false,
    };
    let root: Vec<u16> = std::ffi::OsStr::new(&format!("{}:\\", letter as char))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    const DRIVE_REMOTE: u32 = 4;
    unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
pub fn is_network_path(_path: &Path) -> bool {
    false
}
