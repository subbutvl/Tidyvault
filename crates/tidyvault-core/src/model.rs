//! Data types shared between the scanner and the UI (serialized as camelCase JSON).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What to scan and how.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanOptions {
    /// Drives or folders to scan, e.g. `D:\Ebooks`.
    pub roots: Vec<PathBuf>,
    /// Descend into subfolders.
    pub recursive: bool,
    /// Lowercase extensions without the dot (`["pdf", "epub"]`). Empty = all files.
    pub extensions: Vec<String>,
    /// Ignore files smaller than this many bytes. Zero-byte files are always ignored.
    pub min_size: u64,
    /// Include hidden/system files.
    pub include_hidden: bool,
    /// Hashing threads. Use 1-2 for a single spinning hard disk, more for SSDs.
    pub threads: usize,
    /// Also compare against files found by earlier scans (outside the current roots)
    /// that are remembered in the cache. This is what makes batch-by-batch scanning work.
    pub include_library: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            recursive: true,
            extensions: Vec::new(),
            min_size: 0,
            include_hidden: false,
            threads: 4,
            include_library: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Walking,
    Indexing,
    PartialHash,
    FullHash,
    Grouping,
    Done,
}

/// Periodic progress snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: Phase,
    /// Files matched by the filters so far (walking phase).
    pub files_found: u64,
    /// Items processed in the current phase.
    pub done: u64,
    /// Items in the current phase (0 while unknown).
    pub total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current_path: Option<String>,
}

/// One file on disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    /// Unix epoch milliseconds.
    pub modified: Option<i64>,
    /// Unix epoch milliseconds (creation time; not available on every filesystem).
    pub created: Option<i64>,
    /// True if this file was not under the scanned folders but came from an earlier scan.
    pub from_library: bool,
    /// Physical file identity (volume + file index / dev + inode). Paths that share an
    /// identity are hard links to the same data and take no extra space.
    pub file_id: Option<String>,
}

/// A set of files with byte-identical content.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub id: usize,
    /// BLAKE3 hash (hex) of the full content.
    pub hash: String,
    pub size: u64,
    pub files: Vec<FileEntry>,
    /// Bytes that would be freed by keeping one copy (hard links already count as one).
    pub wasted_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub groups: Vec<DuplicateGroup>,
    pub files_scanned: u64,
    pub bytes_scanned: u64,
    pub library_files_compared: u64,
    pub duplicate_files: u64,
    pub wasted_bytes: u64,
    pub files_hashed: u64,
    pub bytes_hashed: u64,
    pub cache_hits: u64,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    /// First few problems encountered (unreadable files etc.).
    pub errors: Vec<String>,
    pub error_count: u64,
}
