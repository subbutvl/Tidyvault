//! Organize: move and rename files into a folder layout built from a template such as
//! `Ebooks/{author}/{title}.{ext}`. Always two steps: `plan_organize` builds a preview
//! (nothing is touched), then `apply_moves` performs the moves the user kept, logging each
//! one in the history so it can be undone.

use crate::cache::Cache;
use crate::fileid::file_identity;
use crate::filters::{is_hidden, is_skipped_dir_name, EXTENSION_GROUPS};
use crate::history::{ActionKind, LogEntry};
use crate::metadata::{read_metadata, Metadata};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct OrganizeOptions {
    pub roots: Vec<PathBuf>,
    pub recursive: bool,
    pub include_hidden: bool,
    /// Folder the templates are relative to.
    pub destination: PathBuf,
    /// Template per file-type group id (`ebooks`, `comics`, `audio`, `video`, `images`,
    /// `archives`) plus `other` for any remaining file. Types without a template are skipped.
    pub templates: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveStatus {
    /// Will be moved.
    Ready,
    /// Already where the template puts it.
    AlreadyThere,
    /// An identical file already exists at the destination; left alone.
    Duplicate,
    /// Something is wrong (unreadable, bad template...).
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMove {
    pub from: String,
    pub to: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub status: MoveStatus,
    pub note: Option<String>,
}

/// A move the user confirmed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
    pub from: String,
    pub to: String,
    pub size: u64,
    pub modified: Option<i64>,
}

pub const TOKENS: &[&str] = &[
    "title",
    "author",
    "series",
    "album",
    "year",
    "name",
    "ext",
    "type",
    "parent",
    "modified_year",
    "first",
];

fn modified_ms(m: &std::fs::Metadata) -> Option<i64> {
    m.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

fn group_of(ext: &str) -> &'static str {
    EXTENSION_GROUPS
        .iter()
        .find(|g| g.extensions.contains(&ext))
        .map(|g| g.id)
        .unwrap_or("other")
}

fn label_of(group: &str) -> &'static str {
    EXTENSION_GROUPS
        .iter()
        .find(|g| g.id == group)
        .map(|g| g.label)
        .unwrap_or("Other")
}

/// Make one path component safe on Windows (and everywhere else).
pub fn sanitize_component(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = out.trim_end_matches(['.', ' ']).trim_start().to_string();
    if out.chars().count() > 120 {
        out = out
            .chars()
            .take(120)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_string();
    }
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.push('_');
    }
    out
}

/// Index of the `}` closing the `{` at `open`, allowing one nested `{token}` as a fallback.
fn find_close(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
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

/// Check a template for unknown tokens and unsafe parts. Returns a message for the user.
pub fn validate_template(t: &str) -> Result<(), String> {
    if t.trim().is_empty() {
        return Err("template is empty".into());
    }
    if t.starts_with('/') || t.starts_with('\\') || t.chars().nth(1) == Some(':') {
        return Err("template must be relative to the destination folder".into());
    }
    if t.split(['/', '\\']).any(|p| p.trim() == "..") {
        return Err("template may not contain '..'".into());
    }
    let mut rest = t;
    while let Some(i) = rest.find('{') {
        let end = find_close(rest, i).ok_or("a '{' has no closing '}'")?;
        let inner = &rest[i + 1..end];
        let (token, fallback) = inner.split_once('|').unwrap_or((inner, ""));
        let token = token.trim();
        if !TOKENS.contains(&token) {
            return Err(format!("unknown field {{{token}}}"));
        }
        if fallback.contains('{') {
            let f = fallback.trim();
            let nested = f.strip_prefix('{').and_then(|x| x.strip_suffix('}'));
            match nested {
                Some(n) if TOKENS.contains(&n.trim()) => {}
                _ => {
                    return Err(format!(
                        "fallback of {{{token}}} must be text or a single field"
                    ))
                }
            }
        }
        rest = &rest[end + 1..];
    }
    Ok(())
}

struct FileFacts<'a> {
    path: &'a Path,
    ext: String,
    group: &'static str,
    modified_year: Option<String>,
    md: Metadata,
}

fn token_value(f: &FileFacts, token: &str) -> Option<String> {
    let name = f
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_string);
    match token {
        "title" => f.md.title.clone(),
        "author" => f.md.author.clone(),
        "series" => f.md.series.clone(),
        "album" => f.md.album.clone(),
        "year" => f.md.year.clone(),
        "name" => name,
        "ext" => (!f.ext.is_empty()).then(|| f.ext.clone()),
        "type" => Some(label_of(f.group).to_string()),
        "parent" => f
            .path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string),
        "modified_year" => f.modified_year.clone(),
        "first" => {
            f.md.author
                .as_deref()
                .or(f.md.title.as_deref())
                .and_then(|s| s.chars().find(|c| c.is_alphanumeric()))
                .map(|c| {
                    if c.is_ascii_digit() {
                        "#".to_string()
                    } else {
                        c.to_uppercase().to_string()
                    }
                })
        }
        _ => None,
    }
}

fn default_for(token: &str) -> String {
    match token {
        "modified_year" => "Unknown Year".into(),
        t => {
            let mut c = t.chars();
            let cap = c
                .next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default();
            format!("Unknown {cap}")
        }
    }
}

/// Render a template to a relative path. `{token|Fallback}` sets the text used when the
/// value is missing; otherwise "Unknown Token" is used.
fn render(template: &str, f: &FileFacts) -> PathBuf {
    let mut parts: Vec<String> = Vec::new();
    for comp in template.split(['/', '\\']) {
        let mut out = String::new();
        let mut rest = comp;
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            let Some(end) = find_close(rest, i) else {
                out.push_str(&rest[i..]);
                rest = "";
                break;
            };
            let inner = &rest[i + 1..end];
            let (token, fallback) = match inner.split_once('|') {
                Some((t, fb)) => {
                    // A fallback may be another field: {series|{parent}}
                    let fb_val = match fb
                        .trim()
                        .strip_prefix('{')
                        .and_then(|x| x.strip_suffix('}'))
                    {
                        Some(nested) => token_value(f, nested.trim())
                            .unwrap_or_else(|| default_for(nested.trim())),
                        None => fb.to_string(),
                    };
                    (t.trim(), Some(fb_val))
                }
                None => (inner.trim(), None),
            };
            let usable = |v: &String| !sanitize_component(v).is_empty();
            let value = token_value(f, token)
                .filter(usable)
                .or(fallback)
                .unwrap_or_else(|| default_for(token));
            // Values must not create extra folders.
            out.push_str(&value.replace(['/', '\\'], " "));
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        let clean = sanitize_component(&out);
        if !clean.is_empty() {
            parts.push(clean);
        }
    }
    // Make sure the file keeps its extension.
    if let Some(last) = parts.last_mut() {
        let want = format!(".{}", f.ext);
        if !f.ext.is_empty() && !last.to_ascii_lowercase().ends_with(&want) {
            last.push_str(&want);
        }
    }
    parts.iter().collect()
}

fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

/// "Name.ext" -> "Name (2).ext", "Name (3).ext", ...
fn with_suffix(p: &Path, n: u32) -> PathBuf {
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let name = match p.extension().and_then(|e| e.to_str()) {
        Some(e) => format!("{stem} ({n}).{e}"),
        None => format!("{stem} ({n})"),
    };
    p.with_file_name(name)
}

/// Build the preview. Reads metadata from each matching file but changes nothing.
pub fn plan_organize(
    opts: &OrganizeOptions,
    cancel: &AtomicBool,
    progress: impl Fn(u64, u64),
) -> Result<Vec<PlannedMove>, String> {
    if opts.roots.is_empty() {
        return Err("no folders selected".into());
    }
    if opts.destination.as_os_str().is_empty() {
        return Err("choose a destination folder".into());
    }
    for (group, t) in &opts.templates {
        validate_template(t).map_err(|e| format!("{} template: {e}", label_of(group)))?;
    }

    // Walk with the same folder rules as the duplicate scan.
    let mut files: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
    let mut seen = HashSet::new();
    for root in &opts.roots {
        if !root.is_dir() {
            return Err(format!("folder not found: {}", root.display()));
        }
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
        for entry in walker.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let ext = entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !opts.templates.contains_key(group_of(&ext)) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !opts.include_hidden && is_hidden(entry.path(), &meta) {
                continue;
            }
            if seen.insert(path_key(entry.path())) {
                files.push((entry.into_path(), meta));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let total = files.len() as u64;
    let mut planned_targets: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(files.len());
    for (n, (path, meta)) in files.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if n % 50 == 0 {
            progress(n as u64, total);
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let group = group_of(&ext);
        let modified = modified_ms(&meta);
        let facts = FileFacts {
            path: &path,
            ext: ext.clone(),
            group,
            modified_year: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| (1970 + d.as_secs() / 31_556_952).to_string()),
            md: read_metadata(&path),
        };
        let template = &opts.templates[group];
        let mut to = opts.destination.join(render(template, &facts));
        let from = path.to_string_lossy().into_owned();
        let mut status = MoveStatus::Ready;
        let mut note = None;

        if to == path {
            status = MoveStatus::AlreadyThere;
        } else if to.exists()
            && file_identity(&to).is_some()
            && file_identity(&to) == file_identity(&path)
        {
            // Same file under another spelling (e.g. only letter case differs): a rename.
            note = Some("only the letter case changes".into());
        } else {
            // Avoid clashing with an existing file or another planned move.
            let mut n = 1;
            loop {
                let key = path_key(&to);
                let exists = to.exists();
                if exists && n == 1 {
                    if let Ok(true) = same_contents(&path, &to) {
                        status = MoveStatus::Duplicate;
                        note = Some("an identical file is already there".into());
                        break;
                    }
                }
                if !exists && !planned_targets.contains(&key) {
                    break;
                }
                n += 1;
                let base = opts.destination.join(render(template, &facts));
                to = with_suffix(&base, n);
                note = Some("renamed to avoid a name clash".into());
            }
        }
        if status == MoveStatus::Ready {
            planned_targets.insert(path_key(&to));
        }
        out.push(PlannedMove {
            from,
            to: to.to_string_lossy().into_owned(),
            size: meta.len(),
            modified,
            status,
            note,
        });
    }
    progress(total, total);
    Ok(out)
}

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

fn volume_of(p: &Path) -> Option<String> {
    let id = file_identity(p)?;
    Some(id.split(':').next().unwrap_or(&id).to_string())
}

/// Move a file. Within one drive this is a rename. Across drives the data is copied under a
/// temporary name, verified byte by byte, renamed into place, and only then is the source removed.
pub(crate) fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    let dir = to.parent().ok_or("destination has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create folder: {e}"))?;
    let same_drive = volume_of(from).is_some() && volume_of(from) == volume_of(dir);
    move_file_inner(from, to, same_drive)
}

fn move_file_inner(from: &Path, to: &Path, same_drive: bool) -> Result<(), String> {
    let dir = to.parent().ok_or("destination has no folder")?;
    if same_drive {
        return std::fs::rename(from, to)
            .map_err(|e| format!("could not move (is the file open?): {e}"));
    }
    let name = to.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.tidyvault-{}.tmp", std::process::id()));
    let cleanup = |e: String| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    std::fs::copy(from, &tmp)
        .map_err(|e| cleanup(format!("could not copy (is the disk full?): {e}")))?;
    match same_contents(from, &tmp) {
        Ok(true) => {}
        Ok(false) => return Err(cleanup("copy did not verify; nothing was moved".into())),
        Err(e) => return Err(cleanup(format!("could not verify the copy: {e}"))),
    }
    std::fs::rename(&tmp, to).map_err(|e| cleanup(format!("could not place the copy: {e}")))?;
    if let Err(e) = std::fs::remove_file(from) {
        return Err(format!(
            "copied, but the original could not be removed: {e}"
        ));
    }
    Ok(())
}

/// Remove `dir` and its parents while they are empty, stopping at (and keeping) the roots.
fn remove_empty_dirs(mut dir: &Path, roots: &[PathBuf]) {
    loop {
        let under_root = roots
            .iter()
            .any(|r| dir.starts_with(r) && dir != r.as_path());
        if !under_root || std::fs::remove_dir(dir).is_err() {
            return; // remove_dir only succeeds on empty folders
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => return,
        }
    }
}

/// Perform confirmed moves. Each move is re-checked, then logged in the history.
pub fn apply_moves(
    moves: &[MoveRequest],
    cleanup_roots: &[PathBuf],
    cache: &mut Cache,
) -> Vec<crate::actions::ActionOutcome> {
    use crate::actions::ActionOutcome;
    let batch = crate::actions::now_ms();
    if let Err(e) = cache.check_writable() {
        let msg = format!("history is not writable, so nothing was changed: {e}");
        return moves
            .iter()
            .map(|m| ActionOutcome {
                path: m.from.clone(),
                ok: false,
                error: Some(msg.clone()),
            })
            .collect();
    }
    let mut outcomes = Vec::with_capacity(moves.len());
    for m in moves {
        let (from, to) = (Path::new(&m.from), Path::new(&m.to));
        let r = (|| {
            let meta = std::fs::metadata(from).map_err(|e| format!("file not found: {e}"))?;
            if meta.len() != m.size || (m.modified.is_some() && modified_ms(&meta) != m.modified) {
                return Err("file changed since the preview; preview again".to_string());
            }
            let same_file = to.exists()
                && file_identity(to).is_some()
                && file_identity(to) == file_identity(from);
            if to.exists() && !same_file {
                return Err("a file already exists at the destination".into());
            }
            move_file(from, to)
        })();
        let r = match r {
            Ok(()) => {
                let entry = LogEntry {
                    kind: ActionKind::Move,
                    path: &m.from,
                    other_path: Some(&m.to),
                    size: m.size,
                };
                let logged = cache.log_actions(batch, crate::actions::now_ms(), &[entry]);
                let _ = cache.rename_path(&m.from, &m.to);
                if let Some(dir) = from.parent() {
                    remove_empty_dirs(dir, cleanup_roots);
                }
                logged.map_err(|e| format!("moved, but could not be saved to History: {e}"))
            }
            Err(e) => Err(e),
        };
        outcomes.push(ActionOutcome {
            path: m.from.clone(),
            ok: r.is_ok(),
            error: r.err(),
        });
    }
    outcomes
}

/// Undo a logged move: put the file back where it was.
pub(crate) fn undo_move(from: &str, to: &str) -> Result<(), String> {
    let (from, to) = (Path::new(from), Path::new(to));
    if !to.exists() {
        return Err("the moved file is no longer at its new location".into());
    }
    let same_file = from.exists() && file_identity(from) == file_identity(to);
    if from.exists() && !same_file {
        return Err("a file already exists at the original location".into());
    }
    move_file(to, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(path: &Path, md: Metadata) -> FileFacts<'_> {
        let ext = path
            .extension()
            .unwrap()
            .to_str()
            .unwrap()
            .to_ascii_lowercase();
        FileFacts {
            path,
            group: group_of(&ext),
            ext,
            modified_year: Some("2024".into()),
            md,
        }
    }

    #[test]
    fn renders_templates_with_fallbacks() {
        let p = Path::new("/in/Dune.EPUB");
        let md = Metadata {
            title: Some("Dune".into()),
            author: Some("Frank Herbert".into()),
            ..Default::default()
        };
        let f = facts(p, md);
        assert_eq!(
            render("Ebooks/{first}/{author}/{title}.{ext}", &f),
            PathBuf::from("Ebooks/F/Frank Herbert/Dune.epub")
        );
        assert_eq!(
            render("{type}/{series|No Series}/{name}", &f),
            PathBuf::from("Ebooks/No Series/Dune.epub")
        );
        assert_eq!(
            render("{year}/{name}.{ext}", &f),
            PathBuf::from("Unknown Year/Dune.epub")
        );
        assert_eq!(
            render("{modified_year}/{name}.{ext}", &f),
            PathBuf::from("2024/Dune.epub")
        );
    }

    #[test]
    fn values_cannot_escape_or_break_paths() {
        let p = Path::new("/in/x.pdf");
        let md = Metadata {
            author: Some("AC/DC: Live?".into()),
            title: Some("..".into()),
            ..Default::default()
        };
        let r = render("{author}/{title}.{ext}", &facts(p, md));
        assert_eq!(r, PathBuf::from("AC DC Live/Unknown Title.pdf"));
    }

    #[test]
    fn sanitizes_windows_names() {
        assert_eq!(sanitize_component("CON"), "CON_");
        assert_eq!(sanitize_component("com1.txt"), "com1.txt_");
        assert_eq!(sanitize_component("Title. "), "Title");
        assert_eq!(sanitize_component("a<b>c"), "a b c");
        assert_eq!(sanitize_component(&"x".repeat(300)).len(), 120);
    }

    #[test]
    fn cross_drive_move_copies_verifies_then_removes() {
        let d = tempfile::tempdir().unwrap();
        let from = d.path().join("a.pdf");
        std::fs::write(&from, b"payload").unwrap();
        let to = d.path().join("other").join("b.pdf");
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        move_file_inner(&from, &to, false).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"payload");
        assert_eq!(
            std::fs::read_dir(to.parent().unwrap()).unwrap().count(),
            1,
            "no temp file left"
        );
    }

    #[test]
    fn validates_templates() {
        assert!(validate_template("Ebooks/{author}/{title}.{ext}").is_ok());
        assert!(validate_template("{author|Anonymous}/{name}").is_ok());
        assert!(validate_template("{writer}/{name}").is_err());
        assert!(validate_template("../{name}").is_err());
        assert!(validate_template("C:/x/{name}").is_err());
        assert!(validate_template("{name").is_err());
        assert!(validate_template("{series|{parent}}/{name}").is_ok());
        assert!(validate_template("{series|{bogus}}/{name}").is_err());
    }
}
