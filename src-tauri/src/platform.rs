//! OS integration (Explorer / Finder, default apps). Keep everything OS-specific here so
//! a macOS build later only needs changes in this file.

use std::path::Path;

/// Open Explorer with the file selected (Finder on macOS, file manager on Linux).
pub fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string())
}

/// Open a file with its default application.
pub fn open_with_default_app(path: &Path) -> Result<(), String> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}
