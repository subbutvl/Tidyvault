//! File operations on scan results. Phase 1 only sends files to the Recycle Bin;
//! hard-link merge and move/organize will be added here as separate actions.

use crate::cache::Cache;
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
    if !keep.is_file()
        || keep.len() != req.size
        || (req.keep_modified.is_some() && modified_ms(&keep) != req.keep_modified)
    {
        return Err("the copy being kept has changed; nothing was removed".into());
    }
    Ok(())
}

/// Send duplicates to the Recycle Bin (Trash on other platforms). Never deletes permanently.
pub fn recycle_duplicates(reqs: &[RemoveRequest], cache: Option<&mut Cache>) -> Vec<ActionOutcome> {
    let mut outcomes = Vec::with_capacity(reqs.len());
    let mut removed = Vec::new();
    for req in reqs {
        let r =
            check_removable(req).and_then(|_| trash::delete(&req.path).map_err(|e| e.to_string()));
        if r.is_ok() {
            removed.push(req.path.clone());
        }
        outcomes.push(ActionOutcome {
            path: req.path.clone(),
            ok: r.is_ok(),
            error: r.err(),
        });
    }
    if let Some(c) = cache {
        let _ = c.forget(&removed);
    }
    outcomes
}
