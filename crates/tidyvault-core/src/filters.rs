//! File-type presets and the rules for which files/folders a scan looks at.

use serde::Serialize;
use std::fs::Metadata;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionGroup {
    pub id: &'static str,
    pub label: &'static str,
    pub extensions: &'static [&'static str],
}

/// Built-in type groups shown as checkboxes in the UI.
pub const EXTENSION_GROUPS: &[ExtensionGroup] = &[
    ExtensionGroup {
        id: "ebooks",
        label: "Ebooks",
        extensions: &[
            "pdf", "epub", "mobi", "azw", "azw3", "djvu", "fb2", "lit", "chm",
        ],
    },
    ExtensionGroup {
        id: "comics",
        label: "Comics",
        extensions: &["cbz", "cbr", "cb7", "cbt"],
    },
    ExtensionGroup {
        id: "audio",
        label: "Audio & audiobooks",
        extensions: &[
            "mp3", "m4a", "m4b", "aac", "flac", "ogg", "opus", "wav", "wma", "aax",
        ],
    },
    ExtensionGroup {
        id: "video",
        label: "Movies & video",
        extensions: &[
            "mkv", "mp4", "avi", "mov", "wmv", "m4v", "mpg", "mpeg", "webm", "ts", "m2ts", "vob",
        ],
    },
    ExtensionGroup {
        id: "images",
        label: "Images",
        extensions: &[
            "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic",
        ],
    },
    ExtensionGroup {
        id: "archives",
        label: "Archives",
        extensions: &["zip", "rar", "7z", "tar", "gz"],
    },
];

/// Normalize user-entered extensions: lowercase, no leading dot, no blanks, deduplicated.
pub fn normalize_extensions(exts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = exts
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn extension_matches(path: &Path, allowed: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_ascii_lowercase();
            allowed.contains(&ext)
        }
        None => false,
    }
}

/// Folders that are never worth scanning (and that we must never touch).
pub fn is_skipped_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "$recycle.bin" | "system volume information" | "$windows.~bt" | "$windows.~ws" | ".trash"
    ) || lower.starts_with(".trash-")
}

/// Hidden (or, on Windows, hidden/system) file or folder.
pub fn is_hidden(path: &Path, meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        let _ = path;
        meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        path.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with('.'))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_extensions() {
        let v = normalize_extensions(&[".PDF".into(), " epub ".into(), "".into(), "pdf".into()]);
        assert_eq!(v, vec!["epub", "pdf"]);
    }

    #[test]
    fn matches_case_insensitively() {
        let allowed = vec!["pdf".to_string()];
        assert!(extension_matches(Path::new("a/B.PdF"), &allowed));
        assert!(!extension_matches(Path::new("a/b.epub"), &allowed));
        assert!(!extension_matches(Path::new("a/noext"), &allowed));
        assert!(extension_matches(Path::new("a/noext"), &[]));
    }

    #[test]
    fn skips_system_dirs() {
        assert!(is_skipped_dir_name("$RECYCLE.BIN"));
        assert!(is_skipped_dir_name("System Volume Information"));
        assert!(!is_skipped_dir_name("Movies"));
    }
}
