//! The scan pipeline:
//!
//! 1. **Walk** the chosen folders, applying type/size/hidden filters.
//! 2. **Index** what was found in the cache, and pull in same-size files remembered from
//!    earlier batches (if `include_library`).
//! 3. **Group by size**. A file with a unique size cannot have a duplicate.
//! 4. **Partial hash** (first + last 64 KiB) of the remaining files.
//! 5. **Full hash** only for files whose size and partial hash both collide.
//! 6. **Group** by full hash, and fold hard links together so they are not reported as waste.
//!
//! Every hash is cached by path + size + mtime, so re-scans only read changed files.

use crate::cache::{Cache, CachedFile};
use crate::fileid::file_identity;
use crate::filters::{extension_matches, is_hidden, is_skipped_dir_name, normalize_extensions};
use crate::hash::{full_hash, partial_hash, HashError};
use crate::model::*;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("no folders selected")]
    NoRoots,
    #[error("folder not found: {0}")]
    RootMissing(String),
    #[error("cache database error: {0}")]
    Cache(#[from] rusqlite::Error),
    #[error("could not start worker threads: {0}")]
    ThreadPool(String),
}

const MAX_ERRORS_KEPT: usize = 50;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

fn to_ms(t: std::io::Result<SystemTime>) -> Option<i64> {
    let t = t.ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    })
}

fn now_ms() -> i64 {
    to_ms(Ok(SystemTime::now())).unwrap_or(0)
}

/// Shared counters read by the progress ticker.
struct Counters {
    phase: AtomicU8,
    files_found: AtomicU64,
    done: AtomicU64,
    total: AtomicU64,
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    current: Mutex<Option<String>>,
}

const PHASES: [Phase; 6] = [
    Phase::Walking,
    Phase::Indexing,
    Phase::PartialHash,
    Phase::FullHash,
    Phase::Grouping,
    Phase::Done,
];

impl Counters {
    fn new() -> Self {
        Self {
            phase: AtomicU8::new(0),
            files_found: AtomicU64::new(0),
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            current: Mutex::new(None),
        }
    }

    fn start_phase(&self, phase: Phase, total: u64, bytes_total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.bytes_done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        self.bytes_total.store(bytes_total, Ordering::Relaxed);
        self.phase.store(
            PHASES.iter().position(|p| *p == phase).unwrap() as u8,
            Ordering::Relaxed,
        );
    }

    fn set_current(&self, p: &str) {
        if let Ok(mut c) = self.current.try_lock() {
            *c = Some(p.to_string());
        }
    }

    fn snapshot(&self) -> Progress {
        Progress {
            phase: PHASES[self.phase.load(Ordering::Relaxed) as usize],
            files_found: self.files_found.load(Ordering::Relaxed),
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            bytes_total: self.bytes_total.load(Ordering::Relaxed),
            current_path: self.current.lock().ok().and_then(|c| c.clone()),
        }
    }
}

struct Errors {
    kept: Vec<String>,
    count: u64,
}

impl Errors {
    fn push(&mut self, msg: String) {
        self.count += 1;
        if self.kept.len() < MAX_ERRORS_KEPT {
            self.kept.push(msg);
        }
    }
}

/// Run a full scan. Blocks until finished or cancelled; `on_progress` is called
/// periodically from a helper thread.
pub fn run_scan<F>(
    opts: &ScanOptions,
    cache: &mut Cache,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<ScanResult, ScanError>
where
    F: Fn(&Progress) + Sync,
{
    if opts.roots.is_empty() {
        return Err(ScanError::NoRoots);
    }
    for r in &opts.roots {
        if !r.is_dir() {
            return Err(ScanError::RootMissing(r.display().to_string()));
        }
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.threads.clamp(1, 64))
        .build()
        .map_err(|e| ScanError::ThreadPool(e.to_string()))?;

    let counters = Counters::new();
    let finished = AtomicBool::new(false);

    std::thread::scope(|s| {
        s.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                on_progress(&counters.snapshot());
                std::thread::sleep(PROGRESS_INTERVAL);
            }
        });
        let result = scan_inner(opts, cache, cancel, &counters, &pool);
        finished.store(true, Ordering::Relaxed);
        if result.is_ok() {
            counters.start_phase(Phase::Done, 0, 0);
            on_progress(&counters.snapshot());
        }
        result
    })
}

fn scan_inner(
    opts: &ScanOptions,
    cache: &mut Cache,
    cancel: &AtomicBool,
    counters: &Counters,
    pool: &rayon::ThreadPool,
) -> Result<ScanResult, ScanError> {
    let started = Instant::now();
    let exts = normalize_extensions(&opts.extensions);
    let mut errors = Errors {
        kept: Vec::new(),
        count: 0,
    };
    let mut result = ScanResult::default();
    let cancelled = || cancel.load(Ordering::Relaxed);

    // ---- 1. Walk ---------------------------------------------------------------------
    counters.start_phase(Phase::Walking, 0, 0);
    let mut files: Vec<FileEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // Parallel to `files`: found in a hidden location (only possible with include_hidden).
    let mut hidden_flags: Vec<bool> = Vec::new();
    // Folders below a root that are hidden or inside a hidden folder.
    let mut hidden_dirs: HashSet<std::path::PathBuf> = HashSet::new();
    'roots: for root in &opts.roots {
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
                if !opts.include_hidden {
                    if let Ok(m) = e.metadata() {
                        if is_hidden(e.path(), &m) {
                            return false;
                        }
                    }
                }
                true
            });
        for entry in walker {
            if cancelled() {
                break 'roots;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    errors.push(format!("Cannot read: {e}"));
                    continue;
                }
            };
            let in_hidden_dir = entry.depth() > 1
                && entry
                    .path()
                    .parent()
                    .map(|p| hidden_dirs.contains(p))
                    .unwrap_or(false);
            if entry.file_type().is_dir() {
                // Pruned already unless include_hidden; then remember it for the cache.
                if entry.depth() > 0
                    && opts.include_hidden
                    && (in_hidden_dir
                        || entry
                            .metadata()
                            .map(|m| is_hidden(entry.path(), &m))
                            .unwrap_or(false))
                {
                    hidden_dirs.insert(entry.path().to_path_buf());
                }
                continue;
            }
            if !entry.file_type().is_file() || !extension_matches(entry.path(), &exts) {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    errors.push(format!("Cannot read {}: {e}", entry.path().display()));
                    continue;
                }
            };
            let file_hidden = is_hidden(entry.path(), &meta);
            if !opts.include_hidden && file_hidden {
                continue;
            }
            let size = meta.len();
            if size == 0 || size < opts.min_size {
                continue;
            }
            let Some(path) = entry.path().to_str().map(str::to_owned) else {
                errors.push(format!(
                    "Skipped (invalid characters in name): {}",
                    entry.path().display()
                ));
                continue;
            };
            if !seen.insert(path.clone()) {
                continue; // overlapping roots
            }
            result.bytes_scanned += size;
            counters.files_found.fetch_add(1, Ordering::Relaxed);
            if files.len().is_multiple_of(256) {
                counters.set_current(&path);
            }
            hidden_flags.push(file_hidden || in_hidden_dir);
            files.push(FileEntry {
                path,
                size,
                modified: to_ms(meta.modified()),
                created: to_ms(meta.created()),
                from_library: false,
                file_id: None,
            });
        }
    }
    result.files_scanned = files.len() as u64;

    // ---- 2. Index in cache + pull in library files -------------------------------------
    counters.start_phase(Phase::Indexing, files.len() as u64, 0);
    let rows: Vec<CachedFile> = files
        .iter()
        .zip(&hidden_flags)
        .map(|(f, h)| CachedFile {
            path: f.path.clone(),
            size: f.size,
            mtime: f.modified.unwrap_or(0),
            hidden: *h,
        })
        .collect();
    cache.upsert_seen(&rows, now_ms())?;
    drop(rows);

    if opts.include_library && !cancelled() {
        let mut sizes: Vec<u64> = files.iter().map(|f| f.size).collect();
        sizes.sort_unstable();
        sizes.dedup();
        let mut gone = Vec::new();
        for c in cache.files_with_sizes(&sizes)? {
            if seen.contains(&c.path) || !extension_matches(Path::new(&c.path), &exts) {
                continue;
            }
            // An earlier scan may have included hidden files; respect this scan's choice.
            if c.hidden && !opts.include_hidden {
                continue;
            }
            match std::fs::metadata(&c.path) {
                Ok(m) if m.is_file() => {
                    let mtime = to_ms(m.modified());
                    if m.len() != c.size || mtime.unwrap_or(0) != c.mtime {
                        continue; // changed since it was indexed; picked up when its folder is rescanned
                    }
                    seen.insert(c.path.clone());
                    files.push(FileEntry {
                        path: c.path,
                        size: c.size,
                        modified: mtime,
                        created: to_ms(m.created()),
                        from_library: true,
                        file_id: None,
                    });
                    result.library_files_compared += 1;
                }
                _ => gone.push(c.path),
            }
        }
        cache.forget(&gone)?;
    }

    // ---- 3. Group by size ----------------------------------------------------------------
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_size.entry(f.size).or_default().push(i);
    }
    let size_candidates: Vec<usize> = by_size
        .into_values()
        .filter(|v| v.len() > 1)
        .flatten()
        .collect();

    let mut partial: Vec<Option<String>> = vec![None; files.len()];
    let mut full: Vec<Option<String>> = vec![None; files.len()];
    let mtime_of = |f: &FileEntry| f.modified.unwrap_or(0);

    // ---- 4. Partial hashes ---------------------------------------------------------------
    let mut to_hash = Vec::new();
    for &i in &size_candidates {
        let f = &files[i];
        let (p, fh) = cache.hashes(&f.path, f.size, mtime_of(f))?;
        if p.is_some() {
            result.cache_hits += 1;
            partial[i] = p;
            full[i] = fh;
        } else {
            to_hash.push(i);
        }
    }
    counters.start_phase(Phase::PartialHash, to_hash.len() as u64, 0);
    let chunk_len = (opts.threads.max(1) * 32).max(64);
    for chunk in to_hash.chunks(chunk_len) {
        if cancelled() {
            break;
        }
        let out: Vec<(usize, Result<crate::hash::PartialHash, HashError>)> = pool.install(|| {
            chunk
                .par_iter()
                .map(|&i| {
                    if cancelled() {
                        return (i, Err(HashError::Cancelled));
                    }
                    let f = &files[i];
                    counters.set_current(&f.path);
                    let r = partial_hash(Path::new(&f.path), f.size, &counters.bytes_done);
                    counters.done.fetch_add(1, Ordering::Relaxed);
                    (i, r)
                })
                .collect()
        });
        let mut store = Vec::new();
        for (i, r) in out {
            let f = &files[i];
            match r {
                Ok(ph) => {
                    result.files_hashed += 1;
                    store.push((
                        f.path.clone(),
                        f.size,
                        mtime_of(f),
                        Some(ph.partial.clone()),
                        ph.full.clone(),
                    ));
                    partial[i] = Some(ph.partial);
                    full[i] = ph.full;
                }
                Err(HashError::Io(e)) => errors.push(format!("Cannot read {}: {e}", f.path)),
                Err(HashError::Cancelled) => {}
            }
        }
        cache.store_hashes(&store)?;
    }

    // ---- 5. Full hashes for partial collisions -------------------------------------------
    let mut by_partial: HashMap<(u64, &str), Vec<usize>> = HashMap::new();
    for &i in &size_candidates {
        if let Some(p) = partial[i].as_deref() {
            by_partial.entry((files[i].size, p)).or_default().push(i);
        }
    }
    let partial_candidates: Vec<usize> = by_partial
        .into_values()
        .filter(|v| v.len() > 1)
        .flatten()
        .collect();
    let need_full: Vec<usize> = partial_candidates
        .iter()
        .copied()
        .filter(|&i| full[i].is_none())
        .collect();
    let bytes_total: u64 = need_full.iter().map(|&i| files[i].size).sum();
    counters.start_phase(Phase::FullHash, need_full.len() as u64, bytes_total);
    let chunk_len = opts.threads.max(1) * 2;
    for chunk in need_full.chunks(chunk_len) {
        if cancelled() {
            break;
        }
        let out: Vec<(usize, Result<String, HashError>)> = pool.install(|| {
            chunk
                .par_iter()
                .map(|&i| {
                    let f = &files[i];
                    counters.set_current(&f.path);
                    let r = full_hash(Path::new(&f.path), cancel, &counters.bytes_done);
                    counters.done.fetch_add(1, Ordering::Relaxed);
                    (i, r)
                })
                .collect()
        });
        let mut store = Vec::new();
        for (i, r) in out {
            let f = &files[i];
            match r {
                Ok(h) => {
                    result.files_hashed += 1;
                    result.bytes_hashed += f.size;
                    store.push((f.path.clone(), f.size, mtime_of(f), None, Some(h.clone())));
                    full[i] = Some(h);
                }
                Err(HashError::Io(e)) => errors.push(format!("Cannot read {}: {e}", f.path)),
                Err(HashError::Cancelled) => {}
            }
        }
        cache.store_hashes(&store)?;
    }

    // ---- 6. Final grouping ---------------------------------------------------------------
    // Only files whose full hash is known are reported, so a cancelled scan still returns
    // confirmed (if incomplete) results.
    counters.start_phase(Phase::Grouping, 0, 0);
    let mut by_full: HashMap<(u64, String), Vec<usize>> = HashMap::new();
    for &i in &partial_candidates {
        if let Some(h) = full[i].take() {
            by_full.entry((files[i].size, h)).or_default().push(i);
        }
    }
    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for ((size, hash), idxs) in by_full {
        if idxs.len() < 2 {
            continue;
        }
        let mut members: Vec<FileEntry> = idxs.iter().map(|&i| files[i].clone()).collect();
        for m in &mut members {
            m.file_id = file_identity(Path::new(&m.path));
        }
        let mut ids = HashSet::new();
        let mut distinct = 0u64;
        for m in &members {
            match &m.file_id {
                Some(id) => {
                    if ids.insert(id.clone()) {
                        distinct += 1;
                    }
                }
                None => distinct += 1,
            }
        }
        if distinct < 2 {
            continue; // every path is a hard link to the same data: nothing to reclaim
        }
        members.sort_by(|a, b| a.path.cmp(&b.path));
        groups.push(DuplicateGroup {
            id: 0,
            hash,
            size,
            files: members,
            wasted_bytes: size * (distinct - 1),
        });
    }
    groups.sort_by(|a, b| {
        b.wasted_bytes
            .cmp(&a.wasted_bytes)
            .then_with(|| a.files[0].path.cmp(&b.files[0].path))
    });
    for (n, g) in groups.iter_mut().enumerate() {
        g.id = n;
    }

    result.duplicate_files = groups.iter().map(|g| g.files.len() as u64 - 1).sum();
    result.wasted_bytes = groups.iter().map(|g| g.wasted_bytes).sum();
    result.groups = groups;
    result.cancelled = cancelled();
    result.errors = errors.kept;
    result.error_count = errors.count;
    result.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(result)
}
