//! File operations on scan results: send to Recycle Bin, replace with a hard link, and undo.
//! Every successful change is recorded in the action history (see `history.rs`).

use crate::cache::Cache;
use crate::fileid::file_identity;
use crate::history::{ActionKind, HistoryItem, LogEntry};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Remove `path`, which the scan found to be a duplicate of `keep_path`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveRequest {
    pub path: String,
    pub keep_path: String,
    /// Size and modified time as seen by the scan; the file is skipped if either changed.
    pub size: u64,
    pub modified: Option<i64>,
    /// Modified time of the kept copy as seen by the scan; removal is refused if it changed,
    /// since the kept file might no longer hold the same content.
    #[serde(default)]
    pub keep_modified: Option<i64>,
    /// Size of the kept copy as seen by the scan. Only needed when it may differ from `size`
    /// (similar files); exact duplicates compare against `size`.
    #[serde(default)]
    pub keep_size: Option<u64>,
    /// `path` is a folder (a multi-file audiobook) to remove as a whole. Its size and
    /// modified time are those of all files directly in it; it must hold no folders.
    #[serde(default)]
    pub folder: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    pub path: String,
    pub ok: bool,
    pub error: Option<String>,
}

fn modified_ms(m: &std::fs::Metadata) -> Option<i64> {
    m.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

/// Safety checks done right before touching a file.
pub fn check_removable(req: &RemoveRequest) -> Result<(), String> {
    check_removable_inner(req, true)
}

/// Like [`check_removable`], but for a similar file (another format or quality): the kept
/// copy must still be there and unchanged, but it need not be the same size.
pub fn check_removable_similar(req: &RemoveRequest) -> Result<(), String> {
    if req.folder {
        return check_removable_folder(req);
    }
    check_removable_inner(req, false)
}

/// A folder of audiobook chapters: removed whole only if it holds exactly what the search saw
/// (same total size and latest change, no subfolders), and the copy being kept is unchanged.
fn check_removable_folder(req: &RemoveRequest) -> Result<(), String> {
    let (path, keep) = (Path::new(&req.path), Path::new(&req.keep_path));
    if path == keep || keep.starts_with(path) || path.starts_with(keep) {
        return Err("the folder to remove holds, or is inside, the copy to keep".into());
    }
    if crate::fileid::is_network_path(path) {
        return Err(
            "on a network drive, which has no Recycle Bin; remove it by hand if you are sure"
                .into(),
        );
    }
    let stats = crate::walk::folder_stats(path).ok_or("folder not found")?;
    if stats.has_subfolders {
        return Err("the folder now holds other folders; nothing was removed".into());
    }
    if stats.size != req.size || (req.modified.is_some() && stats.modified != req.modified) {
        return Err("folder changed since the search; search again first".into());
    }
    let (keep_size, keep_modified) = match std::fs::metadata(keep) {
        Ok(m) if m.is_dir() => {
            let s = crate::walk::folder_stats(keep).ok_or("the copy being kept can't be read")?;
            (s.size, s.modified)
        }
        Ok(m) if m.is_file() => (m.len(), modified_ms(&m)),
        _ => return Err("the copy being kept no longer exists; nothing was removed".into()),
    };
    if req.keep_size.is_some_and(|n| n != keep_size)
        || (req.keep_modified.is_some() && keep_modified != req.keep_modified)
    {
        return Err("the copy being kept has changed; nothing was removed".into());
    }
    Ok(())
}

fn check_removable_inner(req: &RemoveRequest, same_size: bool) -> Result<(), String> {
    if Path::new(&req.path) == Path::new(&req.keep_path) {
        return Err("the file to remove is the same as the file to keep".into());
    }
    if crate::fileid::is_network_path(Path::new(&req.path)) {
        return Err(
            "on a network drive, which has no Recycle Bin; remove it by hand if you are sure"
                .into(),
        );
    }
    let meta = std::fs::metadata(&req.path).map_err(|e| format!("file not found: {e}"))?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() != req.size || (req.modified.is_some() && modified_ms(&meta) != req.modified) {
        return Err("file changed since the scan; rescan first".into());
    }
    let keep = std::fs::metadata(&req.keep_path)
        .map_err(|_| "the copy being kept no longer exists; nothing was removed".to_string())?;
    let expected_keep = if same_size {
        Some(req.size)
    } else {
        req.keep_size
    };
    if !keep.is_file()
        || expected_keep.is_some_and(|n| keep.len() != n)
        || (req.keep_modified.is_some() && modified_ms(&keep) != req.keep_modified)
    {
        return Err("the copy being kept has changed; nothing was removed".into());
    }
    Ok(())
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Run `op` on every request and record each change in the history right away, so every
/// change that happened can be undone. The history must be writable before anything is touched.
fn run_batch(
    reqs: &[RemoveRequest],
    kind: ActionKind,
    cache: &mut Cache,
    check: fn(&RemoveRequest) -> Result<(), String>,
    mut op: impl FnMut(&RemoveRequest) -> Result<bool, String>,
) -> Vec<ActionOutcome> {
    let batch = now_ms();
    if let Err(e) = cache.check_writable() {
        let msg = format!("history is not writable, so nothing was changed: {e}");
        return reqs
            .iter()
            .map(|r| ActionOutcome {
                path: r.path.clone(),
                ok: false,
                error: Some(msg.clone()),
            })
            .collect();
    }
    let mut outcomes = Vec::with_capacity(reqs.len());
    for req in reqs {
        let mut r = check(req).and_then(|_| op(req));
        if let Ok(true) = r {
            let entry = LogEntry {
                kind,
                path: &req.path,
                other_path: Some(&req.keep_path),
                size: req.size,
            };
            if let Err(e) = cache.log_actions(batch, now_ms(), &[entry]) {
                r = Err(format!(
                    "done, but could not be saved to History (undo by hand): {e}"
                ));
            }
            let _ = cache.forget(std::slice::from_ref(&req.path));
        }
        outcomes.push(ActionOutcome {
            path: req.path.clone(),
            ok: r.is_ok(),
            error: r.err(),
        });
    }
    outcomes
}

/// True if both files have exactly the same bytes (stops at the first difference).
pub(crate) fn same_contents(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Send duplicates to the Recycle Bin (Trash on other platforms). Never deletes permanently.
pub fn recycle_duplicates(reqs: &[RemoveRequest], cache: &mut Cache) -> Vec<ActionOutcome> {
    run_batch(reqs, ActionKind::Recycle, cache, check_removable, |req| {
        trash::delete(&req.path)
            .map(|_| true)
            .map_err(|e| e.to_string())
    })
}

/// Send files that Similar files matched to the Recycle Bin, keeping `keep_path` (another
/// format or quality of the same work). Logged like any recycle, so it can be undone.
pub fn recycle_similar(reqs: &[RemoveRequest], cache: &mut Cache) -> Vec<ActionOutcome> {
    // Files inside folders that go, so the cache can forget them too.
    let inside: Vec<(String, Vec<String>)> = reqs
        .iter()
        .filter(|r| r.folder)
        .map(|r| {
            let files = crate::walk::folder_stats(Path::new(&r.path))
                .map(|s| {
                    s.files
                        .iter()
                        .map(|f| f.to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            (r.path.clone(), files)
        })
        .collect();
    let outcomes = run_batch(
        reqs,
        ActionKind::Recycle,
        cache,
        check_removable_similar,
        |req| {
            trash::delete(&req.path)
                .map(|_| true)
                .map_err(|e| e.to_string())
        },
    );
    for (dir, files) in inside {
        if outcomes.iter().any(|o| o.ok && o.path == dir) {
            let _ = cache.forget(&files);
        }
    }
    outcomes
}

/// Replace each duplicate with a hard link to its kept copy: every path keeps working, but
/// the data is stored once. Only possible when both paths are on the same NTFS volume.
pub fn hardlink_duplicates(reqs: &[RemoveRequest], cache: &mut Cache) -> Vec<ActionOutcome> {
    run_batch(reqs, ActionKind::Hardlink, cache, check_removable, |req| {
        let (path, keep) = (Path::new(&req.path), Path::new(&req.keep_path));
        let (Some(a), Some(b)) = (file_identity(path), file_identity(keep)) else {
            return Err("cannot read file identity".into());
        };
        if a == b {
            return Ok(false); // already the same data
        }
        if volume_of(&a) != volume_of(&b) {
            return Err(
                "on a different drive than the kept copy; hard links only work within one drive"
                    .into(),
            );
        }
        // The duplicate's own data goes away, so make sure it really is identical right now
        // (size and mtime alone can't catch an edit that kept both).
        match same_contents(path, keep) {
            Ok(true) => {}
            Ok(false) => return Err("contents no longer match the kept copy; rescan first".into()),
            Err(e) => return Err(format!("could not compare contents: {e}")),
        }
        replace_with_link(keep, path).map(|_| true)
    })
}

fn volume_of(id: &str) -> &str {
    id.split(':').next().unwrap_or(id)
}

/// A temporary name in the same folder as `path`, so a rename over `path` is atomic.
pub(crate) fn temp_sibling(path: &Path) -> Result<std::path::PathBuf, String> {
    let dir = path.parent().ok_or("file has no parent folder")?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    Ok(dir.join(format!(
        ".{name}.tidyvault-{}-{}.tmp",
        std::process::id(),
        now_ms()
    )))
}

/// Link `keep` to a temporary name next to `path`, then rename it over `path`. If anything
/// fails, `path` is left untouched.
fn replace_with_link(keep: &Path, path: &Path) -> Result<(), String> {
    let tmp = temp_sibling(path)?;
    std::fs::hard_link(keep, &tmp).map_err(|e| format!("could not create hard link: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "could not replace the file (is it read-only or open?): {e}"
        ));
    }
    Ok(())
}

/// Give `path` its own copy of the data again (reverses a hard-link merge).
fn unlink_copy(path: &Path) -> Result<(), String> {
    let tmp = temp_sibling(path)?;
    if let Err(e) = std::fs::copy(path, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "could not copy the data back (is the disk full?): {e}"
        ));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not replace the link: {e}"));
    }
    Ok(())
}

/// Canonical form of an existing folder (long names, real case), falling back to the input.
#[allow(dead_code)] // unused on platforms without automatic restore
fn resolve_dir(dir: &Path) -> std::path::PathBuf {
    let p = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if cfg!(windows) {
        std::path::PathBuf::from(p.to_string_lossy().to_lowercase())
    } else {
        p
    }
}

#[allow(dead_code)]
fn name_key(name: &std::ffi::OsStr) -> String {
    let n = name.to_string_lossy();
    if cfg!(windows) {
        n.to_lowercase()
    } else {
        n.into_owned()
    }
}

fn undo_item(item: &HistoryItem) -> Result<(), String> {
    let path = Path::new(&item.path);
    match item.kind {
        ActionKind::Hardlink => {
            let other = item
                .other_path
                .as_deref()
                .ok_or("history entry has no kept copy")?;
            match (file_identity(path), file_identity(Path::new(other))) {
                (Some(a), Some(b)) if a == b => unlink_copy(path),
                (Some(_), Some(_)) => Ok(()), // already separate copies
                _ => Err("the file or its kept copy no longer exists".into()),
            }
        }
        ActionKind::Recycle => {
            if path.exists() {
                return Err("a file already exists at the original location".into());
            }
            restore_from_trash(path, item.ts)
        }
        ActionKind::Move => {
            let moved_to = Path::new(
                item.other_path
                    .as_deref()
                    .ok_or("history entry has no new location")?,
            );
            let meta = std::fs::metadata(moved_to)
                .map_err(|_| format!("the file is no longer at {}", moved_to.display()))?;
            if !meta.is_file() || meta.len() != item.size {
                return Err(format!(
                    "the file at {} has changed since it was moved",
                    moved_to.display()
                ));
            }
            if path.symlink_metadata().is_ok() {
                return Err("a file already exists at the original location".into());
            }
            crate::organize::move_file(moved_to, path).map(|_| ())
        }
    }
}

#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
fn restore_from_trash(path: &Path, recycled_at_ms: i64) -> Result<(), String> {
    let items = trash::os_limited::list().map_err(|e| e.to_string())?;
    // Compare by resolved folder + name: the logged path may use another spelling of the same
    // folder (8.3 short names like RUNNER~1, letter case on Windows) than the Recycle Bin keeps.
    let want_dir = path.parent().map(resolve_dir);
    let want_name = path.file_name().map(name_key);
    let matches: Vec<trash::TrashItem> = items
        .into_iter()
        .filter(|i| {
            Some(name_key(&i.name)) == want_name
                && Some(resolve_dir(&i.original_parent)) == want_dir
        })
        .collect();
    // The same path may have been recycled more than once. Take the entry deleted closest to
    // when this history item was logged (logged right after the delete).
    let logged_s = recycled_at_ms / 1000;
    let item = matches
        .into_iter()
        .min_by_key(|i| (i.time_deleted - logged_s).abs())
        .ok_or("not found in the Recycle Bin (it may have been emptied)")?;
    trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
}

#[cfg(not(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
fn restore_from_trash(_path: &Path, _recycled_at_ms: i64) -> Result<(), String> {
    Err(
        "restore it from the Trash by hand (automatic restore is not supported on this system)"
            .into(),
    )
}

/// Undo every not-yet-undone change in a batch. Items that cannot be undone are reported.
pub fn undo_batch(cache: &mut Cache, batch_id: i64) -> Result<Vec<ActionOutcome>, String> {
    let items = cache.batch_items(batch_id).map_err(|e| e.to_string())?;
    let mut outcomes = Vec::new();
    let mut done = Vec::new();
    for item in items.iter().filter(|i| !i.undone) {
        let r = undo_item(item);
        if r.is_ok() {
            done.push(item.id);
        }
        outcomes.push(ActionOutcome {
            path: item.path.clone(),
            ok: r.is_ok(),
            error: r.err(),
        });
    }
    cache.mark_undone(&done).map_err(|e| e.to_string())?;
    let moved_back: Vec<&HistoryItem> = items
        .iter()
        .filter(|i| i.kind == ActionKind::Move && done.contains(&i.id))
        .collect();
    if !moved_back.is_empty() {
        // The batch id is the time the batch started, before any folder was made for it.
        let dirs = moved_back
            .iter()
            .filter_map(|i| i.other_path.as_deref())
            .filter_map(|p| Path::new(p).parent());
        remove_dirs_made_since(dirs, batch_id);
    }
    Ok(outcomes)
}

/// After moves are undone, remove the folders they left empty, walking up from each one,
/// but only folders created at or after `since_ms` (that is, made by the moves themselves).
/// A folder that existed before, or whose creation time the system can't tell, is kept.
fn remove_dirs_made_since<'a>(dirs: impl Iterator<Item = &'a Path>, since_ms: i64) {
    // File systems stamp folders with a coarse clock (one tick is about 16 ms on Windows),
    // so a folder made right at the start can look a few milliseconds older than the batch.
    let since = since_ms - 50;
    let mut dirs: Vec<&Path> = dirs.collect();
    dirs.sort();
    dirs.dedup();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        let mut d = dir;
        loop {
            let made_by_us = std::fs::metadata(d)
                .and_then(|m| m.created())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .is_some_and(|t| t.as_millis() as i64 >= since);
            // remove_dir only removes an empty folder, so no file is ever deleted here.
            if !made_by_us || std::fs::remove_dir(d).is_err() {
                break;
            }
            match d.parent() {
                Some(p) => d = p,
                None => break,
            }
        }
    }
}
