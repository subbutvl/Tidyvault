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

/// What a folder holds: used to treat a folder of audiobook chapters as one copy. Disc
/// subfolders (`CD1`, `Disc 2`) count as part of the folder, so a book split over discs is
/// one copy too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStats {
    /// Bytes of every file in the folder and its disc subfolders (covers and notes included).
    pub size: u64,
    /// Latest modified time of those files.
    pub modified: Option<i64>,
    pub files: Vec<std::path::PathBuf>,
    /// How many disc subfolders it has.
    pub discs: u32,
    /// It holds other folders too (or a disc holds folders); such a folder is never removed
    /// as a whole.
    pub has_subfolders: bool,
}

/// Read what `dir` holds, with its disc subfolders. `None` if it can't be read or isn't a
/// folder.
pub fn folder_stats(dir: &Path) -> Option<FolderStats> {
    let mut out = FolderStats {
        size: 0,
        modified: None,
        files: Vec::new(),
        discs: 0,
        has_subfolders: false,
    };
    read_level(dir, true, &mut out)?;
    out.files.sort();
    Some(out)
}

fn read_level(dir: &Path, top: bool, out: &mut FolderStats) -> Option<()> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        if meta.is_dir() {
            let disc = top && entry.file_name().to_str().is_some_and(is_disc_name);
            if disc {
                out.discs += 1;
                read_level(&entry.path(), false, out)?;
            } else {
                out.has_subfolders = true;
            }
        } else {
            out.size += meta.len();
            out.modified = out.modified.max(to_ms(meta.modified()));
            out.files.push(entry.path());
        }
    }
    Some(())
}

/// A folder name for one disc of a book: `CD1`, `CD 02`, `Disc 1`, `Disk-3`,
/// `Dune (Disc 2 of 4)`, `Dune CD1`. A word `cd`, `disc` or `disk` followed by a number.
pub fn is_disc_name(name: &str) -> bool {
    // Words, with letters and digits apart: "CD01" -> ["cd", "01"].
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in name.chars().flat_map(|c| c.to_lowercase()) {
        let same_kind = cur
            .chars()
            .last()
            .is_none_or(|l| l.is_ascii_digit() == c.is_ascii_digit());
        if (!c.is_alphanumeric() || !same_kind) && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        if c.is_alphanumeric() {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words.windows(2).any(|w| {
        matches!(w[0].as_str(), "cd" | "disc" | "disk")
            && w[1].len() <= 3
            && w[1].chars().all(|c| c.is_ascii_digit())
    })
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

/// A title with its disc marker cut off: `Dune (Disc 2)` -> `Dune`, `Dune - CD1` -> `Dune`.
/// Albums of a book split over discs often name the disc; the book is the same.
pub fn strip_disc(title: &str) -> &str {
    let lower = title.to_ascii_lowercase();
    let b = lower.as_bytes();
    for (i, _) in lower.char_indices() {
        if i > 0 && b[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &lower[i..];
        let Some(after) = ["disc", "disk", "cd"]
            .iter()
            .find_map(|w| rest.strip_prefix(w))
        else {
            continue;
        };
        let after = after.trim_start_matches([' ', '_', '-', '.', '#']);
        let digits = after.bytes().take_while(|c| c.is_ascii_digit()).count();
        // Only a marker at the end: `Dune (Disc 2 of 4)`, never `The Disc 2 Sessions`.
        let tail = after[digits..].trim_start();
        let tail = tail
            .strip_prefix("of")
            .map(|t| {
                t.trim_start()
                    .trim_start_matches(|c: char| c.is_ascii_digit())
            })
            .unwrap_or(tail);
        let ends = tail.trim_matches([' ', ')', ']', '}', '.']).is_empty();
        if (1..=3).contains(&digits) && ends {
            let head = title[..i].trim_end_matches([' ', '_', '-', '.', ',', ':', '(', '[', '{']);
            if !head.is_empty() {
                return head;
            }
        }
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_names() {
        for n in [
            "CD1",
            "cd 02",
            "Disc 1",
            "Disk-3",
            "Dune (Disc 2 of 4)",
            "Dune CD1",
            "DISC_10",
        ] {
            assert!(is_disc_name(n), "{n}");
        }
        for n in [
            "Chapter 1",
            "Discworld 1",
            "ABCD1",
            "CD",
            "Disc",
            "Extras",
            "cd1234",
        ] {
            assert!(!is_disc_name(n), "{n}");
        }
    }

    #[test]
    fn disc_markers_come_off_titles() {
        assert_eq!(strip_disc("Dune (Disc 2)"), "Dune");
        assert_eq!(strip_disc("Dune - CD1"), "Dune");
        assert_eq!(strip_disc("Dune, Disc 3 of 4"), "Dune");
        assert_eq!(strip_disc("Dune [CD 02]"), "Dune");
        assert_eq!(strip_disc("Dune"), "Dune");
        assert_eq!(strip_disc("Discworld"), "Discworld");
        assert_eq!(strip_disc("ABCD1 Story"), "ABCD1 Story");
        assert_eq!(strip_disc("CD1"), "CD1");
        assert_eq!(strip_disc("The Disc 2 Sessions"), "The Disc 2 Sessions");
        assert_eq!(strip_disc("Dune Disc 2 of 4"), "Dune");
    }

    #[test]
    fn disc_folders_count_with_their_book() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for (p, n) in [("CD1/01.mp3", 10), ("CD2/01.mp3", 20), ("cover.jpg", 3)] {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, vec![0u8; n]).unwrap();
        }
        let s = folder_stats(d).unwrap();
        assert_eq!((s.size, s.files.len(), s.discs), (33, 3, 2));
        assert!(!s.has_subfolders);
        // A folder inside a disc, or any other folder, makes it a folder of folders.
        std::fs::create_dir(d.join("CD1/extra")).unwrap();
        assert!(folder_stats(d).unwrap().has_subfolders);
        std::fs::remove_dir(d.join("CD1/extra")).unwrap();
        std::fs::create_dir(d.join("Extras")).unwrap();
        assert!(folder_stats(d).unwrap().has_subfolders);
    }
}
