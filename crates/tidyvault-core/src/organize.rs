//! Organize: move and rename files into a tidy folder structure built from rules such as
//! `Ebooks/{author}/{title}`.
//!
//! Always two steps. [`plan_organize`] reads the files and works out every new path without
//! touching anything, so the user can review the plan. [`apply_moves`] then moves only the
//! files the user kept ticked, never overwrites a file, and logs every move so the whole
//! batch can be undone from History.

use crate::actions::{now_ms, same_contents, temp_sibling, ActionOutcome};
use crate::cache::Cache;
use crate::fileid::{is_cross_device, rename_no_replace};
use crate::filters::EXTENSION_GROUPS;
use crate::history::{ActionKind, LogEntry};
use crate::metadata::{FileMeta, MetaReader};
use crate::model::{Phase, Progress};
use crate::walk::{path_key, to_ms, walk_files, WalkOptions};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Category for files whose extension is in no built-in group.
pub const OTHER: &str = "other";

/// Placeholders a rule may use, e.g. `{author}`.
pub const PLACEHOLDERS: &[&str] = &[
    "author",
    "title",
    "series",
    "number",
    "year",
    "name",
    "ext",
    "category",
    "initial",
    "modifiedYear",
    "modifiedMonth",
    "parent",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OrganizeOptions {
    /// Folders whose files are organized.
    pub roots: Vec<PathBuf>,
    pub recursive: bool,
    /// Lowercase extensions without the dot. Empty = all files.
    pub extensions: Vec<String>,
    pub include_hidden: bool,
    /// Folder the rules' paths start from.
    pub target_root: PathBuf,
    /// Category id (`ebooks`, `comics`, `audio`, `video`, `images`, `archives`, `other`) to
    /// rule. Files of a category without a rule stay where they are.
    pub templates: BTreeMap<String, String>,
    /// Threads used to read file information.
    pub threads: usize,
    /// Move subtitles, `.nfo` files and cover images along with the movie, book or audiobook
    /// they belong to (see [`find_sidecars`]).
    pub move_sidecars: bool,
}

impl Default for OrganizeOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            recursive: true,
            extensions: Vec::new(),
            include_hidden: false,
            target_root: PathBuf::new(),
            templates: BTreeMap::new(),
            threads: 2,
            move_sidecars: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlanStatus {
    /// Will be moved or renamed to `to`.
    Move,
    /// Already where the rule puts it.
    InPlace,
    /// No rule for this kind of file; it stays where it is.
    NoRule,
    /// A byte-identical copy is already at the rule's path (`to`). The file is left alone;
    /// Find duplicates can remove the extra copy.
    AlreadyThere,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMove {
    pub from: String,
    /// New path (the same as `from` unless `status` is `Move`).
    pub to: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub category: String,
    pub meta: FileMeta,
    pub status: PlanStatus,
    /// The rule's path was taken (by an existing file or another file in this plan), so a
    /// number was added: `Title (2).epub`.
    pub renamed: bool,
    /// For a subtitle, `.nfo` or cover file: the file it goes with (its `from` path).
    #[serde(default)]
    pub sidecar_of: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizePlan {
    pub moves: Vec<PlannedMove>,
    pub files_found: u64,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub errors: Vec<String>,
    pub error_count: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum OrganizeError {
    #[error("no folders selected")]
    NoRoots,
    #[error("folder not found: {0}")]
    RootMissing(String),
    #[error("choose a destination folder that exists")]
    NoTarget,
    #[error("rule for {category}: {message}")]
    BadTemplate { category: String, message: String },
    #[error("could not start worker threads: {0}")]
    ThreadPool(String),
}

/// Built-in group id for a file, or [`OTHER`].
pub fn category_of(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return OTHER;
    };
    let ext = ext.to_ascii_lowercase();
    EXTENSION_GROUPS
        .iter()
        .find(|g| g.extensions.contains(&ext.as_str()))
        .map(|g| g.id)
        .unwrap_or(OTHER)
}

fn category_label(id: &str) -> &'static str {
    EXTENSION_GROUPS
        .iter()
        .find(|g| g.id == id)
        .map(|g| match g.id {
            "audio" => "Audio",
            "video" => "Video",
            _ => g.label,
        })
        .unwrap_or("Other")
}

// ---- Templates ----------------------------------------------------------------------------

/// Check a rule before using it. Returns a message for the user if it is unusable.
pub fn validate_template(t: &str) -> Result<(), String> {
    if t.trim().is_empty() {
        return Err("the rule is empty".into());
    }
    if t.contains(':') || t.starts_with("\\\\") {
        return Err("use a path relative to the destination folder, without a drive letter".into());
    }
    let mut rest = t;
    while let Some(open) = rest.find('{') {
        if rest[..open].contains('}') {
            return Err("a } has no matching {".into());
        }
        let close = find_close(rest, open).ok_or("a { has no matching }")?;
        validate_expr(&rest[open + 1..close])?;
        rest = &rest[close + 1..];
    }
    if rest.contains('}') {
        return Err("a } has no matching {".into());
    }
    for comp in t.split(['/', '\\']) {
        if comp.trim() == ".." || comp.trim() == "." {
            return Err("\".\" and \"..\" are not allowed in a rule".into());
        }
    }
    Ok(())
}

/// Index of the `}` that closes the `{` at `open`, allowing nested braces.
fn find_close(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split the inside of `{...}` on `|` at the top level: `series|{parent}|Misc`.
fn split_alternatives(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, c) in expr.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                out.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&expr[start..]);
    out
}

fn is_placeholder(name: &str) -> bool {
    PLACEHOLDERS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(name.trim()))
}

fn unknown_placeholder(name: &str) -> String {
    format!(
        "unknown placeholder {{{name}}}; use one of {}",
        PLACEHOLDERS
            .iter()
            .map(|p| format!("{{{p}}}"))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// Check the inside of one `{...}`. The first part must be a placeholder; later parts
/// (after `|`) are fallbacks: another placeholder, text with placeholders, or plain text.
fn validate_expr(expr: &str) -> Result<(), String> {
    let alts = split_alternatives(expr);
    if !is_placeholder(alts[0]) {
        return Err(unknown_placeholder(alts[0]));
    }
    for alt in &alts[1..] {
        if alt.contains(['/', '\\']) {
            return Err("a fallback cannot contain / or \\".into());
        }
        let mut rest = *alt;
        while let Some(open) = rest.find('{') {
            let close = find_close(rest, open).ok_or("a { has no matching }")?;
            validate_expr(&rest[open + 1..close])?;
            rest = &rest[close + 1..];
        }
        if rest.contains('}') {
            return Err("a } has no matching {".into());
        }
    }
    Ok(())
}

/// What a rule's placeholders are filled from.
pub struct TemplateInput<'a> {
    pub meta: &'a FileMeta,
    /// Original file name without extension.
    pub stem: &'a str,
    /// Original extension without the dot (kept as it was).
    pub ext: &'a str,
    pub category: &'a str,
    pub modified: Option<i64>,
    /// Name of the folder the file is in now.
    pub parent: &'a str,
}

/// (year, month) of a Unix time in milliseconds (UTC).
fn year_month(ms: i64) -> (i64, u32) {
    // Howard Hinnant's days-to-civil algorithm.
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m)
}

fn placeholder_value(name: &str, i: &TemplateInput) -> String {
    let m = i.meta;
    let s = |v: &Option<String>| v.clone().unwrap_or_default();
    match name.to_ascii_lowercase().as_str() {
        "author" => s(&m.author),
        "title" => m.title.clone().unwrap_or_else(|| i.stem.to_string()),
        "series" => s(&m.series),
        "number" => s(&m.number),
        "year" => m.year.map(|y| y.to_string()).unwrap_or_default(),
        "name" => i.stem.to_string(),
        "ext" => i.ext.to_ascii_lowercase(),
        "category" => category_label(i.category).to_string(),
        "initial" => m
            .author
            .as_deref()
            .or(m.title.as_deref())
            .and_then(|v| v.chars().find(|c| c.is_alphanumeric()))
            .map(|c| {
                if c.is_alphabetic() {
                    c.to_uppercase().collect()
                } else {
                    "#".to_string()
                }
            })
            .unwrap_or_else(|| "#".into()),
        "modifiedyear" => i
            .modified
            .map(|ms| year_month(ms).0.to_string())
            .unwrap_or_default(),
        "modifiedmonth" => i
            .modified
            .map(|ms| format!("{:02}", year_month(ms).1))
            .unwrap_or_default(),
        "parent" => i.parent.to_string(),
        _ => String::new(),
    }
}

/// Make one path component safe on Windows (and everywhere else).
pub fn sanitize_component(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            ':' => s.push_str(" - "),
            '/' | '\\' | '|' => s.push('-'),
            '"' => s.push('\''),
            '<' | '>' | '?' | '*' => {}
            c if c.is_control() => s.push(' '),
            c => s.push(c),
        }
    }
    // Brackets left empty by a missing value: "Title ()" -> "Title".
    for empty in ["()", "[]", "( )", "[ ]"] {
        s = s.replace(empty, "");
    }
    let mut s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | ',' | '.'))
        .to_string();
    // Windows limits a name to 255 characters; keep room for " (2)" and the extension.
    if s.chars().count() > 120 {
        s = s
            .chars()
            .take(120)
            .collect::<String>()
            .trim_end()
            .to_string();
        s = s.trim_end_matches(['.', ' ']).to_string();
    }
    let upper = s.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    let reserved = matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.push('_');
    }
    s
}

/// Fill in text that may hold placeholders. Returns `None` if any placeholder in it is
/// empty, so a fallback such as `{series|{author} collection}` is skipped when it would be
/// only half filled.
fn fill_text(text: &str, input: &TemplateInput) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = find_close(rest, open)?;
        let v = eval_expr(&rest[open + 1..close], input);
        if v.trim().is_empty() {
            return None;
        }
        out.push_str(&v);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Value of one `{...}`: the first alternative that is not empty.
fn eval_expr(expr: &str, input: &TemplateInput) -> String {
    let alts = split_alternatives(expr);
    for (i, alt) in alts.iter().enumerate() {
        let v = if i == 0 || (is_placeholder(alt) && !alt.contains('{')) {
            placeholder_value(alt.trim(), input)
        } else {
            fill_text(alt, input).unwrap_or_default()
        };
        if !v.trim().is_empty() {
            return v;
        }
    }
    String::new()
}

/// Relative path for a file under a rule, including the extension.
pub fn render_template(template: &str, input: &TemplateInput) -> PathBuf {
    let comps: Vec<&str> = template
        .split(['/', '\\'])
        .filter(|c| !c.trim().is_empty())
        .collect();
    let mut out = PathBuf::new();
    for (idx, comp) in comps.iter().enumerate() {
        let mut raw = String::new();
        let mut rest = *comp;
        while let Some(open) = rest.find('{') {
            raw.push_str(&rest[..open]);
            let Some(close) = find_close(rest, open) else {
                break;
            };
            raw.push_str(&eval_expr(&rest[open + 1..close], input));
            rest = &rest[close + 1..];
        }
        raw.push_str(rest);
        let last = idx + 1 == comps.len();
        let mut name = sanitize_component(&raw);
        if name.is_empty() {
            name = if last {
                sanitize_component(input.stem)
            } else {
                "Unknown".into()
            };
            if name.is_empty() {
                name = "Unknown".into();
            }
        }
        if last && !input.ext.is_empty() {
            name = format!("{name}.{}", input.ext);
        }
        out.push(name);
    }
    out
}

// ---- Planning -----------------------------------------------------------------------------

/// `Title (2).epub` for n = 2.
fn numbered(path: &Path, n: u32) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(e) => format!("{stem} ({n}).{}", e.to_string_lossy()),
        None => format!("{stem} ({n})"),
    };
    path.with_file_name(name)
}

const MAX_ERRORS_KEPT: usize = 50;

/// Work out where every file would go. Touches nothing on disk.
pub fn plan_organize<F>(
    opts: &OrganizeOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<OrganizePlan, OrganizeError>
where
    F: Fn(&Progress) + Sync,
{
    plan_organize_cached(opts, None, cancel, on_progress)
}

/// [`plan_organize`] that reuses file information stored by earlier runs in `cache` (and
/// stores what it reads), so previewing the same folders again is fast.
pub fn plan_organize_cached<F>(
    opts: &OrganizeOptions,
    cache: Option<&mut Cache>,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<OrganizePlan, OrganizeError>
where
    F: Fn(&Progress) + Sync,
{
    let started = Instant::now();
    if opts.roots.is_empty() {
        return Err(OrganizeError::NoRoots);
    }
    for r in &opts.roots {
        if !r.is_dir() {
            return Err(OrganizeError::RootMissing(r.display().to_string()));
        }
    }
    if opts.target_root.as_os_str().is_empty()
        || !opts.target_root.is_absolute()
        || !opts.target_root.is_dir()
    {
        return Err(OrganizeError::NoTarget);
    }
    let templates: BTreeMap<&str, &str> = opts
        .templates
        .iter()
        .filter(|(_, t)| !t.trim().is_empty())
        .map(|(c, t)| (c.as_str(), t.as_str()))
        .collect();
    for (c, t) in &templates {
        validate_template(t).map_err(|message| OrganizeError::BadTemplate {
            category: category_label(c).to_string(),
            message,
        })?;
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.threads.clamp(1, 16))
        .build()
        .map_err(|e| OrganizeError::ThreadPool(e.to_string()))?;

    let phase = Mutex::new(Phase::Walking);
    let found_n = AtomicU64::new(0);
    let done_n = AtomicU64::new(0);
    let total_n = AtomicU64::new(0);
    let current: Mutex<Option<String>> = Mutex::new(None);
    let finished = AtomicBool::new(false);
    let snapshot = || Progress {
        phase: *phase.lock().unwrap(),
        files_found: found_n.load(Ordering::Relaxed),
        done: done_n.load(Ordering::Relaxed),
        total: total_n.load(Ordering::Relaxed),
        bytes_done: 0,
        bytes_total: 0,
        current_path: current.lock().ok().and_then(|c| c.clone()),
    };

    let mut plan = OrganizePlan::default();
    let push_error = |plan: &mut OrganizePlan, msg: String| {
        plan.error_count += 1;
        if plan.errors.len() < MAX_ERRORS_KEPT {
            plan.errors.push(msg);
        }
    };

    std::thread::scope(|s| {
        s.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                on_progress(&snapshot());
                std::thread::sleep(Duration::from_millis(150));
            }
        });

        // ---- 1. Walk -------------------------------------------------------------------
        let walk_opts = WalkOptions {
            roots: &opts.roots,
            recursive: opts.recursive,
            extensions: &opts.extensions,
            include_hidden: opts.include_hidden,
        };
        let mut walk_errors = Vec::new();
        let (files, cancelled) = walk_files(
            &walk_opts,
            cancel,
            |p| {
                let n = found_n.fetch_add(1, Ordering::Relaxed);
                if n.is_multiple_of(256) {
                    if let Ok(mut c) = current.try_lock() {
                        *c = Some(p.display().to_string());
                    }
                }
            },
            |e| walk_errors.push(e),
        );
        for e in walk_errors {
            push_error(&mut plan, e);
        }
        plan.cancelled = cancelled;
        plan.files_found = files.len() as u64;

        // ---- 2. Read file information (only for files a rule applies to) ----------------
        *phase.lock().unwrap() = Phase::Indexing;
        total_n.store(files.len() as u64, Ordering::Relaxed);
        let wanted: Vec<(&Path, u64, Option<i64>, &str)> = files
            .iter()
            .map(|f| (f.path.as_path(), f.size, f.modified, category_of(&f.path)))
            .filter(|w| templates.contains_key(w.3))
            .collect();
        let reader = MetaReader::new(cache.as_deref(), &wanted);
        let metas: Vec<Option<FileMeta>> = if plan.cancelled {
            Vec::new()
        } else {
            pool.install(|| {
                files
                    .par_iter()
                    .map(|f| {
                        let r = if cancel.load(Ordering::Relaxed) {
                            None
                        } else {
                            let cat = category_of(&f.path);
                            templates
                                .contains_key(cat)
                                .then(|| reader.read(&f.path, f.size, f.modified, cat))
                        };
                        let d = done_n.fetch_add(1, Ordering::Relaxed);
                        if d.is_multiple_of(64) {
                            if let Ok(mut c) = current.try_lock() {
                                *c = Some(f.path.display().to_string());
                            }
                        }
                        r
                    })
                    .collect()
            })
        };
        reader.finish(cache);
        if cancel.load(Ordering::Relaxed) {
            plan.cancelled = true;
        }

        // ---- 3. Work out new paths and resolve name clashes ------------------------------
        if !plan.cancelled {
            *phase.lock().unwrap() = Phase::Grouping;
            let mut claimed: HashSet<String> = HashSet::new();
            let mut pending: Vec<(usize, PathBuf)> = Vec::new();
            for (i, f) in files.iter().enumerate() {
                let cat = category_of(&f.path);
                let target = metas[i].as_ref().and_then(|meta| {
                    let t = templates.get(cat)?;
                    let stem = f.path.file_stem()?.to_string_lossy().into_owned();
                    let ext = f
                        .path
                        .extension()
                        .map(|e| e.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let parent = f
                        .path
                        .parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let rel = render_template(
                        t,
                        &TemplateInput {
                            meta,
                            stem: &stem,
                            ext: &ext,
                            category: cat,
                            modified: f.modified,
                            parent: &parent,
                        },
                    );
                    Some(opts.target_root.join(rel))
                });
                match target {
                    Some(to) if to != f.path => pending.push((i, to)),
                    // Files that stay put keep their name taken.
                    _ => {
                        claimed.insert(path_key(&f.path));
                    }
                }
            }
            let mut planned: Vec<Option<(PathBuf, PlanStatus, bool)>> = vec![None; files.len()];
            for (i, to) in pending {
                let from = &files[i].path;
                // An identical copy already sits where this file would go: leave both alone
                // instead of adding a numbered second copy.
                if !claimed.contains(&path_key(&to))
                    && path_key(&to) != path_key(from)
                    && std::fs::metadata(&to)
                        .map(|m| m.is_file() && m.len() == files[i].size)
                        .unwrap_or(false)
                    && same_contents(from, &to).unwrap_or(false)
                {
                    planned[i] = Some((to, PlanStatus::AlreadyThere, false));
                    continue;
                }
                let same_file = |p: &Path| path_key(p) == path_key(from);
                let taken = |p: &Path| {
                    !same_file(p)
                        && (claimed.contains(&path_key(p)) || p.symlink_metadata().is_ok())
                };
                let mut chosen = to.clone();
                let mut n = 2;
                while taken(&chosen) && n < 10_000 {
                    chosen = numbered(&to, n);
                    n += 1;
                }
                claimed.insert(path_key(&chosen));
                // `Title (2).mkv` organized again lands on its own name: already in place.
                if chosen != *from {
                    planned[i] = Some((chosen.clone(), PlanStatus::Move, chosen != to));
                }
            }
            plan.moves = files
                .into_iter()
                .zip(metas)
                .zip(planned)
                .map(|((f, meta), p)| {
                    let category = category_of(&f.path).to_string();
                    let from = f.path.to_string_lossy().into_owned();
                    let (to, status, renamed) = match p {
                        Some((to, status, renamed)) => {
                            (to.to_string_lossy().into_owned(), status, renamed)
                        }
                        None if meta.is_some() => (from.clone(), PlanStatus::InPlace, false),
                        None => (from.clone(), PlanStatus::NoRule, false),
                    };
                    PlannedMove {
                        from,
                        to,
                        size: f.size,
                        modified: f.modified,
                        category,
                        meta: meta.unwrap_or_default(),
                        status,
                        renamed,
                        sidecar_of: None,
                    }
                })
                .collect();
            if opts.move_sidecars {
                attach_sidecars(&mut plan.moves, &mut claimed, opts.include_hidden);
            }
        }
        finished.store(true, Ordering::Relaxed);
    });
    plan.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(plan)
}

// ---- Sidecar files ------------------------------------------------------------------------

/// Kinds of files that sidecars belong to.
const MAIN_CATEGORIES: &[&str] = &["video", "ebooks", "comics", "audio"];

/// Extensions of files that only make sense next to a movie, book or audiobook.
const SIDECAR_EXTS: &[&str] = &[
    "srt", "sub", "idx", "ass", "ssa", "vtt", "smi", "sup", "nfo", "jpg", "jpeg", "png", "webp",
    "tbn", "opf",
];

/// Names used by media players and Calibre for the one item in a folder, e.g. `poster.jpg`.
const FOLDER_SIDECAR_STEMS: &[&str] = &[
    "poster",
    "fanart",
    "folder",
    "cover",
    "banner",
    "landscape",
    "clearlogo",
    "clearart",
    "disc",
    "thumb",
    "backdrop",
    "movie",
    "metadata",
];

fn lower_ext(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// How a sidecar's name relates to its main file.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarName {
    /// Starts with the main file's name: keep what follows it (`.en.srt`, `-poster.jpg`).
    Suffix(String),
    /// A folder-level name such as `poster.jpg`: keep it as is.
    Same(String),
}

/// Sidecars of each main file in one folder. `mains` are the movie/book/audio files there
/// (full paths). A file named after several mains (`Movie.srt` vs `Movie Part 2.mkv`) goes
/// with the longest matching name. Folder-level names (`poster.jpg`, `movie.nfo`) only go
/// with a main file when it is the only one in its folder.
pub fn find_sidecars(
    dir: &Path,
    mains: &[PathBuf],
    include_hidden: bool,
) -> Vec<(PathBuf, usize, SidecarName)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let entries: Vec<std::fs::DirEntry> = entries.flatten().collect();
    // Count every movie/book/comic/audio file here, not only the ones being organized: a
    // folder-level poster belongs to the folder's one item only if there really is one.
    let media_here = entries
        .iter()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| MAIN_CATEGORIES.contains(&category_of(&e.path())))
        .count();
    let stems: Vec<String> = mains
        .iter()
        .map(|m| {
            m.file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        })
        .collect();
    let main_keys: HashSet<String> = mains.iter().map(|m| path_key(m)).collect();
    let mut out = Vec::new();
    for e in entries {
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() || main_keys.contains(&path_key(&path)) {
            continue;
        }
        if !include_hidden && crate::filters::is_hidden(&path, &meta) {
            continue;
        }
        let ext = lower_ext(&path);
        if !SIDECAR_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        let best = stems
            .iter()
            .enumerate()
            .filter(|(_, st)| {
                !st.is_empty()
                    && lower.starts_with(st.as_str())
                    && lower[st.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| matches!(c, '.' | '-' | '_' | ' '))
            })
            .max_by_key(|(_, st)| st.len());
        if let Some((i, st)) = best {
            // Keep the original spelling of what follows the shared name.
            let suffix = name
                .char_indices()
                .nth(st.chars().count())
                .map(|(b, _)| name[b..].to_string())
                .unwrap_or_default();
            out.push((path, i, SidecarName::Suffix(suffix)));
        } else if mains.len() == 1 && media_here == 1 {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if FOLDER_SIDECAR_STEMS.contains(&stem.as_str()) {
                out.push((path, 0, SidecarName::Same(name)));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Add a move for each sidecar of a file that moves, right after it. Sidecars that a rule
/// already handles are left to their rule; ones without a rule are taken over.
fn attach_sidecars(
    moves: &mut Vec<PlannedMove>,
    claimed: &mut HashSet<String>,
    include_hidden: bool,
) {
    let mut by_dir: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (i, m) in moves.iter().enumerate() {
        if MAIN_CATEGORIES.contains(&m.category.as_str()) {
            if let Some(d) = Path::new(&m.from).parent() {
                by_dir.entry(d.to_path_buf()).or_default().push(i);
            }
        }
    }
    let index: HashMap<String, usize> = moves
        .iter()
        .enumerate()
        .map(|(i, m)| (path_key(Path::new(&m.from)), i))
        .collect();
    // (main index, sidecar move)
    let mut added: Vec<(usize, PlannedMove)> = Vec::new();
    let mut taken_over: HashSet<usize> = HashSet::new();
    for (dir, idxs) in by_dir {
        if !idxs.iter().any(|&i| moves[i].status == PlanStatus::Move) {
            continue;
        }
        let mains: Vec<PathBuf> = idxs
            .iter()
            .map(|&i| PathBuf::from(&moves[i].from))
            .collect();
        for (path, which, name) in find_sidecars(&dir, &mains, include_hidden) {
            let main = &moves[idxs[which]];
            if main.status != PlanStatus::Move {
                continue;
            }
            if let Some(&j) = index.get(&path_key(&path)) {
                if moves[j].status != PlanStatus::NoRule {
                    continue; // a rule of its own decides where it goes
                }
                taken_over.insert(j);
            }
            let main_to = Path::new(&main.to);
            let Some(dest_dir) = main_to.parent() else {
                continue;
            };
            let file_name = match name {
                SidecarName::Suffix(sfx) => format!(
                    "{}{sfx}",
                    main_to
                        .file_stem()
                        .map(|s| s.to_string_lossy())
                        .unwrap_or_default()
                ),
                SidecarName::Same(n) => n,
            };
            let to = dest_dir.join(file_name);
            if path_key(&to) == path_key(&path) {
                continue;
            }
            let mut chosen = to.clone();
            let mut n = 2;
            while (claimed.contains(&path_key(&chosen)) || chosen.symlink_metadata().is_ok())
                && n < 10_000
            {
                chosen = numbered(&to, n);
                n += 1;
            }
            claimed.insert(path_key(&chosen));
            let meta = std::fs::metadata(&path).ok();
            added.push((
                idxs[which],
                PlannedMove {
                    from: path.to_string_lossy().into_owned(),
                    to: chosen.to_string_lossy().into_owned(),
                    size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    modified: meta.and_then(|m| to_ms(m.modified())),
                    category: category_of(&path).to_string(),
                    meta: FileMeta::default(),
                    status: PlanStatus::Move,
                    renamed: chosen != to,
                    sidecar_of: Some(main.from.clone()),
                },
            ));
        }
    }
    if added.is_empty() {
        return;
    }
    let mut after: HashMap<usize, Vec<PlannedMove>> = HashMap::new();
    for (i, m) in added {
        after.entry(i).or_default().push(m);
    }
    let old = std::mem::take(moves);
    for (i, m) in old.into_iter().enumerate() {
        if taken_over.contains(&i) {
            continue;
        }
        let extra = after.remove(&i);
        moves.push(m);
        if let Some(extra) = extra {
            moves.extend(extra);
        }
    }
}

// ---- Applying -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
    pub from: String,
    pub to: String,
    /// Size and modified time from the plan; the file is skipped if either changed.
    pub size: u64,
    pub modified: Option<i64>,
    /// For a subtitle, `.nfo` or cover: the `from` path of the file it goes with. It only
    /// moves if that file moved in the same batch, so the two never end up apart.
    #[serde(default)]
    pub with: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Moved {
    /// Renamed in place on the same drive (instant).
    Renamed,
    /// Copied to another drive, verified, then the original removed.
    Copied,
}

/// Move a file without ever replacing another one. Across drives the data is copied,
/// compared byte by byte, and only then is the original removed.
pub(crate) fn move_file(from: &Path, to: &Path) -> Result<Moved, String> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create the folder: {e}"))?;
    }
    match rename_no_replace(from, to) {
        Ok(()) => return Ok(Moved::Renamed),
        Err(e) if is_cross_device(&e) => {}
        Err(e) if to.symlink_metadata().is_ok() && path_key(from) != path_key(to) => {
            return Err(format!("a file already exists at the new path: {e}"))
        }
        Err(e) => return Err(format!("could not move (is it open or read-only?): {e}")),
    }
    let tmp = temp_sibling(to)?;
    let cleanup = |msg: String| {
        let _ = std::fs::remove_file(&tmp);
        Err(msg)
    };
    if let Err(e) = std::fs::copy(from, &tmp) {
        return cleanup(format!(
            "could not copy to the other drive (is it full?): {e}"
        ));
    }
    match same_contents(from, &tmp) {
        Ok(true) => {}
        Ok(false) => {
            return cleanup("the copy did not match the original; nothing was moved".into())
        }
        Err(e) => return cleanup(format!("could not check the copy: {e}")),
    }
    if let Err(e) = rename_no_replace(&tmp, to) {
        return cleanup(format!("a file already exists at the new path: {e}"));
    }
    if let Err(e) = std::fs::remove_file(from) {
        // Never leave two copies behind silently: take the new one away again.
        let _ = std::fs::remove_file(to);
        return Err(format!(
            "copied, but the original could not be removed (is it open or read-only?), so nothing was moved: {e}"
        ));
    }
    Ok(Moved::Copied)
}

fn check_movable(req: &MoveRequest) -> Result<(), String> {
    let (from, to) = (Path::new(&req.from), Path::new(&req.to));
    if req.from == req.to {
        return Err("already in place".into());
    }
    if !to.is_absolute() {
        return Err("the new path is not a full path".into());
    }
    let meta = std::fs::metadata(from).map_err(|e| format!("file not found: {e}"))?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() != req.size || (req.modified.is_some() && to_ms(meta.modified()) != req.modified)
    {
        return Err("file changed since the preview; preview again first".into());
    }
    if path_key(from) != path_key(to) && to.symlink_metadata().is_ok() {
        return Err("a file already exists at the new path; preview again first".into());
    }
    Ok(())
}

/// Remove folders that the moves left empty, walking up but never past (or removing) one of
/// `roots`. Only empty folders can be removed, so no file is ever deleted here.
fn remove_empty_parents(moved_from: &[&Path], roots: &[PathBuf]) {
    let root_keys: Vec<String> = roots.iter().map(|r| path_key(r)).collect();
    let mut dirs: Vec<PathBuf> = moved_from
        .iter()
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    dirs.sort();
    dirs.dedup();
    // Deepest first, so a parent is tried after its children.
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        let mut d = dir.as_path();
        loop {
            let key = path_key(d);
            let inside = root_keys.iter().any(|r| {
                key.len() > r.len()
                    && key.starts_with(r.as_str())
                    && matches!(
                        key.as_bytes()[r.trim_end_matches(['\\', '/']).len()],
                        b'\\' | b'/'
                    )
            });
            if !inside || std::fs::remove_dir(d).is_err() {
                break;
            }
            match d.parent() {
                Some(p) => d = p,
                None => break,
            }
        }
    }
}

/// Move every requested file, logging each move as one History batch. `remove_empty_in`:
/// folders in which emptied subfolders are removed afterwards (empty to keep them).
pub fn apply_moves<F>(
    reqs: &[MoveRequest],
    remove_empty_in: &[PathBuf],
    cache: &mut Cache,
    mut on_progress: F,
) -> Vec<ActionOutcome>
where
    F: FnMut(usize, usize, &str),
{
    if let Err(e) = cache.check_writable() {
        let msg = format!("history is not writable, so nothing was moved: {e}");
        return reqs
            .iter()
            .map(|r| ActionOutcome {
                path: r.from.clone(),
                ok: false,
                error: Some(msg.clone()),
            })
            .collect();
    }
    let batch = now_ms();
    let mut outcomes: Vec<Option<ActionOutcome>> = vec![None; reqs.len()];
    let mut moved: Vec<&Path> = Vec::new();
    let mut moved_keys: HashSet<String> = HashSet::new();
    // Files first, then the sidecars that go with them.
    let mut order: Vec<usize> = (0..reqs.len()).collect();
    order.sort_by_key(|&i| reqs[i].with.is_some());
    for (n, &i) in order.iter().enumerate() {
        let req = &reqs[i];
        on_progress(n, reqs.len(), &req.from);
        let main_ok = req
            .with
            .as_deref()
            .is_none_or(|m| moved_keys.contains(&path_key(Path::new(m))));
        let r = if main_ok {
            check_movable(req).and_then(|_| move_file(Path::new(&req.from), Path::new(&req.to)))
        } else {
            Err("its file was not moved, so this stays next to it".into())
        };
        let r = match r {
            Ok(how) => {
                moved.push(Path::new(&req.from));
                moved_keys.insert(path_key(Path::new(&req.from)));
                let entry = LogEntry {
                    kind: ActionKind::Move,
                    path: &req.from,
                    other_path: Some(&req.to),
                    size: req.size,
                };
                let logged = cache.log_actions(batch, now_ms(), &[entry]);
                if how == Moved::Renamed {
                    let _ = cache.rename_path(&req.from, &req.to);
                } else {
                    let _ = cache.forget(std::slice::from_ref(&req.from));
                }
                logged.map_err(|e| {
                    format!("moved, but could not be saved to History (undo by hand): {e}")
                })
            }
            Err(e) => Err(e),
        };
        outcomes[i] = Some(ActionOutcome {
            path: req.from.clone(),
            ok: r.is_ok(),
            error: r.err(),
        });
    }
    on_progress(reqs.len(), reqs.len(), "");
    if !remove_empty_in.is_empty() {
        remove_empty_parents(&moved, remove_empty_in);
    }
    outcomes.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(
        meta: &'a FileMeta,
        stem: &'a str,
        ext: &'a str,
        cat: &'a str,
    ) -> TemplateInput<'a> {
        TemplateInput {
            meta,
            stem,
            ext,
            category: cat,
            modified: Some(1_700_000_000_000), // 2023-11-14
            parent: "Old Folder",
        }
    }

    #[test]
    fn renders_rules() {
        let meta = FileMeta {
            title: Some("Dune: Messiah".into()),
            author: Some("Frank Herbert".into()),
            year: Some(1969),
            ..Default::default()
        };
        let p = render_template(
            "Ebooks/{author}/{title} ({year})",
            &input(&meta, "x", "EPUB", "ebooks"),
        );
        assert_eq!(
            p,
            PathBuf::from("Ebooks")
                .join("Frank Herbert")
                .join("Dune - Messiah (1969).EPUB")
        );
        // Missing values: folder becomes Unknown, empty brackets vanish.
        let bare = FileMeta {
            title: Some("Notes".into()),
            ..Default::default()
        };
        let p = render_template(
            "{author}/{title} ({year})",
            &input(&bare, "notes", "pdf", "ebooks"),
        );
        assert_eq!(p, PathBuf::from("Unknown").join("Notes.pdf"));
        let p = render_template(
            "{category}/{modifiedYear}/{modifiedMonth}/{name}",
            &input(&bare, "IMG_1", "jpg", "images"),
        );
        assert_eq!(
            p,
            PathBuf::from("Images")
                .join("2023")
                .join("11")
                .join("IMG_1.jpg")
        );
        let p = render_template("{initial}/{author}", &input(&meta, "x", "", "ebooks"));
        assert_eq!(p, PathBuf::from("F").join("Frank Herbert"));
    }

    #[test]
    fn falls_back_to_other_values() {
        let bare = FileMeta {
            title: Some("Notes".into()),
            ..Default::default()
        };
        let i = input(&bare, "notes", "pdf", "ebooks");
        let r = |t: &str| render_template(t, &i);
        assert_eq!(
            r("{series|Standalone}/{title}"),
            PathBuf::from("Standalone").join("Notes.pdf")
        );
        assert_eq!(
            r("{series|{parent}}/{title}"),
            PathBuf::from("Old Folder").join("Notes.pdf")
        );
        // A half-filled fallback is skipped.
        assert_eq!(
            r("{series|{author} collection|Misc}/{name}"),
            PathBuf::from("Misc").join("notes.pdf")
        );
        assert_eq!(
            r("{author|{title} by unknown}/{name}"),
            PathBuf::from("Notes by unknown").join("notes.pdf")
        );
        let full = FileMeta {
            series: Some("Saga".into()),
            ..bare.clone()
        };
        assert_eq!(
            render_template(
                "{series|{parent}}/{title}",
                &input(&full, "n", "pdf", "ebooks")
            ),
            PathBuf::from("Saga").join("Notes.pdf")
        );
        assert!(validate_template("{series|{parent}|Misc}/{title}").is_ok());
        assert!(validate_template("{series|{nope}}").is_err());
        assert!(validate_template("{series|{parent}").is_err());
        assert!(validate_template("{series|a/b}").is_err());
        assert!(validate_template("{Standalone|series}").is_err());
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize_component("a<b>c?*|d"), "abc-d");
        assert_eq!(sanitize_component("  trailing dots... "), "trailing dots");
        assert_eq!(sanitize_component("CON"), "CON_");
        assert_eq!(sanitize_component("com1"), "com1_");
        assert_eq!(sanitize_component("Comics"), "Comics");
        assert_eq!(sanitize_component(&"x".repeat(300)).len(), 120);
    }

    #[test]
    fn validates_rules() {
        assert!(validate_template("Ebooks/{author}/{title}").is_ok());
        assert!(validate_template("{Author}\\{TITLE}").is_ok());
        assert!(validate_template("").is_err());
        assert!(validate_template("{autor}").is_err());
        assert!(validate_template("C:/x/{title}").is_err());
        assert!(validate_template("../{title}").is_err());
        assert!(validate_template("{title").is_err());
    }

    #[test]
    fn months_and_years() {
        assert_eq!(year_month(0), (1970, 1));
        assert_eq!(year_month(951_782_400_000), (2000, 2)); // 2000-02-29
        assert_eq!(year_month(1_704_067_199_000), (2023, 12));
    }
}
