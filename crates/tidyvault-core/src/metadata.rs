//! The few facts Organize needs about a file: title, author, series, number and year.
//!
//! Embedded information is read where it is cheap and reliable: the OPF of an EPUB,
//! `ComicInfo.xml` inside a CBZ, the Info dictionary (or XMP) of a PDF, and audio tags.
//! Everything else, and every gap, is filled in from the file name.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetaSource {
    /// At least one field came from information stored inside the file.
    Tags,
    /// Everything was guessed from the file name.
    #[default]
    Name,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMeta {
    pub title: Option<String>,
    pub author: Option<String>,
    pub series: Option<String>,
    pub number: Option<String>,
    pub year: Option<u32>,
    pub source: MetaSource,
    /// Play length of a movie or audio file, from its container.
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

/// Everything that can be read from inside a file (all optional).
#[derive(Debug, Default, PartialEq)]
struct Tags {
    title: Option<String>,
    author: Option<String>,
    series: Option<String>,
    number: Option<String>,
    year: Option<u32>,
}

impl Tags {
    fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.author.is_none()
            && self.series.is_none()
            && self.number.is_none()
            && self.year.is_none()
    }
}

const AUDIO_TAG_EXTS: &[&str] = &[
    "mp3", "m4a", "m4b", "aac", "flac", "ogg", "opus", "wav", "aiff", "ape", "wv",
];

/// Read what is known about `path`. `category` is an extension group id
/// (`ebooks`, `comics`, `audio`, `video`, ...) and steers how the file name is read.
pub fn read_metadata(path: &Path, category: &str) -> FileMeta {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut meta = parse_name(&stem, category);
    if matches!(category, "video" | "audio") {
        meta.duration_ms = crate::duration::media_duration_ms(path);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let tags = match ext.as_str() {
        "epub" => read_epub(path),
        "cbz" | "cbr" | "cb7" | "cbt" => read_comicinfo(path),
        "pdf" => read_pdf(path),
        e if AUDIO_TAG_EXTS.contains(&e) => read_audio(path),
        _ => None,
    };
    if let Some(t) = tags.filter(|t| !t.is_empty()) {
        meta.source = MetaSource::Tags;
        if t.title.is_some() {
            meta.title = t.title;
        }
        if t.author.is_some() {
            meta.author = t.author;
        }
        if t.series.is_some() {
            meta.series = t.series;
        }
        if t.number.is_some() {
            meta.number = t.number;
        }
        if t.year.is_some() {
            meta.year = t.year;
        }
    }
    meta
}

/// Reads metadata for many files, reusing what an earlier run stored in the cache for files
/// that haven't changed. Safe to use from several threads; [`MetaReader::finish`] stores the
/// newly read results.
pub struct MetaReader {
    known: std::collections::HashMap<String, FileMeta>,
    fresh: std::sync::Mutex<Vec<crate::cache::MetaRow>>,
}

impl MetaReader {
    /// `files`: (path, size, modified, category) of every file that will be read.
    pub fn new(
        cache: Option<&crate::cache::Cache>,
        files: &[(&Path, u64, Option<i64>, &str)],
    ) -> Self {
        let keys: Vec<(&str, u64, i64, &str)> = files
            .iter()
            .filter_map(|(p, size, m, c)| Some((p.to_str()?, *size, (*m)?, *c)))
            .collect();
        let known = cache
            .and_then(|c| c.cached_metadata(&keys).ok())
            .unwrap_or_default();
        Self {
            known,
            fresh: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub fn read(&self, path: &Path, size: u64, modified: Option<i64>, category: &str) -> FileMeta {
        let key = path.to_string_lossy();
        if let Some(m) = self.known.get(key.as_ref()) {
            return m.clone();
        }
        let meta = read_metadata(path, category);
        if let Some(mtime) = modified {
            if let Ok(mut f) = self.fresh.lock() {
                f.push((
                    key.into_owned(),
                    size,
                    mtime,
                    category.to_string(),
                    meta.clone(),
                ));
            }
        }
        meta
    }

    /// How many files came from the cache.
    pub fn reused(&self) -> usize {
        self.known.len()
    }

    /// Store what was read, so the next run can skip those files.
    pub fn finish(self, cache: Option<&mut crate::cache::Cache>) {
        if let (Some(c), Ok(rows)) = (cache, self.fresh.into_inner()) {
            if !rows.is_empty() {
                let _ = c.store_metadata(&rows);
            }
        }
    }
}

// ---- Cleaning helpers ---------------------------------------------------------------------

/// Trim, collapse whitespace, and drop values that carry no information.
fn clean(s: &str) -> Option<String> {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches(|c: char| c == ',' || c == ';' || c == '-' || c.is_whitespace());
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    const JUNK: &[&str] = &[
        "unknown",
        "untitled",
        "unknown author",
        "unknown artist",
        "admin",
        "administrator",
        "user",
        "owner",
        "author",
        "anonymous",
        "none",
        "null",
        "n/a",
    ];
    if JUNK.contains(&lower.as_str()) {
        return None;
    }
    Some(s.to_string())
}

/// A title stored by the program that made the PDF rather than by a person.
fn is_junk_title(t: &str) -> bool {
    let lower = t.to_lowercase();
    lower.starts_with("microsoft word - ")
        || lower.starts_with("microsoft powerpoint - ")
        || [
            ".doc", ".docx", ".rtf", ".txt", ".indd", ".pdf", ".tex", ".dvi", ".qxd", ".htm",
            ".html", ".odt", ".pub",
        ]
        .iter()
        .any(|e| lower.ends_with(e))
}

fn valid_year(y: u32) -> Option<u32> {
    (1000..=2999).contains(&y).then_some(y)
}

/// The first 4-digit year at the start of a date string such as `2016-05-01`.
fn year_prefix(s: &str) -> Option<u32> {
    let digits: String = s.trim().chars().take(4).collect();
    if digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit()) {
        valid_year(digits.parse().ok()?)
    } else {
        None
    }
}

// ---- File names ---------------------------------------------------------------------------

/// Words that start the technical tail of a movie file name (`Arrival.2016.1080p.BluRay`).
const RELEASE_TOKENS: &[&str] = &[
    "2160p",
    "1080p",
    "1080i",
    "720p",
    "576p",
    "480p",
    "4k",
    "uhd",
    "bluray",
    "blu-ray",
    "bdrip",
    "brrip",
    "webrip",
    "web-dl",
    "webdl",
    "web",
    "hdtv",
    "hdrip",
    "dvdrip",
    "dvdscr",
    "dvd",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "xvid",
    "divx",
    "remux",
    "proper",
    "repack",
    "extended",
    "unrated",
    "remastered",
    "imax",
    "hdr",
    "10bit",
    "aac",
    "ac3",
    "dts",
    "yify",
    "yts",
    "rarbg",
];

/// Turn `Some_Book.Name` into `Some Book Name` (dots only when the name has no spaces).
fn name_to_words(stem: &str) -> String {
    let mut s = stem.replace('_', " ");
    if !s.contains(' ') && s.matches('.').count() >= 2 {
        s = s.replace('.', " ");
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Candidate years in `s`: (byte position, year, inside brackets).
fn year_candidates(s: &str) -> Vec<(usize, u32, bool)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        let window = &b[i..i + 4];
        let bounded_left = i == 0 || !b[i - 1].is_ascii_digit();
        let bounded_right = i + 4 == b.len() || !b[i + 4].is_ascii_digit();
        if bounded_left && bounded_right && window.iter().all(u8::is_ascii_digit) {
            let y: u32 = std::str::from_utf8(window).unwrap().parse().unwrap();
            if (1900..=2099).contains(&y) {
                let bracketed = i > 0
                    && matches!(b[i - 1], b'(' | b'[')
                    && i + 4 < b.len()
                    && matches!(b[i + 4], b')' | b']');
                out.push((i, y, bracketed));
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    out
}

/// Remove `(...)` and `[...]` groups, e.g. `(2015)`, `[epub]`, `(z-lib.org)`.
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn trim_separators(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '-' | '.' | ',' | '(' | '[' | '_' | '#')
    })
}

/// Guess title, author, series, number and year from a file name (without extension).
pub fn parse_name(stem: &str, category: &str) -> FileMeta {
    let words = name_to_words(stem);
    let years = year_candidates(&words);
    let year = years
        .iter()
        .find(|c| c.2)
        .or_else(|| years.iter().rev().find(|c| c.0 > 0))
        .map(|c| (c.0, c.1));
    let mut meta = FileMeta {
        year: year.map(|y| y.1),
        ..Default::default()
    };
    match category {
        "video" => {
            // Title is everything before the year or the first release token.
            let mut cut = year.map(|y| y.0).unwrap_or(words.len());
            let mut pos = 0;
            for w in words.split(' ') {
                let lw = w
                    .trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
                    .to_lowercase();
                if pos > 0 && RELEASE_TOKENS.contains(&lw.as_str()) {
                    cut = cut.min(pos);
                    break;
                }
                pos += w.len() + 1;
            }
            let head = trim_separators(&words[..cut.min(words.len())]);
            meta.title = clean(&strip_brackets(head));
        }
        "comics" => {
            let base = strip_brackets(&words);
            let toks: Vec<&str> = base.split(' ').collect();
            // The last number in the name is the issue (or volume) number.
            let idx = toks.iter().rposition(|t| {
                let t = t.trim_start_matches('#');
                let t = t
                    .strip_prefix('v')
                    .or_else(|| t.strip_prefix('V'))
                    .unwrap_or(t);
                !t.is_empty() && t.len() <= 4 && t.chars().all(|c| c.is_ascii_digit())
            });
            if let Some(i) = idx.filter(|&i| i > 0) {
                let raw = toks[i];
                let is_vol_prefix = i > 1
                    && matches!(
                        toks[i - 1].to_lowercase().trim_end_matches('.'),
                        "vol" | "volume"
                    );
                let digits = raw.trim_start_matches('#').trim_start_matches(['v', 'V']);
                let series_end = if is_vol_prefix { i - 1 } else { i };
                meta.number = Some(if is_vol_prefix || raw.starts_with(['v', 'V']) {
                    format!("Vol {digits}")
                } else {
                    digits.to_string()
                });
                meta.series = clean(trim_separators(&toks[..series_end].join(" ")));
            } else {
                meta.series = clean(&base);
            }
            meta.title = clean(&base);
        }
        "ebooks" | "audio" => {
            let base = strip_brackets(&words);
            let parts: Vec<&str> = base.split(" - ").collect();
            if parts.len() >= 2 {
                meta.author = clean(parts[0]);
                meta.title = clean(&parts[1..].join(" - "));
            } else {
                meta.title = clean(&base);
            }
        }
        _ => meta.title = clean(&words),
    }
    if meta.title.is_none() {
        meta.title = clean(&words).or_else(|| clean(stem));
    }
    meta
}

// ---- XML (small, forgiving) ---------------------------------------------------------------

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let decoded = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Text content of the first element named `name` (`dc:title`, `Series`...), ignoring
/// letter case and any namespace prefix.
fn xml_text(xml: &str, name: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find('<').map(|i| i + from) {
        from = i + 1;
        let tag_end = lower[i..].find('>')? + i;
        let tag = &lower[i + 1..tag_end];
        if tag.starts_with('/') || tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let tag_name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let local = tag_name.rsplit(':').next().unwrap_or(tag_name);
        let want_local = name.rsplit(':').next().unwrap_or(&name);
        if tag_name != name && local != want_local {
            continue;
        }
        if tag.ends_with('/') {
            continue; // empty element
        }
        let content_start = tag_end + 1;
        let content_end = lower[content_start..].find('<')? + content_start;
        let mut text = &xml[content_start..content_end];
        if let Some(cdata) = xml[content_start..].strip_prefix("<![CDATA[") {
            text = &cdata[..cdata.find("]]>")?];
        }
        if let Some(v) = clean(&decode_entities(text)) {
            return Some(v);
        }
    }
    None
}

/// Value of attribute `attr` in the first tag that has `key="value"` (e.g. the OPF
/// `<meta name="calibre:series" content="...">`).
fn xml_attr_where(xml: &str, key: &str, value: &str, attr: &str) -> Option<String> {
    let needle_dq = format!("{key}=\"{value}\"");
    let needle_sq = format!("{key}='{value}'");
    let pos = xml.find(&needle_dq).or_else(|| xml.find(&needle_sq))?;
    let start = xml[..pos].rfind('<')?;
    let end = xml[pos..].find('>')? + pos;
    let tag = &xml[start..end];
    for q in ['"', '\''] {
        let pat = format!("{attr}={q}");
        if let Some(i) = tag.find(&pat) {
            let v = &tag[i + pat.len()..];
            let v = &v[..v.find(q)?];
            return clean(&decode_entities(v));
        }
    }
    None
}

// ---- EPUB / CBZ ---------------------------------------------------------------------------

const MAX_XML: u64 = 2 << 20;

fn zip_text(archive: &mut zip::ZipArchive<File>, name: &str) -> Option<String> {
    let entry = archive.by_name(name).ok()?;
    let mut buf = Vec::new();
    entry.take(MAX_XML).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn read_epub(path: &Path) -> Option<Tags> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let container = zip_text(&mut zip, "META-INF/container.xml")?;
    let opf_path = xml_attr_any(&container, "rootfile", "full-path")?;
    let opf = zip_text(&mut zip, &opf_path)?;
    let mut t = Tags {
        title: xml_text(&opf, "dc:title"),
        author: xml_text(&opf, "dc:creator"),
        year: xml_text(&opf, "dc:date").as_deref().and_then(year_prefix),
        ..Default::default()
    };
    t.series = xml_attr_where(&opf, "name", "calibre:series", "content");
    if t.series.is_some() {
        t.number = xml_attr_where(&opf, "name", "calibre:series_index", "content")
            .map(|n| n.trim_end_matches(".0").to_string());
    } else {
        // EPUB 3: <meta property="belongs-to-collection" id="c1">Series name</meta>
        t.series = xml_text_after(&opf, "property=\"belongs-to-collection\"");
    }
    Some(t)
}

/// Text of the element that carries `marker` in its start tag (EPUB 3 `<meta property=...>`).
fn xml_text_after(xml: &str, marker: &str) -> Option<String> {
    let pos = xml.find(marker)?;
    let start = xml[pos..].find('>')? + pos + 1;
    let end = xml[start..].find('<')? + start;
    clean(&decode_entities(&xml[start..end]))
}

/// Attribute `attr` of the first `<tag ...>` element.
fn xml_attr_any(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{}", tag.to_ascii_lowercase());
    let mut from = 0;
    // `<rootfile` must not match `<rootfiles>`.
    let pos = loop {
        let p = lower[from..].find(&open)? + from;
        let next = lower
            .as_bytes()
            .get(p + open.len())
            .copied()
            .unwrap_or(b'>');
        if next.is_ascii_whitespace() || next == b'/' || next == b'>' {
            break p;
        }
        from = p + open.len();
    };
    let end = lower[pos..].find('>')? + pos;
    let t = &xml[pos..end];
    for q in ['"', '\''] {
        let pat = format!("{attr}={q}");
        if let Some(i) = t.find(&pat) {
            let v = &t[i + pat.len()..];
            return Some(decode_entities(&v[..v.find(q)?]));
        }
    }
    None
}

fn read_comicinfo(path: &Path) -> Option<Tags> {
    let names = crate::archive::entry_names(path)?;
    let name = crate::archive::find_entry(&names, "ComicInfo.xml")?;
    let bytes = crate::archive::read_entry(path, &name, MAX_XML)?;
    let xml = String::from_utf8_lossy(&bytes).into_owned();
    let number =
        xml_text(&xml, "Number").or_else(|| xml_text(&xml, "Volume").map(|v| format!("Vol {v}")));
    Some(Tags {
        title: xml_text(&xml, "Title"),
        author: xml_text(&xml, "Writer"),
        series: xml_text(&xml, "Series"),
        number,
        year: xml_text(&xml, "Year").and_then(|y| valid_year(y.trim().parse().ok()?)),
    })
}

// ---- Audio --------------------------------------------------------------------------------

fn read_audio(path: &Path) -> Option<Tags> {
    use lofty::prelude::*;
    let file = lofty::read_from_path(path).ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    let author = tag
        .get_string(ItemKey::AlbumArtist)
        .and_then(clean)
        .or_else(|| tag.artist().and_then(|a| clean(&a)));
    // For audiobooks the album is the book; single tracks fall back to the track title.
    let title = tag
        .album()
        .and_then(|a| clean(&a))
        .or_else(|| tag.title().and_then(|t| clean(&t)));
    Some(Tags {
        title,
        author,
        year: tag.date().and_then(|d| valid_year(d.year as u32)),
        ..Default::default()
    })
}

// ---- PDF ----------------------------------------------------------------------------------

const PDF_TAIL: u64 = 64 * 1024;
const PDF_HEAD: u64 = 256 * 1024;

fn read_at(f: &mut File, offset: u64, len: u64) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::new();
    f.take(len).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_uint(b: &[u8], i: usize) -> Option<(u64, usize)> {
    let i = skip_ws(b, i);
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if j == i {
        return None;
    }
    Some((std::str::from_utf8(&b[i..j]).ok()?.parse().ok()?, j))
}

/// `/Key N G R` → (N, G)
fn dict_ref(b: &[u8], key: &[u8]) -> Option<(u64, u64)> {
    let i = rfind_bytes(b, key)? + key.len();
    let (n, i) = read_uint(b, i)?;
    let (g, i) = read_uint(b, i)?;
    let i = skip_ws(b, i);
    (b.get(i) == Some(&b'R')).then_some((n, g))
}

/// Decode a PDF text string (UTF-16BE with BOM, UTF-8 with BOM, or PDFDocEncoding ~ Latin-1).
fn pdf_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        bytes.iter().map(|&c| c as char).collect()
    }
}

/// Parse the string value at `b[i..]`: a literal `( ... )` or a hex string `< ... >`.
fn pdf_string_at(b: &[u8], i: usize) -> Option<String> {
    let i = skip_ws(b, i);
    match b.get(i)? {
        b'(' => {
            let mut out = Vec::new();
            let mut depth = 1;
            let mut j = i + 1;
            while j < b.len() {
                let c = b[j];
                match c {
                    b'\\' => {
                        j += 1;
                        let e = *b.get(j)?;
                        match e {
                            b'n' => out.push(b'\n'),
                            b'r' => out.push(b'\r'),
                            b't' => out.push(b'\t'),
                            b'b' => out.push(8),
                            b'f' => out.push(12),
                            b'0'..=b'7' => {
                                let mut v: u32 = 0;
                                let mut k = 0;
                                while k < 3 && j < b.len() && (b'0'..=b'7').contains(&b[j]) {
                                    v = v * 8 + (b[j] - b'0') as u32;
                                    j += 1;
                                    k += 1;
                                }
                                out.push(v as u8);
                                continue;
                            }
                            b'\r' | b'\n' => {}
                            other => out.push(other),
                        }
                    }
                    b'(' => {
                        depth += 1;
                        out.push(c);
                    }
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(pdf_text(&out));
                        }
                        out.push(c);
                    }
                    _ => out.push(c),
                }
                j += 1;
            }
            None
        }
        b'<' => {
            let end = b[i + 1..].iter().position(|&c| c == b'>')? + i + 1;
            let hex: Vec<u8> = b[i + 1..end]
                .iter()
                .copied()
                .filter(|c| c.is_ascii_hexdigit())
                .collect();
            let bytes: Vec<u8> = hex
                .chunks(2)
                .map(|c| {
                    let s = std::str::from_utf8(c).unwrap_or("0");
                    u8::from_str_radix(&format!("{s:0<2}"), 16).unwrap_or(0)
                })
                .collect();
            Some(pdf_text(&bytes))
        }
        _ => None,
    }
}

/// `/Title` and `/Author` of an Info dictionary that starts at `b[0..]`.
fn info_dict_fields(b: &[u8]) -> Tags {
    let start = find_bytes(b, b"<<").unwrap_or(0);
    let end = find_bytes(b, b"endobj").unwrap_or(b.len());
    let dict = &b[start..end.max(start)];
    let field = |key: &[u8]| {
        let mut from = 0;
        while let Some(p) = find_bytes(&dict[from..], key).map(|p| p + from) {
            let after = p + key.len();
            // `/Title` must not be the start of a longer name such as `/TitleX`.
            if dict.get(after).is_some_and(|c| c.is_ascii_alphanumeric()) {
                from = after;
                continue;
            }
            return pdf_string_at(dict, after);
        }
        None
    };
    Tags {
        title: field(b"/Title")
            .and_then(|t| clean(&t))
            .filter(|t| !is_junk_title(t)),
        author: field(b"/Author").and_then(|a| clean(&a)),
        year: field(b"/CreationDate").and_then(|d| year_prefix(d.trim_start_matches("D:"))),
        ..Default::default()
    }
}

/// Byte offset of object `num` from a classic `xref` table at `xref_off`, following
/// `/Prev` to older tables. `None` for cross-reference streams (PDF 1.5+), which are compressed.
fn xref_lookup(f: &mut File, mut xref_off: u64, num: u64, file_len: u64) -> Option<u64> {
    for _ in 0..16 {
        if xref_off >= file_len {
            return None;
        }
        let head = read_at(f, xref_off, 32)?;
        if !head.starts_with(b"xref") {
            return None;
        }
        let mut pos = xref_off + 4;
        loop {
            let line = read_at(f, pos, 64)?;
            let i = skip_ws(&line, 0);
            if line[i..].starts_with(b"trailer") {
                let trailer = read_at(f, pos + i as u64, 2048)?;
                let prev = rfind_bytes(&trailer, b"/Prev").and_then(|p| read_uint(&trailer, p + 5));
                match prev {
                    Some((p, _)) => {
                        xref_off = p;
                        break;
                    }
                    None => return None,
                }
            }
            let (start, j) = read_uint(&line, i)?;
            let (count, j) = read_uint(&line, j)?;
            // Entries start after the end of the subsection header line.
            let mut k = j;
            while k < line.len() && (line[k] == b' ' || line[k] == b'\t') {
                k += 1;
            }
            while k < line.len() && (line[k] == b'\r' || line[k] == b'\n') {
                k += 1;
            }
            let entries = pos + k as u64;
            if num >= start && num < start + count {
                let e = read_at(f, entries + (num - start) * 20, 20)?;
                let (off, _) = read_uint(&e, 0)?;
                let kind = e.iter().rev().find(|c| matches!(c, b'n' | b'f'));
                return (kind == Some(&b'n')).then_some(off);
            }
            pos = entries + count * 20;
        }
    }
    None
}

fn xmp_fields(b: &[u8]) -> Tags {
    let Some(start) = find_bytes(b, b"<x:xmpmeta").or_else(|| find_bytes(b, b"<rdf:RDF")) else {
        return Tags::default();
    };
    let end = find_bytes(&b[start..], b"</x:xmpmeta>")
        .or_else(|| find_bytes(&b[start..], b"</rdf:RDF>"))
        .map(|e| e + start)
        .unwrap_or(b.len().min(start + 64 * 1024));
    let xml = String::from_utf8_lossy(&b[start..end]);
    let within = |outer: &str| -> Option<String> {
        let lower = xml.to_ascii_lowercase();
        let p = lower.find(&format!("<{outer}"))?;
        let close = lower[p..].find(&format!("</{outer}")).map(|c| c + p)?;
        xml_text(&xml[p..close], "rdf:li")
            .or_else(|| xml_text(&xml[p..close + outer.len() + 3], outer))
    };
    Tags {
        title: within("dc:title").filter(|t| !is_junk_title(t)),
        author: within("dc:creator"),
        ..Default::default()
    }
}

fn read_pdf(path: &Path) -> Option<Tags> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let head = read_at(&mut f, 0, PDF_HEAD)?;
    if !head.starts_with(b"%PDF") {
        return None;
    }
    let tail_start = len.saturating_sub(PDF_TAIL);
    let tail = read_at(&mut f, tail_start, PDF_TAIL)?;

    let mut tags = Tags::default();
    if let Some((num, gen)) = dict_ref(&tail, b"/Info") {
        let obj = format!("{num} {gen} obj");
        // The Info object is often right there in the tail or the head.
        let found = rfind_bytes(&tail, obj.as_bytes())
            .map(|p| tail[p..].to_vec())
            .or_else(|| find_bytes(&head, obj.as_bytes()).map(|p| head[p..].to_vec()))
            .or_else(|| {
                let sx = rfind_bytes(&tail, b"startxref")?;
                let (xref_off, _) = read_uint(&tail, sx + 9)?;
                let off = xref_lookup(&mut f, xref_off, num, len)?;
                let b = read_at(&mut f, off, 8192)?;
                b.starts_with(obj.as_bytes()).then_some(b)
            });
        if let Some(b) = found {
            tags = info_dict_fields(&b);
        }
    }
    if tags.title.is_none() || tags.author.is_none() {
        let mut x = xmp_fields(&head);
        if x.is_empty() {
            x = xmp_fields(&tail);
        }
        tags.title = tags.title.or(x.title);
        tags.author = tags.author.or(x.author);
    }
    // A creation date alone says when the PDF was made, not when the book was published.
    if tags.title.is_none() && tags.author.is_none() {
        return None;
    }
    tags.year = None;
    Some(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_names() {
        let m = parse_name("Arrival.2016.1080p.BluRay.x264", "video");
        assert_eq!(m.title.as_deref(), Some("Arrival"));
        assert_eq!(m.year, Some(2016));
        let m = parse_name("Blade Runner 2049 (2017) [1080p]", "video");
        assert_eq!(m.title.as_deref(), Some("Blade Runner 2049"));
        assert_eq!(m.year, Some(2017));
        let m = parse_name("2001 A Space Odyssey 1968 720p", "video");
        assert_eq!(m.title.as_deref(), Some("2001 A Space Odyssey"));
        assert_eq!(m.year, Some(1968));
        let m = parse_name("Home Movie", "video");
        assert_eq!(m.title.as_deref(), Some("Home Movie"));
        assert_eq!(m.year, None);
    }

    #[test]
    fn book_names() {
        let m = parse_name("Ted Chiang - Stories of Your Life (2002) [epub]", "ebooks");
        assert_eq!(m.author.as_deref(), Some("Ted Chiang"));
        assert_eq!(m.title.as_deref(), Some("Stories of Your Life"));
        assert_eq!(m.year, Some(2002));
        let m = parse_name("designing_data_intensive_applications", "ebooks");
        assert_eq!(
            m.title.as_deref(),
            Some("designing data intensive applications")
        );
        assert_eq!(m.author, None);
    }

    #[test]
    fn comic_names() {
        let m = parse_name("Saga 012 (2013) (Digital)", "comics");
        assert_eq!(m.series.as_deref(), Some("Saga"));
        assert_eq!(m.number.as_deref(), Some("012"));
        assert_eq!(m.year, Some(2013));
        let m = parse_name("Saga Vol. 01", "comics");
        assert_eq!(m.series.as_deref(), Some("Saga"));
        assert_eq!(m.number.as_deref(), Some("Vol 01"));
        let m = parse_name("Watchmen #3", "comics");
        assert_eq!(m.series.as_deref(), Some("Watchmen"));
        assert_eq!(m.number.as_deref(), Some("3"));
    }

    #[test]
    fn xml_helpers() {
        let opf = r#"<package><metadata xmlns:dc="x">
            <dc:title id="t">Stories &amp; Tales</dc:title>
            <dc:creator opf:role="aut">Ted Chiang</dc:creator>
            <dc:date>2002-05-01</dc:date>
            <meta name="calibre:series" content="Collected"/>
            <meta content="2.0" name="calibre:series_index"/>
        </metadata></package>"#;
        assert_eq!(
            xml_text(opf, "dc:title").as_deref(),
            Some("Stories & Tales")
        );
        assert_eq!(xml_text(opf, "dc:creator").as_deref(), Some("Ted Chiang"));
        assert_eq!(
            xml_text(opf, "dc:date").as_deref().and_then(year_prefix),
            Some(2002)
        );
        assert_eq!(
            xml_attr_where(opf, "name", "calibre:series", "content").as_deref(),
            Some("Collected")
        );
        assert_eq!(
            xml_attr_where(opf, "name", "calibre:series_index", "content").as_deref(),
            Some("2.0")
        );
    }

    #[test]
    fn pdf_strings() {
        assert_eq!(
            pdf_string_at(b" (A \\(b\\) c)", 0).as_deref(),
            Some("A (b) c")
        );
        assert_eq!(pdf_string_at(b"(caf\\351)", 0).as_deref(), Some("café"));
        assert_eq!(pdf_string_at(b"<FEFF0041>", 0).as_deref(), Some("A"));
        assert_eq!(
            pdf_string_at(b"(nested (x) ok)", 0).as_deref(),
            Some("nested (x) ok")
        );
        let t = info_dict_fields(
            b"7 0 obj\n<< /Title (Microsoft Word - draft.docx) /Author (Jane Roe) >>\nendobj",
        );
        assert_eq!(t.title, None);
        assert_eq!(t.author.as_deref(), Some("Jane Roe"));
    }
}
