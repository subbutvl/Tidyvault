mod platform;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{Emitter, Manager, State};
use tidyvault_core::actions::{
    hardlink_duplicates, recycle_duplicates, recycle_similar, undo_batch as undo_batch_core,
    ActionOutcome, RemoveRequest,
};
use tidyvault_core::cache::CacheStats;
use tidyvault_core::filters::{ExtensionGroup, EXTENSION_GROUPS};
use tidyvault_core::history::HistoryBatch;
use tidyvault_core::organize::{
    apply_moves, plan_organize_cached, MoveRequest, OrganizeOptions, OrganizePlan,
};
use tidyvault_core::similar::{find_similar_cached, SimilarOptions, SimilarResult};
use tidyvault_core::{run_scan, Cache, ScanOptions, ScanResult};

struct AppState {
    db_path: PathBuf,
    cancel: Arc<AtomicBool>,
    scanning: Arc<AtomicBool>,
}

impl AppState {
    fn open_cache(&self) -> Result<Cache, String> {
        Cache::open(&self.db_path).map_err(|e| format!("Cannot open cache: {e}"))
    }
}

/// Clears the "scanning" flag even if the scan panics.
struct ScanGuard(Arc<AtomicBool>);
impl Drop for ScanGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
fn extension_groups() -> Vec<ExtensionGroup> {
    EXTENSION_GROUPS.to_vec()
}

#[tauri::command]
async fn start_scan(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    options: ScanOptions,
) -> Result<ScanResult, String> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("A scan is already running".into());
    }
    let guard = ScanGuard(state.scanning.clone());
    state.cancel.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        run_scan(&options, &mut cache, &cancel, |p| {
            let _ = app.emit("scan-progress", p);
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Scan stopped unexpectedly: {e}"))?
}

#[tauri::command]
async fn plan_organize(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    options: OrganizeOptions,
) -> Result<OrganizePlan, String> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("A scan is already running".into());
    }
    let guard = ScanGuard(state.scanning.clone());
    state.cancel.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();
    // Without the cache the preview still works, only slower.
    let mut cache = state.open_cache().ok();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        plan_organize_cached(&options, cache.as_mut(), &cancel, |p| {
            let _ = app.emit("organize-progress", p);
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Preview stopped unexpectedly: {e}"))?
}

#[tauri::command]
async fn find_similar(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    options: SimilarOptions,
) -> Result<SimilarResult, String> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("A scan is already running".into());
    }
    let guard = ScanGuard(state.scanning.clone());
    state.cancel.store(false, Ordering::SeqCst);
    let cancel = state.cancel.clone();
    let mut cache = state.open_cache().ok();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        find_similar_cached(&options, cache.as_mut(), &cancel, |p| {
            let _ = app.emit("similar-progress", p);
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Search stopped unexpectedly: {e}"))?
}

#[tauri::command]
async fn recycle_similar_files(
    state: State<'_, AppState>,
    requests: Vec<RemoveRequest>,
) -> Result<Vec<ActionOutcome>, String> {
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || recycle_similar(&requests, &mut cache))
        .await
        .map_err(|e| e.to_string())
}

/// Remember that these files are not copies of each other, so the set stays hidden.
#[tauri::command]
fn dismiss_similar(state: State<'_, AppState>, paths: Vec<String>) -> Result<(), String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    state
        .open_cache()?
        .dismiss_set(&paths, now)
        .map_err(|e| e.to_string())
}

/// Show every set marked "not a match" again in later searches.
#[tauri::command]
fn clear_dismissed(state: State<'_, AppState>) -> Result<usize, String> {
    state
        .open_cache()?
        .clear_dismissed()
        .map_err(|e| e.to_string())
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ApplyProgress {
    done: usize,
    total: usize,
    current_path: String,
}

#[tauri::command]
async fn apply_organize(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    requests: Vec<MoveRequest>,
    remove_empty_in: Vec<PathBuf>,
) -> Result<Vec<ActionOutcome>, String> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("Wait for the scan to finish first".into());
    }
    let guard = ScanGuard(state.scanning.clone());
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        apply_moves(
            &requests,
            &remove_empty_in,
            &mut cache,
            |done, total, path| {
                let _ = app.emit(
                    "organize-apply-progress",
                    ApplyProgress {
                        done,
                        total,
                        current_path: path.to_string(),
                    },
                );
            },
        )
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn cancel_scan(state: State<'_, AppState>) {
    state.cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
async fn recycle_files(
    state: State<'_, AppState>,
    requests: Vec<RemoveRequest>,
) -> Result<Vec<ActionOutcome>, String> {
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || recycle_duplicates(&requests, &mut cache))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn link_files(
    state: State<'_, AppState>,
    requests: Vec<RemoveRequest>,
) -> Result<Vec<ActionOutcome>, String> {
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || hardlink_duplicates(&requests, &mut cache))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_history(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<HistoryBatch>, String> {
    state
        .open_cache()?
        .history(limit.unwrap_or(50))
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn undo_batch(
    state: State<'_, AppState>,
    batch_id: i64,
) -> Result<Vec<ActionOutcome>, String> {
    let mut cache = state.open_cache()?;
    tauri::async_runtime::spawn_blocking(move || undo_batch_core(&mut cache, batch_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn reveal_in_explorer(path: String) -> Result<(), String> {
    platform::reveal_in_file_manager(Path::new(&path))
}

#[tauri::command]
fn open_file(path: String) -> Result<(), String> {
    platform::open_with_default_app(Path::new(&path))
}

#[tauri::command]
fn cache_stats(state: State<'_, AppState>) -> Result<CacheStats, String> {
    state.open_cache()?.stats().map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_cache(state: State<'_, AppState>) -> Result<(), String> {
    if state.scanning.load(Ordering::SeqCst) {
        return Err("Wait for the scan to finish first".into());
    }
    state.open_cache()?.clear().map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            app.manage(AppState {
                db_path: dir.join("tidyvault-cache.sqlite"),
                cancel: Arc::new(AtomicBool::new(false)),
                scanning: Arc::new(AtomicBool::new(false)),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            extension_groups,
            start_scan,
            cancel_scan,
            plan_organize,
            apply_organize,
            find_similar,
            recycle_similar_files,
            dismiss_similar,
            clear_dismissed,
            recycle_files,
            link_files,
            list_history,
            undo_batch,
            reveal_in_explorer,
            open_file,
            cache_stats,
            clear_cache
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tidyvault");
}
