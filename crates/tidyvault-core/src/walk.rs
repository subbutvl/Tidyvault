//! Walking folders for the features that look at files by name (Organize, Similar files).
//! The duplicate scan has its own walker in `scan.rs`, which also feeds the cache.

use crate::filters::{extension_matches, is_hidden, is_skipped_dir_name, normalize_extensions};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

pub struct Found {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<i64>,
}

pub struct WalkOptions<'a> {
    pub roots: &'a [PathBuf],
    pub recursive: bool,
    /// Lowercase extensions without the dot. Empty = all files.
    pub extensions: &'a [String],
    pub include_hidden: bool,
}

/// Key used to compare paths: Windows paths are case-insensitive.
pub fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

/// What a folder holds directly: used to treat a folder of audiobook chapters as one copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStats {
    /// Bytes of every file directly in the folder (covers and notes included).
    pub size: u64,
    /// Latest modified time of those files.
    pub modified: Option<i64>,
    pub files: Vec<std::path::PathBuf>,
    /// It holds folders too; such a folder is never removed as a whole.
    pub has_subfolders: bool,
}

/// Read what `dir` holds directly. `None` if it can't be read or isn't a folder.
pub fn folder_stats(dir: &Path) -> Option<FolderStats> {
    let mut out = FolderStats {
        size: 0,
        modified: None,
        files: Vec::new(),
        has_subfolders: false,
    };
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        if meta.is_dir() {
            out.has_subfolders = true;
        } else {
            out.size += meta.len();
            out.modified = out.modified.max(to_ms(meta.modified()));
            out.files.push(entry.path());
        }
    }
    out.files.sort();
    Some(out)
}

pub fn to_ms(t: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    let t = t.ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    })
}

/// Every matching file under the roots, each once, sorted by path. Returns `true` as the
/// second value if `cancel` stopped the walk early. `on_file` is called for each file found
/// (for progress), `on_error` for each problem.
pub fn walk_files(
    opts: &WalkOptions,
    cancel: &AtomicBool,
    mut on_file: impl FnMut(&Path),
    mut on_error: impl FnMut(String),
) -> (Vec<Found>, bool) {
    let exts = normalize_extensions(opts.extensions);
    let mut files: Vec<Found> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for root in opts.roots {
        let walker = walkdir::WalkDir::new(root)
            .follow_links(false)
            .max_depth(if opts.recursive { usize::MAX } else { 1 })
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 || !e.file_type().is_dir() {
                    return true;
                }
                if e.file_name()
                    .to_str()
                    .map(is_skipped_dir_name)
                    .unwrap_or(false)
                {
                    return false;
                }
                opts.include_hidden
                    || !e
                        .metadata()
                        .map(|m| is_hidden(e.path(), &m))
                        .unwrap_or(false)
            });
        for entry in walker {
            if cancel.load(Ordering::Relaxed) {
                files.sort_by_key(|f| path_key(&f.path));
                return (files, true);
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    on_error(format!("Cannot read: {e}"));
                    continue;
                }
            };
            if !entry.file_type().is_file() || !extension_matches(entry.path(), &exts) {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if name.contains(".tidyvault-") && name.ends_with(".tmp") {
                continue; // our own temporary file
            }
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    on_error(format!("Cannot read {}: {e}", entry.path().display()));
                    continue;
                }
            };
            if !opts.include_hidden && is_hidden(entry.path(), &meta) {
                continue;
            }
            if entry.path().to_str().is_none() {
                on_error(format!(
                    "Skipped (invalid characters in name): {}",
                    entry.path().display()
                ));
                continue;
            }
            if !seen.insert(path_key(entry.path())) {
                continue;
            }
            on_file(entry.path());
            files.push(Found {
                path: entry.into_path(),
                size: meta.len(),
                modified: to_ms(meta.modified()),
            });
        }
    }
    files.sort_by_key(|f| path_key(&f.path));
    (files, false)
}
