//! Similar files: likely the same book, comic, movie or audiobook, but not byte-identical.
//! For example the same book as PDF and EPUB, or the same movie in 720p and 1080p.
//!
//! Matching is by meaning, not by content: titles are read the same way Organize reads them
//! (embedded information first, then the file name), normalized, and compared. Authors and
//! years split a title into separate works when they clearly disagree. Results are only
//! suggestions; nothing is selected or removed automatically.
//!
//! Images, and comic covers that no title matched, are compared by how they look instead
//! (see [`crate::visual`]).

use crate::fileid::file_identity;
use crate::metadata::{FileMeta, MetaReader, MetaSource};
use crate::model::{Phase, Progress};
use crate::organize::category_of;
use crate::visual::{self, BkTree, Fingerprint};
use crate::walk::{path_key, walk_files, WalkOptions};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Kinds of files that can be matched.
pub const SIMILAR_CATEGORIES: &[&str] = &["ebooks", "comics", "video", "audio", "images"];

/// Largest allowed `picture_distance`: beyond this, unrelated pictures start to match.
pub const MAX_PICTURE_DISTANCE: u32 = 12;
/// Covers of one series share a layout, so covers must match more closely than images.
const MAX_COVER_DISTANCE: u32 = 4;
/// Inner pages must match as closely as covers: pages of one series share a layout too.
const MAX_PAGE_DISTANCE: u32 = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SimilarOptions {
    pub roots: Vec<PathBuf>,
    pub recursive: bool,
    /// Which of [`SIMILAR_CATEGORIES`] to look at. Empty = all of them.
    pub categories: Vec<String>,
    pub include_hidden: bool,
    /// Threads used to read file information.
    pub threads: usize,
    /// Also compare the covers of comics (CBZ) that no title matched.
    pub compare_covers: bool,
    /// How many of the 64 bits of two pictures' fingerprints may differ for them to match.
    pub picture_distance: u32,
    /// Also match pictures that are turned or mirrored copies of each other.
    pub match_turned: bool,
    /// Also compare a few inner pages of comics that neither title nor cover matched, to
    /// find copies with another cover (variant covers, rescans).
    pub compare_pages: bool,
}

impl Default for SimilarOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            recursive: true,
            categories: Vec::new(),
            include_hidden: false,
            threads: 2,
            compare_covers: true,
            picture_distance: 6,
            match_turned: true,
            compare_pages: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimilarFile {
    pub path: String,
    pub size: u64,
    pub modified: Option<i64>,
    /// Extension in upper case, e.g. `EPUB`.
    pub format: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub year: Option<u32>,
    /// Video quality read from the file name, e.g. `1080p BluRay`.
    pub quality: Option<String>,
    /// Some of the information came from inside the file rather than its name.
    pub from_tags: bool,
    pub file_id: Option<String>,
    /// Play length of a movie or audiobook, when its container says.
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Picture size in pixels (images; the cover for comics matched by look).
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// `path` is a folder of audiobook chapters, taken as one copy.
    #[serde(default)]
    pub folder: bool,
    /// Chapters in a folder.
    #[serde(default)]
    pub file_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimilarGroup {
    pub id: usize,
    pub category: String,
    /// What the files seem to be, e.g. `Dune Messiah · Frank Herbert`.
    pub label: String,
    /// Why they were matched, e.g. `same title and author`.
    pub reason: String,
    pub files: Vec<SimilarFile>,
    /// Index into `files` of the copy that looks best to keep (a hint only).
    pub suggested_keep: usize,
    pub total_bytes: u64,
    /// Bytes used by every file except the suggested one.
    pub extra_bytes: u64,
    /// The titles are close but not the same (a typo, or words in another order).
    #[serde(default)]
    pub fuzzy: bool,
    /// Matched by how the pictures (or comic covers) look, not by title.
    #[serde(default)]
    pub visual: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimilarResult {
    pub groups: Vec<SimilarGroup>,
    pub files_scanned: u64,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub errors: Vec<String>,
    pub error_count: u64,
    /// Sets left out because they were marked "not a match" earlier.
    #[serde(default)]
    pub hidden_sets: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SimilarError {
    #[error("no folders selected")]
    NoRoots,
    #[error("folder not found: {0}")]
    RootMissing(String),
    #[error("could not start worker threads: {0}")]
    ThreadPool(String),
}

// ---- Normalizing --------------------------------------------------------------------------

/// Words that say something about the copy, not the work.
const VIDEO_NOISE: &[&str] = &[
    "2160p",
    "1080p",
    "1080i",
    "720p",
    "576p",
    "480p",
    "4k",
    "uhd",
    "bluray",
    "bdrip",
    "brrip",
    "bdremux",
    "remux",
    "webrip",
    "webdl",
    "hdtv",
    "dvdrip",
    "dvdscr",
    "hdrip",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "xvid",
    "divx",
    "10bit",
    "hdr",
    "hdr10",
    "proper",
    "repack",
    "extended",
    "unrated",
    "remastered",
    "yify",
    "yts",
    "rarbg",
];
const BOOK_NOISE: &[&str] = &[
    "epub",
    "pdf",
    "mobi",
    "azw",
    "azw3",
    "djvu",
    "fb2",
    "ebook",
    "retail",
    "scan",
    "scanned",
    "ocr",
    "digital",
    "converted",
    "cbr",
    "cbz",
    "c2c",
];
const AUDIO_NOISE: &[&str] = &["unabridged", "audiobook", "mp3", "m4b", "kbps"];

fn noise_for(category: &str) -> &'static [&'static str] {
    match category {
        "video" => VIDEO_NOISE,
        "audio" => AUDIO_NOISE,
        _ => BOOK_NOISE,
    }
}

/// Lowercase and drop the most common accents, so `Café` and `Cafe` match.
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'č' | 'ć' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        c => c,
    }
}

/// Remove `(...)`, `[...]` and `{...}`, which hold years, groups and formats.
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Words of `s`, lowercased, accents folded, punctuation removed. `'` is dropped inside
/// words so `Ender's` and `Enders` match.
fn words(s: &str) -> Vec<String> {
    let s = strip_brackets(s).replace('&', " and ");
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars().flat_map(|c| c.to_lowercase()).map(fold) {
        if c.is_alphanumeric() {
            cur.push(c);
        } else if c == '\'' || c == '’' {
            // skip
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `s01e02`, `1x02`: an episode marker, returned as `s1e2`.
fn episode_of(word: &str) -> Option<String> {
    let b = word.as_bytes();
    let digits = |s: &[u8]| s.iter().all(u8::is_ascii_digit) && !s.is_empty() && s.len() <= 3;
    let num = |s: &[u8]| std::str::from_utf8(s).ok()?.parse::<u32>().ok();
    if b.first() == Some(&b's') {
        let e = b.iter().position(|&c| c == b'e')?;
        if digits(&b[1..e]) && digits(&b[e + 1..]) {
            return Some(format!("s{}e{}", num(&b[1..e])?, num(&b[e + 1..])?));
        }
    }
    if let Some(x) = b.iter().position(|&c| c == b'x') {
        if x <= 2 && digits(&b[..x]) && digits(&b[x + 1..]) && b.len() - x > 2 {
            return Some(format!("s{}e{}", num(&b[..x])?, num(&b[x + 1..])?));
        }
    }
    None
}

/// Title key: `The Lord of the Rings: The Two Towers (2002)` -> `lord of the rings the two towers`.
/// `category` picks which format words (`1080p`, `epub`, ...) are ignored.
pub fn title_key(title: &str, category: &str) -> String {
    let noise = noise_for(category);
    let mut w: Vec<String> = words(title)
        .into_iter()
        .filter(|w| !noise.contains(&w.as_str()) && episode_of(w).is_none())
        .collect();
    if w.len() > 1 && matches!(w[0].as_str(), "the" | "a" | "an") {
        w.remove(0);
    }
    w.join(" ")
}

/// Distinctive words of an author name (`Herbert, Frank` and `Frank Herbert` share them).
fn author_words(author: &str) -> HashSet<String> {
    words(author)
        .into_iter()
        .filter(|w| w.chars().count() >= 3 && !matches!(w.as_str(), "and" | "the"))
        .collect()
}

/// Issue or volume number: `012` -> `12`, `Vol. 01` -> `v1`.
fn number_key(n: &str) -> String {
    let lower = n.to_lowercase();
    let digits: String = lower.chars().filter(|c| c.is_ascii_digit()).collect();
    let num = digits.trim_start_matches('0');
    let num = if num.is_empty() && !digits.is_empty() {
        "0"
    } else {
        num
    };
    if lower.contains("vol") || lower.starts_with('v') {
        format!("v{num}")
    } else if num.is_empty() {
        lower.trim().to_string()
    } else {
        num.to_string()
    }
}

/// `1080p BluRay` from a movie's file name.
fn video_quality(stem: &str) -> Option<String> {
    let w = words(&stem.replace(['(', ')', '[', ']'], " "));
    let has = |t: &str| w.iter().any(|x| x == t);
    let res = if has("2160p") || has("4k") || has("uhd") {
        Some("2160p")
    } else if has("1080p") || has("1080i") {
        Some("1080p")
    } else if has("720p") {
        Some("720p")
    } else if has("576p") {
        Some("576p")
    } else if has("480p") {
        Some("480p")
    } else {
        None
    };
    let src = if has("remux") || has("bdremux") {
        Some("Remux")
    } else if has("bluray") || (has("blu") && has("ray")) || has("bdrip") || has("brrip") {
        Some("BluRay")
    } else if has("webdl") || (has("web") && has("dl")) {
        Some("WEB-DL")
    } else if has("webrip") || has("web") {
        Some("WEBRip")
    } else if has("hdtv") {
        Some("HDTV")
    } else if has("dvdrip") || has("dvd") {
        Some("DVD")
    } else {
        None
    };
    let parts: Vec<&str> = [res, src].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn resolution_rank(q: Option<&str>) -> u32 {
    let q = q.unwrap_or("");
    [
        ("2160p", 5),
        ("1080p", 4),
        ("720p", 3),
        ("576p", 2),
        ("480p", 1),
    ]
    .iter()
    .find(|(k, _)| q.contains(k))
    .map(|(_, r)| *r)
    .unwrap_or(0)
}

fn format_rank(category: &str, format: &str) -> u32 {
    let order: &[&str] = match category {
        "ebooks" => &["EPUB", "AZW3", "MOBI", "PDF"],
        "comics" => &["CBZ", "CBR", "CB7"],
        "audio" => &["M4B", "FLAC", "M4A", "MP3"],
        _ => &[],
    };
    order
        .iter()
        .position(|f| *f == format)
        .map(|p| (order.len() - p) as u32)
        .unwrap_or(0)
}

// ---- Matching -----------------------------------------------------------------------------

struct Item {
    file: SimilarFile,
    category: &'static str,
    /// The work: title (plus issue number or episode).
    key: String,
    authors: HashSet<String>,
}

/// Split one title's files into works. Files whose authors (or, for video, years) clearly
/// disagree are separated; files that don't say join the only work they could belong to.
fn split_by_detail(items: Vec<Item>) -> Vec<Vec<Item>> {
    let mut known: Vec<Vec<Item>> = Vec::new();
    let mut unknown: Vec<Item> = Vec::new();
    for it in items {
        let has_detail = if it.category == "video" {
            it.file.year.is_some()
        } else {
            !it.authors.is_empty()
        };
        if !has_detail {
            unknown.push(it);
            continue;
        }
        let fits = |c: &Vec<Item>| {
            c.iter().any(|o| {
                if it.category == "video" {
                    o.file
                        .year
                        .zip(it.file.year)
                        .is_some_and(|(a, b)| a.abs_diff(b) <= 1)
                } else {
                    !o.authors.is_disjoint(&it.authors)
                }
            })
        };
        match known.iter_mut().find(|c| fits(c)) {
            Some(c) => c.push(it),
            None => known.push(vec![it]),
        }
    }
    if known.len() == 1 {
        known[0].append(&mut unknown);
    } else if !unknown.is_empty() {
        known.push(unknown);
    }
    known
}

// ---- Close titles --------------------------------------------------------------------------

/// Words that must match exactly: numbers and roman numerals tell sequels and volumes apart
/// (`Saw II` / `Saw III`), so a one-letter difference there is never a typo.
fn numbering(title: &str) -> Vec<String> {
    let mut n: Vec<String> = title
        .split(' ')
        .filter(|w| w.chars().all(|c| c.is_ascii_digit()) || is_roman(w))
        .map(|w| w.trim_start_matches('0').to_string())
        .collect();
    n.sort();
    n
}

/// A roman numeral written the standard way (`xiii`, `xl`, `mcmlxxxiv`).
fn is_roman(w: &str) -> bool {
    const TABLE: &[(u32, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let value = |c: char| match c {
        'i' => 1,
        'v' => 5,
        'x' => 10,
        'l' => 50,
        'c' => 100,
        'd' => 500,
        'm' => 1000,
        _ => 0,
    };
    if w.is_empty() || w.len() > 15 || !w.chars().all(|c| value(c) > 0) {
        return false;
    }
    let vals: Vec<i64> = w.chars().map(value).collect();
    let mut n: i64 = 0;
    for (i, v) in vals.iter().enumerate() {
        if vals.get(i + 1).is_some_and(|next| next > v) {
            n -= v;
        } else {
            n += v;
        }
    }
    if !(1..=3999).contains(&n) {
        return false;
    }
    // Write it back the standard way; only an exact match counts (rules out "iiii", "vx").
    let mut rest = n as u32;
    let mut out = String::new();
    for (v, s) in TABLE {
        while rest >= *v {
            out.push_str(s);
            rest -= v;
        }
    }
    out == w
}

/// Edit distance (insert, delete, replace) between two short strings, stopping early once
/// it is above `max`.
fn edit_distance(a: &str, b: &str, max: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        if cur.iter().min().copied().unwrap_or(0) > max {
            return max + 1;
        }
        prev = cur;
    }
    prev[b.len()]
}

/// How many typos a title of this length may have and still match.
fn allowed_typos(len: usize) -> usize {
    match len {
        0..=5 => 0,
        6..=12 => 1,
        _ => 2,
    }
}

/// True if two title keys are the same work written slightly differently: the same words in
/// another order, or a typo or two in a longer title. Numbers must match exactly.
pub fn titles_close(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if numbering(a) != numbering(b) {
        return false;
    }
    let mut wa: Vec<&str> = a.split(' ').collect();
    let mut wb: Vec<&str> = b.split(' ').collect();
    wa.sort_unstable();
    wb.sort_unstable();
    if wa == wb {
        return true;
    }
    let max = allowed_typos(a.chars().count().min(b.chars().count()));
    max > 0 && edit_distance(a, b, max) <= max
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Group items by key, then merge groups whose titles are close (same category and the same
/// issue / episode part). Returns (category, a key, merged from several keys, items).
fn merge_close_keys(items: Vec<Item>) -> Vec<(&'static str, String, bool, Vec<Item>)> {
    let mut by_key: BTreeMap<(&'static str, String), Vec<Item>> = BTreeMap::new();
    for it in items {
        by_key
            .entry((it.category, it.key.clone()))
            .or_default()
            .push(it);
    }
    let keys: Vec<(&'static str, String)> = by_key.keys().cloned().collect();
    let split = |k: &str| -> (String, String) {
        match k.split_once('#') {
            Some((t, rest)) => (t.to_string(), rest.to_string()),
            None => (k.to_string(), String::new()),
        }
    };
    // Only compare keys that could match: same category, same issue/episode, same numbers,
    // and the same first three letters (typos at the very start are not caught).
    let mut buckets: HashMap<(&'static str, String, Vec<String>, String), Vec<usize>> =
        HashMap::new();
    let mut by_words: HashMap<(&'static str, String, String), Vec<usize>> = HashMap::new();
    for (i, (cat, key)) in keys.iter().enumerate() {
        let (title, rest) = split(key);
        let prefix: String = title.chars().take(3).collect();
        buckets
            .entry((cat, rest.clone(), numbering(&title), prefix))
            .or_default()
            .push(i);
        let mut words: Vec<&str> = title.split(' ').collect();
        words.sort_unstable();
        by_words
            .entry((cat, rest, words.join(" ")))
            .or_default()
            .push(i);
    }
    let mut parent: Vec<usize> = (0..keys.len()).collect();
    let union = |parent: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (find(parent, a), find(parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    };
    for idx in by_words.values() {
        for w in idx.windows(2) {
            union(&mut parent, w[0], w[1]);
        }
    }
    for idx in buckets.values() {
        if idx.len() < 2 || idx.len() > 5_000 {
            continue;
        }
        let titles: Vec<String> = idx.iter().map(|&i| split(&keys[i].1).0).collect();
        for x in 0..idx.len() {
            for y in x + 1..idx.len() {
                if titles_close(&titles[x], &titles[y]) {
                    union(&mut parent, idx[x], idx[y]);
                }
            }
        }
    }
    let mut merged: BTreeMap<usize, (bool, Vec<Item>)> = BTreeMap::new();
    for (i, items) in by_key.into_values().enumerate() {
        let root = find(&mut parent, i);
        let entry = merged.entry(root).or_insert((false, Vec::new()));
        if root != i {
            entry.0 = true;
        }
        entry.1.extend(items);
    }
    merged
        .into_iter()
        .map(|(root, (fuzzy, items))| (keys[root].0, keys[root].1.clone(), fuzzy, items))
        .collect()
}

/// Split a work whose files clearly differ in length (another cut, or another film with the
/// same name). Files without a known length join the only group there is.
fn split_by_duration(items: Vec<Item>, category: &str) -> Vec<Vec<Item>> {
    if !matches!(category, "video" | "audio") {
        return vec![items];
    }
    let (mut known, unknown): (Vec<Item>, Vec<Item>) = items
        .into_iter()
        .partition(|i| i.file.duration_ms.is_some());
    if known.len() < 2 {
        let mut all = known;
        all.extend(unknown);
        return vec![all];
    }
    known.sort_by_key(|i| i.file.duration_ms);
    let tolerance = |ms: u64| -> u64 {
        if category == "video" {
            (ms / 20).max(180_000) // 5 %, at least 3 minutes
        } else {
            (ms / 33).max(60_000) // 3 %, at least a minute
        }
    };
    let mut groups: Vec<Vec<Item>> = Vec::new();
    for it in known {
        let d = it.file.duration_ms.unwrap_or(0);
        match groups.last_mut() {
            Some(g) if d - g[0].file.duration_ms.unwrap_or(0) <= tolerance(d) => g.push(it),
            _ => groups.push(vec![it]),
        }
    }
    if groups.len() == 1 {
        groups[0].extend(unknown);
    } else if !unknown.is_empty() {
        groups.push(unknown);
    }
    groups
}

fn label_of(category: &str, f: &SimilarFile, number: Option<&str>) -> String {
    let title = f.title.clone().unwrap_or_default();
    match category {
        "video" => match f.year {
            Some(y) => format!("{title} ({y})"),
            None => title,
        },
        "comics" => match number {
            Some(n) if !n.is_empty() => format!("{title} #{n}"),
            _ => title,
        },
        _ => match &f.author {
            Some(a) => format!("{title} · {a}"),
            None => title,
        },
    }
}

fn reason_of(category: &str, files: &[&Item]) -> String {
    match category {
        "video" => {
            if files.iter().all(|i| i.file.year.is_some()) {
                "same title and year".into()
            } else {
                "same title".into()
            }
        }
        "comics" => "same series and issue".into(),
        _ => {
            if files.iter().all(|i| !i.authors.is_empty()) {
                "same title and author".into()
            } else {
                "same title".into()
            }
        }
    }
}

/// Index of the copy that looks best to keep: best quality for video, preferred format for
/// books, comics and audio; then the largest.
fn suggest_keep(category: &str, files: &[SimilarFile]) -> usize {
    if category == "images" {
        return (0..files.len())
            .max_by_key(|&i| {
                let f = &files[i];
                (
                    f.width.unwrap_or(0) as u64 * f.height.unwrap_or(0) as u64,
                    f.size,
                )
            })
            .unwrap_or(0);
    }
    (0..files.len())
        .max_by_key(|&i| {
            let f = &files[i];
            (
                resolution_rank(f.quality.as_deref()),
                format_rank(category, &f.format),
                f.from_tags,
                f.size,
            )
        })
        .unwrap_or(0)
}

const MAX_ERRORS_KEPT: usize = 50;

/// Find groups of files that are probably the same work. Reads files; changes nothing.
pub fn find_similar<F>(
    opts: &SimilarOptions,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<SimilarResult, SimilarError>
where
    F: Fn(&Progress) + Sync,
{
    find_similar_cached(opts, None, cancel, on_progress)
}

/// [`find_similar`] that reuses (and stores) file information in `cache`.
pub fn find_similar_cached<F>(
    opts: &SimilarOptions,
    mut cache: Option<&mut crate::cache::Cache>,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<SimilarResult, SimilarError>
where
    F: Fn(&Progress) + Sync,
{
    let started = Instant::now();
    if opts.roots.is_empty() {
        return Err(SimilarError::NoRoots);
    }
    for r in &opts.roots {
        if !r.is_dir() {
            return Err(SimilarError::RootMissing(r.display().to_string()));
        }
    }
    let cats: Vec<&'static str> = SIMILAR_CATEGORIES
        .iter()
        .copied()
        .filter(|c| opts.categories.is_empty() || opts.categories.iter().any(|o| o == c))
        .collect();
    let extensions: Vec<String> = crate::filters::EXTENSION_GROUPS
        .iter()
        .filter(|g| cats.contains(&g.id))
        .flat_map(|g| g.extensions.iter().map(|e| e.to_string()))
        .collect();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.threads.clamp(1, 16))
        .build()
        .map_err(|e| SimilarError::ThreadPool(e.to_string()))?;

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

    let mut result = SimilarResult::default();
    let push_error = |result: &mut SimilarResult, msg: String| {
        result.error_count += 1;
        if result.errors.len() < MAX_ERRORS_KEPT {
            result.errors.push(msg);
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
        let mut walk_errors = Vec::new();
        let (files, cancelled) = walk_files(
            &WalkOptions {
                roots: &opts.roots,
                recursive: opts.recursive,
                extensions: &extensions,
                include_hidden: opts.include_hidden,
            },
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
            push_error(&mut result, e);
        }
        result.files_scanned = files.len() as u64;
        result.cancelled = cancelled;

        // Audio: whole audiobooks in one file (M4B, or the only audio file in its folder),
        // and folders of chapters taken as one book (see `folder_item`). Chapters are never
        // matched one by one, which would pair every chapter with every other.
        let mut audio_per_dir: HashMap<String, usize> = HashMap::new();
        let mut chapters: BTreeMap<String, (PathBuf, Vec<&crate::walk::Found>)> = BTreeMap::new();
        let mut single_books: HashSet<String> = HashSet::new();
        // The folder of the book a file belongs to: its own folder, or above that when it
        // sits in a disc folder (`CD1`, `Disc 2`) inside the searched folders.
        let book_dir = |p: &Path| -> Option<PathBuf> {
            let d = p.parent()?;
            let disc = d
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(crate::walk::is_disc_name);
            if disc && !opts.roots.iter().any(|r| r == d) {
                if let Some(b) = d.parent() {
                    if opts.roots.iter().any(|r| b.starts_with(r)) {
                        return Some(b.to_path_buf());
                    }
                }
            }
            Some(d.to_path_buf())
        };
        for f in &files {
            if category_of(&f.path) == "audio" {
                if let Some(p) = book_dir(&f.path) {
                    let p = p.as_path();
                    let k = path_key(p);
                    *audio_per_dir.entry(k.clone()).or_default() += 1;
                    let ext = f
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ext == "m4b" || ext == "aax" {
                        single_books.insert(k.clone());
                    }
                    chapters
                        .entry(k)
                        .or_insert_with(|| (p.to_path_buf(), Vec::new()))
                        .1
                        .push(f);
                }
            }
        }
        // A folder of chapters: two or more audio files and no M4B (a folder of M4Bs holds
        // separate books).
        let chapters: Vec<(PathBuf, Vec<&crate::walk::Found>)> = if cats.contains(&"audio") {
            chapters
                .into_iter()
                .filter(|(k, (_, list))| list.len() >= 2 && !single_books.contains(k))
                .map(|(_, v)| v)
                .collect()
        } else {
            Vec::new()
        };
        let wanted = |p: &Path| -> Option<&'static str> {
            let c = category_of(p);
            if !cats.contains(&c) {
                return None;
            }
            if c == "audio" {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let alone = book_dir(p)
                    .map(|d| audio_per_dir.get(&path_key(&d)).copied().unwrap_or(0) == 1)
                    .unwrap_or(false);
                if !(ext == "m4b" || ext == "aax" || alone) {
                    return None;
                }
            }
            if c == "images" && !visual::is_picture_name(&p.to_string_lossy()) {
                return None;
            }
            Some(c)
        };
        let covers = opts.compare_covers && cats.contains(&"comics");
        let picture_files: Vec<&crate::walk::Found> = files
            .iter()
            .filter(|f| match wanted(&f.path) {
                Some("images") => true,
                Some("comics") => covers,
                _ => false,
            })
            .collect();
        let by_title = |p: &Path| wanted(p).filter(|c| *c != "images");

        // ---- 2. Read titles ------------------------------------------------------------
        *phase.lock().unwrap() = Phase::Indexing;
        total_n.store(
            (files.len() + picture_files.len()) as u64,
            Ordering::Relaxed,
        );
        let mut wanted_files: Vec<(&Path, u64, Option<i64>, &str)> = files
            .iter()
            .filter_map(|f| Some((f.path.as_path(), f.size, f.modified, by_title(&f.path)?)))
            .collect();
        wanted_files.extend(
            chapters
                .iter()
                .flat_map(|(_, list)| list.iter())
                .map(|f| (f.path.as_path(), f.size, f.modified, "audio")),
        );
        let reader = MetaReader::new(cache.as_deref(), &wanted_files);
        let mut items: Vec<Item> = if result.cancelled {
            Vec::new()
        } else {
            pool.install(|| {
                files
                    .par_iter()
                    .filter_map(|f| {
                        if cancel.load(Ordering::Relaxed) {
                            return None;
                        }
                        let d = done_n.fetch_add(1, Ordering::Relaxed);
                        if d.is_multiple_of(64) {
                            if let Ok(mut c) = current.try_lock() {
                                *c = Some(f.path.display().to_string());
                            }
                        }
                        let category = by_title(&f.path)?;
                        let meta: FileMeta = reader.read(&f.path, f.size, f.modified, category);
                        let stem = f.path.file_stem()?.to_string_lossy().into_owned();
                        make_item(f, category, &stem, meta)
                    })
                    .collect()
            })
        };
        if !result.cancelled && !cancel.load(Ordering::Relaxed) {
            let folders: Vec<Item> = pool.install(|| {
                chapters
                    .par_iter()
                    .filter_map(|(dir, list)| {
                        if cancel.load(Ordering::Relaxed) {
                            return None;
                        }
                        let metas: Vec<FileMeta> = list
                            .iter()
                            .map(|f| reader.read(&f.path, f.size, f.modified, "audio"))
                            .collect();
                        folder_item(dir, list, &metas)
                    })
                    .collect()
            });
            items.extend(folders);
        }
        reader.finish(cache.as_deref_mut());

        // ---- 2b. Fingerprint pictures and comic covers ---------------------------------
        let prints: Vec<(&crate::walk::Found, Fingerprint)> =
            if result.cancelled || cancel.load(Ordering::Relaxed) {
                Vec::new()
            } else {
                // Images and comic covers are cached under their own versions.
                let is_cover = |f: &crate::walk::Found| category_of(&f.path) == "comics";
                let keys = |cover: bool| -> Vec<(&str, u64, i64)> {
                    picture_files
                        .iter()
                        .filter(|f| is_cover(f) == cover)
                        .filter_map(|f| Some((f.path.to_str()?, f.size, f.modified?)))
                        .collect()
                };
                let mut known = HashMap::new();
                if let Some(c) = cache.as_deref() {
                    for (cover, version) in [
                        (false, visual::FINGERPRINT_VERSION),
                        (true, visual::COVER_VERSION),
                    ] {
                        if let Ok(m) = c.cached_fingerprints(&keys(cover), version) {
                            known.extend(m);
                        }
                    }
                }
                let fresh: Mutex<Vec<(bool, crate::cache::PrintRow)>> = Mutex::new(Vec::new());
                let out = pool.install(|| {
                    picture_files
                        .par_iter()
                        .filter_map(|f| {
                            if cancel.load(Ordering::Relaxed) {
                                return None;
                            }
                            let d = done_n.fetch_add(1, Ordering::Relaxed);
                            if d.is_multiple_of(16) {
                                if let Ok(mut c) = current.try_lock() {
                                    *c = Some(f.path.display().to_string());
                                }
                            }
                            let key = f.path.to_string_lossy();
                            let print = match known.get(key.as_ref()) {
                                Some(p) => *p,
                                None => {
                                    let cover = is_cover(f);
                                    let p = if cover {
                                        visual::fingerprint_comic_cover(&f.path)
                                    } else {
                                        visual::fingerprint_file(&f.path)
                                    };
                                    if let (Some(m), Ok(mut rows)) = (f.modified, fresh.lock()) {
                                        rows.push((cover, (key.into_owned(), f.size, m, p)));
                                    }
                                    p
                                }
                            };
                            Some((*f, print?))
                        })
                        .collect()
                });
                if let (Some(c), Ok(rows)) = (cache.as_mut(), fresh.into_inner()) {
                    let (covers, images): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.0);
                    for (rows, version) in [
                        (images, visual::FINGERPRINT_VERSION),
                        (covers, visual::COVER_VERSION),
                    ] {
                        let rows: Vec<crate::cache::PrintRow> =
                            rows.into_iter().map(|(_, r)| r).collect();
                        if !rows.is_empty() {
                            let _ = c.store_fingerprints(&rows, version);
                        }
                    }
                }
                out
            };
        if cancel.load(Ordering::Relaxed) {
            result.cancelled = true;
        }

        // ---- 3. Group ------------------------------------------------------------------
        if !result.cancelled {
            *phase.lock().unwrap() = Phase::Grouping;
            // Comics as read by title, for labelling covers matched by look.
            let comic_files: HashMap<String, SimilarFile> = items
                .iter()
                .filter(|i| i.category == "comics")
                .map(|i| (i.file.path.clone(), i.file.clone()))
                .collect();
            for (category, key, fuzzy, items) in merge_close_keys(items) {
                if items.len() < 2 {
                    continue;
                }
                let works: Vec<Vec<Item>> = split_by_detail(items)
                    .into_iter()
                    .flat_map(|w| split_by_duration(w, category))
                    .collect();
                for work in works {
                    if distinct_copies(work.iter().map(|i| &i.file)) < 2 {
                        continue;
                    }
                    let refs: Vec<&Item> = work.iter().collect();
                    let mut reason = reason_of(category, &refs);
                    let distinct_keys: HashSet<&str> =
                        refs.iter().map(|i| i.key.as_str()).collect();
                    let fuzzy = fuzzy && distinct_keys.len() > 1;
                    if fuzzy {
                        reason = reason.replacen("same title", "similar title", 1);
                    }
                    if matches!(category, "video" | "audio")
                        && refs.iter().all(|i| i.file.duration_ms.is_some())
                    {
                        reason.push_str(", same length");
                    }
                    let number = (category == "comics")
                        .then(|| work[0].key.rsplit_once('#').map(|(_, n)| n.to_string()))
                        .flatten();
                    let mut files: Vec<SimilarFile> = work.into_iter().map(|i| i.file).collect();
                    files.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
                    let keep = suggest_keep(category, &files);
                    let total: u64 = files.iter().map(|f| f.size).sum();
                    let label_src = files
                        .iter()
                        .find(|f| f.from_tags && f.title.is_some())
                        .unwrap_or(&files[keep]);
                    let mut label = label_of(category, label_src, number.as_deref());
                    if let Some((_, ep)) = key.rsplit_once("#s").filter(|_| category == "video") {
                        label = format!("{label} · S{}", ep.to_uppercase());
                    }
                    result.groups.push(SimilarGroup {
                        id: 0,
                        category: category.to_string(),
                        label,
                        reason,
                        extra_bytes: total - files[keep].size,
                        total_bytes: total,
                        suggested_keep: keep,
                        files,
                        fuzzy,
                        visual: false,
                    });
                }
            }

            // Pictures, and comic covers whose titles matched nothing.
            let in_title_groups: HashSet<String> = result
                .groups
                .iter()
                .flat_map(|g| g.files.iter().map(|f| f.path.clone()))
                .collect();
            let max = opts.picture_distance.min(MAX_PICTURE_DISTANCE);
            let (mut images, mut comics) = (Vec::new(), Vec::new());
            for (f, print) in prints {
                let path = f.path.to_string_lossy().into_owned();
                if category_of(&f.path) == "comics" {
                    if in_title_groups.contains(&path) {
                        continue;
                    }
                    let mut file = comic_files
                        .get(&path)
                        .cloned()
                        .unwrap_or_else(|| plain_file(f));
                    file.width = Some(print.width);
                    file.height = Some(print.height);
                    comics.push((file, print));
                } else {
                    let mut file = plain_file(f);
                    file.width = Some(print.width);
                    file.height = Some(print.height);
                    file.quality = Some(format!("{} × {}", print.width, print.height));
                    images.push((file, print));
                }
            }
            for (category, list, max) in [
                ("images", images, max),
                ("comics", comics, max.min(MAX_COVER_DISTANCE)),
            ] {
                // Covers are never stored on their side.
                let turns = category == "images" && opts.match_turned;
                for members in group_by_look(list, max, turns) {
                    if distinct_copies(members.iter().map(|m| &m.file)) < 2 {
                        continue;
                    }
                    result.groups.push(look_group(category, members));
                }
            }

            // Comics nothing matched yet: compare a few inner pages.
            if opts.compare_pages && cats.contains(&"comics") && !cancel.load(Ordering::Relaxed) {
                let grouped: HashSet<String> = result
                    .groups
                    .iter()
                    .flat_map(|g| g.files.iter().map(|f| f.path.clone()))
                    .collect();
                let left: Vec<&crate::walk::Found> = files
                    .iter()
                    .filter(|f| {
                        wanted(&f.path) == Some("comics")
                            && !grouped.contains(f.path.to_string_lossy().as_ref())
                    })
                    .collect();
                let paged = page_prints(&left, cache.as_deref_mut(), &pool, cancel);
                let list: Vec<(SimilarFile, visual::PagePrints)> = paged
                    .into_iter()
                    .map(|(f, p)| {
                        let path = f.path.to_string_lossy().into_owned();
                        let file = comic_files
                            .get(&path)
                            .cloned()
                            .unwrap_or_else(|| plain_file(f));
                        (file, p)
                    })
                    .collect();
                for files in group_by_pages(list) {
                    if distinct_copies(files.iter()) < 2 {
                        continue;
                    }
                    result.groups.push(pages_group(files));
                }
            }

            // Sets the user said are not copies stay hidden.
            if let Some(c) = cache.as_deref() {
                let before = result.groups.len();
                result.groups.retain(|g| {
                    let paths: Vec<String> = g.files.iter().map(|f| f.path.clone()).collect();
                    !c.is_dismissed_set(&paths).unwrap_or(false)
                });
                result.hidden_sets = (before - result.groups.len()) as u64;
            }
            result.groups.sort_by(|a, b| {
                b.extra_bytes
                    .cmp(&a.extra_bytes)
                    .then(a.label.cmp(&b.label))
            });
            for (i, g) in result.groups.iter_mut().enumerate() {
                g.id = i;
            }
        }
        *phase.lock().unwrap() = Phase::Done;
        finished.store(true, Ordering::Relaxed);
    });
    result.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(result)
}

/// Inner-page fingerprints of `comics`, from the cache where they haven't changed.
fn page_prints<'a>(
    comics: &[&'a crate::walk::Found],
    cache: Option<&mut crate::cache::Cache>,
    pool: &rayon::ThreadPool,
    cancel: &AtomicBool,
) -> Vec<(&'a crate::walk::Found, visual::PagePrints)> {
    let keys: Vec<(&str, u64, i64)> = comics
        .iter()
        .filter_map(|f| Some((f.path.to_str()?, f.size, f.modified?)))
        .collect();
    let known = cache
        .as_deref()
        .and_then(|c| c.cached_page_prints(&keys).ok())
        .unwrap_or_default();
    let fresh: Mutex<Vec<crate::cache::PagesRow>> = Mutex::new(Vec::new());
    let out = pool.install(|| {
        comics
            .par_iter()
            .filter_map(|f| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let key = f.path.to_string_lossy();
                let prints = match known.get(key.as_ref()) {
                    Some(p) => p.clone(),
                    None => {
                        let p = visual::fingerprint_comic_pages(&f.path);
                        if let (Some(m), Ok(mut rows)) = (f.modified, fresh.lock()) {
                            rows.push((key.into_owned(), f.size, m, p.clone()));
                        }
                        p
                    }
                };
                Some((*f, prints?))
            })
            .collect()
    });
    if let (Some(c), Ok(rows)) = (cache, fresh.into_inner()) {
        if !rows.is_empty() {
            let _ = c.store_page_prints(&rows);
        }
    }
    out
}

/// Comics whose inner pages match, each set seeded by one comic in path order and holding
/// only comics that match the seed both ways, so sets don't chain.
fn group_by_pages(mut list: Vec<(SimilarFile, visual::PagePrints)>) -> Vec<Vec<SimilarFile>> {
    list.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    let index: Vec<(u64, usize)> = list
        .iter()
        .enumerate()
        .flat_map(|(i, (_, p))| p.around[0].iter().map(move |h| (*h, i)))
        .collect();
    let tree = visual::BkTree::new(&index);
    let mut taken = vec![false; list.len()];
    let mut out = Vec::new();
    for i in 0..list.len() {
        if taken[i] {
            continue;
        }
        let Some(center) = list[i].1.centers[0] else {
            continue;
        };
        let mut near: Vec<usize> = tree
            .within(center, MAX_PAGE_DISTANCE)
            .into_iter()
            .map(|(j, _)| j)
            .filter(|j| *j != i && !taken[*j])
            .filter(|j| {
                list[i].1.matches(&list[*j].1, MAX_PAGE_DISTANCE)
                    && list[*j].1.matches(&list[i].1, MAX_PAGE_DISTANCE)
            })
            .collect();
        near.sort_unstable();
        near.dedup();
        if near.is_empty() {
            continue;
        }
        taken[i] = true;
        let mut set = vec![list[i].0.clone()];
        for j in near {
            taken[j] = true;
            set.push(list[j].0.clone());
        }
        out.push(set);
    }
    out
}

fn pages_group(mut files: Vec<SimilarFile>) -> SimilarGroup {
    files.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    let keep = suggest_keep("comics", &files);
    let total: u64 = files.iter().map(|f| f.size).sum();
    SimilarGroup {
        id: 0,
        category: "comics".to_string(),
        label: label_of("comics", &files[keep], None),
        reason: "same inside pages, other cover".to_string(),
        extra_bytes: total - files[keep].size,
        total_bytes: total,
        suggested_keep: keep,
        files,
        // The covers differ: worth a look before removing anything.
        fuzzy: true,
        visual: true,
    }
}

/// A folder of audiobook chapters as one copy of a book. Its title and author are the ones
/// most of its chapters carry in their tags (the album), else read from the folder's name;
/// its length is the sum of the chapters'. Chapters may sit in disc subfolders (`CD1`,
/// `Disc 2`). Folders that hold other folders are left out, since removing one would take
/// those too.
fn folder_item(dir: &Path, chapters: &[&crate::walk::Found], metas: &[FileMeta]) -> Option<Item> {
    let stats = crate::walk::folder_stats(dir)?;
    if stats.has_subfolders {
        return None;
    }
    // A value most chapters share (at least two, and half of them): an album or author.
    // Per-track titles all differ, so they never become the book's title.
    let chapters_n = metas.len();
    let most_common = |values: Vec<String>| -> Option<String> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for v in values {
            *counts.entry(v).or_default() += 1;
        }
        counts
            .into_iter()
            .max_by_key(|(_, n)| *n)
            .filter(|(_, n)| *n >= 2 && n * 2 >= chapters_n)
            .map(|(v, _)| v)
    };
    let tagged: Vec<&FileMeta> = metas
        .iter()
        .filter(|m| m.source == MetaSource::Tags)
        .collect();
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let from_name = crate::metadata::parse_name(&name, "audio");
    let title = most_common(
        tagged
            .iter()
            .filter_map(|m| m.title.as_deref())
            .map(|t| crate::walk::strip_disc(t).to_string())
            .collect(),
    )
    .or(from_name.title.clone())
    .unwrap_or_else(|| name.clone());
    let author =
        most_common(tagged.iter().filter_map(|m| m.author.clone()).collect()).or(from_name.author);
    let year = tagged.iter().find_map(|m| m.year).or(from_name.year);
    let duration_ms = metas
        .iter()
        .map(|m| m.duration_ms)
        .sum::<Option<u64>>()
        .filter(|d| *d > 0);
    let key = title_key(&title, "audio");
    if key.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        return None;
    }
    let format = chapters
        .first()?
        .path
        .extension()
        .map(|e| e.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    Some(Item {
        file: SimilarFile {
            path: dir.to_string_lossy().into_owned(),
            size: stats.size,
            modified: stats.modified,
            format,
            title: Some(title),
            author: author.clone(),
            year,
            quality: None,
            from_tags: !tagged.is_empty(),
            file_id: None,
            duration_ms,
            width: None,
            height: None,
            folder: true,
            file_count: Some(chapters.len() as u32),
        },
        category: "audio",
        key,
        authors: author.as_deref().map(author_words).unwrap_or_default(),
    })
}

/// How many separate copies: hard links of one file count once.
fn distinct_copies<'a>(files: impl Iterator<Item = &'a SimilarFile>) -> usize {
    let mut ids = HashSet::new();
    files
        .filter(|f| {
            ids.insert(
                f.file_id
                    .clone()
                    .unwrap_or_else(|| path_key(Path::new(&f.path))),
            )
        })
        .count()
}

/// A file described by its name only.
fn plain_file(f: &crate::walk::Found) -> SimilarFile {
    SimilarFile {
        path: f.path.to_string_lossy().into_owned(),
        size: f.size,
        modified: f.modified,
        format: f
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .unwrap_or_default(),
        title: f.path.file_stem().map(|s| s.to_string_lossy().into_owned()),
        author: None,
        year: None,
        quality: None,
        from_tags: false,
        file_id: file_identity(&f.path),
        duration_ms: None,
        width: None,
        height: None,
        folder: false,
        file_count: None,
    }
}

/// Pictures this close in shape (width / height) can be the same picture.
fn same_shape(a: (u32, u32), b: (u32, u32)) -> bool {
    if a.0 == 0 || a.1 == 0 || b.0 == 0 || b.1 == 0 {
        return true;
    }
    let ra = a.0 as f64 / a.1 as f64;
    let rb = b.0 as f64 / b.1 as f64;
    (ra / rb - 1.0).abs() <= 0.12
}

/// One picture in a set found by look.
struct LookMember {
    file: SimilarFile,
    /// Bits that differ from the set's first picture.
    distance: u32,
    /// It matches the first picture only once turned or mirrored.
    turned: bool,
}

/// Sets of pictures that look alike: each set is one picture (the first by path) and every
/// not yet matched picture within `max` bits of it, so sets never chain into each other.
/// With `turns`, pictures that match once turned or mirrored count too.
fn group_by_look(
    mut list: Vec<(SimilarFile, Fingerprint)>,
    max: u32,
    turns: bool,
) -> Vec<Vec<LookMember>> {
    list.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    let tree = BkTree::new(
        &list
            .iter()
            .enumerate()
            .map(|(i, (_, p))| (p.hash, i))
            .collect::<Vec<_>>(),
    );
    let mut taken = vec![false; list.len()];
    let mut sets = Vec::new();
    for i in 0..list.len() {
        if taken[i] {
            continue;
        }
        let seed = list[i].1;
        // Best match per picture: (distance, turned).
        let mut best: BTreeMap<usize, (u32, bool)> = BTreeMap::new();
        for k in 0..if turns { visual::TURNS } else { 1 } {
            let hash = if k == 0 { seed.hash } else { seed.turned(k) };
            let sides = if visual::turn_swaps_sides(k) {
                (seed.height, seed.width)
            } else {
                (seed.width, seed.height)
            };
            for (j, d) in tree.within(hash, max) {
                let p = &list[j].1;
                if taken[j] || !same_shape(sides, (p.width, p.height)) {
                    continue;
                }
                let e = best.entry(j).or_insert((d, k != 0));
                if d < e.0 {
                    *e = (d, k != 0);
                }
            }
        }
        for &j in best.keys() {
            taken[j] = true;
        }
        if best.len() >= 2 {
            sets.push(best);
        }
    }
    let mut slots: Vec<Option<SimilarFile>> = list.into_iter().map(|(f, _)| Some(f)).collect();
    sets.into_iter()
        .map(|best| {
            best.into_iter()
                .filter_map(|(j, (distance, turned))| {
                    Some(LookMember {
                        file: slots[j].take()?,
                        distance,
                        turned,
                    })
                })
                .collect()
        })
        .collect()
}

fn look_group(category: &str, members: Vec<LookMember>) -> SimilarGroup {
    let furthest = members.iter().map(|m| m.distance).max().unwrap_or(0);
    let turned = members.iter().any(|m| m.turned);
    let mut files: Vec<SimilarFile> = members.into_iter().map(|m| m.file).collect();
    files.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    let keep = suggest_keep(category, &files);
    let total: u64 = files.iter().map(|f| f.size).sum();
    let same_size = files
        .iter()
        .all(|f| (f.width, f.height) == (files[0].width, files[0].height));
    let reason = match (category, furthest) {
        ("comics", 0) => "same cover",
        ("comics", _) => "covers look alike",
        _ if turned => "same picture, turned or mirrored",
        (_, 0) if same_size => "same picture",
        (_, 0) => "same picture, other size",
        _ => "pictures look alike",
    };
    let label = if category == "comics" {
        label_of(category, &files[keep], None)
    } else {
        files[keep].title.clone().unwrap_or_default()
    };
    SimilarGroup {
        id: 0,
        category: category.to_string(),
        label,
        reason: reason.to_string(),
        extra_bytes: total - files[keep].size,
        total_bytes: total,
        suggested_keep: keep,
        files,
        // Several bits differ: worth a look before removing anything.
        fuzzy: furthest > 3,
        visual: true,
    }
}

fn make_item(
    f: &crate::walk::Found,
    category: &'static str,
    stem: &str,
    meta: FileMeta,
) -> Option<Item> {
    let format = f
        .path
        .extension()
        .map(|e| e.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    let (base, number) = match category {
        "comics" => (
            meta.series.clone().or_else(|| meta.title.clone()),
            meta.number.as_deref().map(number_key),
        ),
        _ => (meta.title.clone(), None),
    };
    let mut base = base.unwrap_or_else(|| stem.to_string());
    // TV episodes: the show is the part of the name before `S01E02`; release titles after it
    // vary between copies.
    let mut episode = None;
    if category == "video" {
        let parts: Vec<&str> = stem
            .split(|c: char| !c.is_alphanumeric() && c != '\'')
            .filter(|w| !w.is_empty())
            .collect();
        if let Some((i, ep)) = parts
            .iter()
            .enumerate()
            .find_map(|(i, w)| episode_of(&w.to_lowercase()).map(|e| (i, e)))
        {
            if i > 0 {
                base = parts[..i].join(" ");
            }
            episode = Some(ep);
        }
    }
    let mut key = title_key(&base, category);
    // A title must say something: skip keys such as "01" or "x".
    if key.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        return None;
    }
    if let Some(n) = number.filter(|n| !n.is_empty()) {
        key = format!("{key}#{n}");
    }
    if let Some(ep) = &episode {
        key = format!("{key}#{ep}");
    }
    let authors = meta.author.as_deref().map(author_words).unwrap_or_default();
    Some(Item {
        file: SimilarFile {
            path: f.path.to_string_lossy().into_owned(),
            size: f.size,
            modified: f.modified,
            format,
            title: Some(base),
            author: meta.author.clone(),
            year: meta.year,
            quality: (category == "video").then(|| video_quality(stem)).flatten(),
            from_tags: meta.source == MetaSource::Tags,
            file_id: file_identity(&f.path),
            duration_ms: meta.duration_ms,
            width: None,
            height: None,
            folder: false,
            file_count: None,
        },
        category,
        key,
        authors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_keys() {
        assert_eq!(title_key("Dune: Messiah", "ebooks"), "dune messiah");
        assert_eq!(title_key("Dune Messiah", "ebooks"), "dune messiah");
        assert_eq!(title_key("The Martian (2015) [1080p]", "video"), "martian");
        assert_eq!(title_key("Ender's Game", "ebooks"), "enders game");
        assert_eq!(
            title_key("Café & Cigarettes", "ebooks"),
            "cafe and cigarettes"
        );
        assert_eq!(title_key("The", "ebooks"), "the");
        assert_eq!(title_key("Arrival 1080p BluRay x264", "video"), "arrival");
    }

    #[test]
    fn numbers_and_episodes() {
        assert_eq!(number_key("012"), "12");
        assert_eq!(number_key("12"), "12");
        assert_eq!(number_key("Vol 01"), "v1");
        assert_eq!(number_key("000"), "0");
        assert_eq!(episode_of("s01e02").as_deref(), Some("s1e2"));
        assert_eq!(episode_of("1x02").as_deref(), Some("s1e2"));
        assert_eq!(episode_of("sea"), None);
        assert_eq!(episode_of("1080p"), None);
        assert_eq!(episode_of("2x"), None);
    }

    #[test]
    fn close_titles() {
        assert!(titles_close("shawshank redemption", "shawshank redemtion"));
        assert!(titles_close("dune messiah", "messiah dune"));
        assert!(titles_close(
            "girl with the dragon tattoo",
            "girl with the dragon tatoo"
        ));
        assert!(!titles_close("saw ii", "saw iii"));
        assert!(!titles_close("story volume xiii", "story volume xii"));
        assert!(!titles_close("chapter xl", "chapter xli"));
        assert!(is_roman("xiii") && is_roman("mcmlxxxiv"));
        assert!(!is_roman("iiii") && !is_roman("vx") && !is_roman("dune"));
        assert!(!titles_close("rocky 2", "rocky 3"));
        assert!(!titles_close("dune", "june"));
        assert!(!titles_close("the hobbit", "the habit and more"));
        assert_eq!(edit_distance("kitten", "sitting", 5), 3);
        assert_eq!(edit_distance("abc", "abcdefgh", 2), 3);
    }

    #[test]
    fn qualities() {
        assert_eq!(
            video_quality("Arrival.2016.1080p.BluRay.x264").as_deref(),
            Some("1080p BluRay")
        );
        assert_eq!(
            video_quality("Arrival (2016) [720p] WEB-DL").as_deref(),
            Some("720p WEB-DL")
        );
        assert_eq!(video_quality("Arrival 2016").as_deref(), None);
        assert!(resolution_rank(Some("2160p Remux")) > resolution_rank(Some("1080p")));
    }

    #[test]
    fn folder_titles_come_from_shared_tags_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Frank Herbert - Dune");
        std::fs::create_dir(&dir).unwrap();
        let mut found = Vec::new();
        for n in ["01.mp3", "02.mp3", "03.mp3"] {
            std::fs::write(dir.join(n), b"x").unwrap();
            found.push(crate::walk::Found {
                path: dir.join(n),
                size: 1,
                modified: None,
            });
        }
        let refs: Vec<&crate::walk::Found> = found.iter().collect();
        let tag = |title: &str| FileMeta {
            title: Some(title.into()),
            author: Some("Frank Herbert".into()),
            source: MetaSource::Tags,
            ..Default::default()
        };
        // Every chapter has its own track title: the folder name gives the book's title.
        let metas = vec![tag("Prologue"), tag("Arrakis"), tag("The Desert")];
        let item = folder_item(&dir, &refs, &metas).unwrap();
        assert_eq!(item.file.title.as_deref(), Some("Dune"));
        assert_eq!(item.file.author.as_deref(), Some("Frank Herbert"));
        // An album most chapters share wins.
        let metas = vec![
            tag("Dune (Unabridged)"),
            tag("Dune (Unabridged)"),
            tag("Bonus"),
        ];
        let item = folder_item(&dir, &refs, &metas).unwrap();
        assert_eq!(item.file.title.as_deref(), Some("Dune (Unabridged)"));
    }

    #[test]
    fn authors_overlap_in_any_order() {
        assert!(!author_words("Herbert, Frank").is_disjoint(&author_words("Frank Herbert")));
        // A shared surname is enough; titles still have to match.
        assert!(!author_words("Frank Herbert").is_disjoint(&author_words("Brian Herbert")));
        assert!(author_words("Ted Chiang").is_disjoint(&author_words("Neal Stephenson")));
    }
}
