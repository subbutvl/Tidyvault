//! Physical file identity, used to recognise hard links (two paths, one copy of the data),
//! plus the network-drive check and the no-overwrite move used by Organize.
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

/// Move or rename `from` to `to` on the same drive, never replacing an existing file.
/// Fails with an error for which [`is_cross_device`] is true when the drives differ.
#[cfg(windows)]
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| -> Vec<u16> {
        long_path(p)
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (a, b) = (wide(from), wide(to));
    // Flags 0: no MOVEFILE_REPLACE_EXISTING (fail if `to` exists), no MOVEFILE_COPY_ALLOWED
    // (fail across drives, so the caller can copy and verify instead).
    let ok =
        unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(a.as_ptr(), b.as_ptr(), 0) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Paths of 240+ characters need the `\\?\` prefix for raw Windows API calls.
#[cfg(windows)]
fn long_path(p: &Path) -> std::path::PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if s.len() < 240 || s.starts_with(r"\\?\") {
        p.to_path_buf()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}").into()
    } else {
        format!(r"\\?\{s}").into()
    }
}

#[cfg(windows)]
pub fn is_cross_device(e: &std::io::Error) -> bool {
    const ERROR_NOT_SAME_DEVICE: i32 = 17;
    e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE)
}

#[cfg(not(windows))]
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.symlink_metadata().is_ok() {
        // A case-only rename on a case-insensitive disk finds "itself" at `to`.
        let same = matches!((file_identity(from), file_identity(to)), (Some(a), Some(b)) if a == b);
        if !same {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "a file with that name already exists",
            ));
        }
    }
    std::fs::rename(from, to)
}

#[cfg(not(windows))]
pub fn is_cross_device(e: &std::io::Error) -> bool {
    const EXDEV: i32 = 18;
    e.raw_os_error() == Some(EXDEV)
}
