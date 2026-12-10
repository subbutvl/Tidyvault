//! Best-effort metadata for organize rules: title, author, series, album, year.
//! Never fails: anything that can't be read is simply left empty, and the file name is used
//! as a fallback (e.g. "Author - Title.epub", "Movie Name (2016) 1080p.mkv").

use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub series: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
}

pub fn read_metadata(path: &Path) -> Metadata {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let mut md = match ext.as_str() {
        "epub" => read_epub(path).unwrap_or_default(),
        "cbz" => read_comic_info(path).unwrap_or_default(),
        "pdf" => read_pdf(path).unwrap_or_default(),
        "mp3" | "m4a" | "m4b" | "aac" | "flac" | "ogg" | "opus" | "wav" | "wma" => {
            read_audio(path).unwrap_or_default()
        }
        _ => Metadata::default(),
    };
    fill_from_file_name(path, &ext, &mut md);
    md
}

fn clean(s: &str) -> Option<String> {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

/// Byte positions of standalone 4-digit years (19xx/20xx). Works on bytes, so any text is safe.
fn year_positions(s: &str) -> Vec<usize> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    (0..b.len().saturating_sub(3))
        .filter(|&i| {
            (i == 0 || !digit(i - 1))
                && (0..4).all(|k| digit(i + k))
                && !digit(i + 4)
                && (b[i..i + 2] == *b"19" || b[i..i + 2] == *b"20")
        })
        .collect()
}

fn year_of(s: &str) -> Option<String> {
    // Year positions are ASCII digits, so slicing there is on a char boundary.
    year_positions(s).first().map(|&i| s[i..i + 4].to_string())
}

/// The release year in a movie file name: prefer one in brackets ("Blade Runner 2049 (2017)"),
/// else the last one after the start ("2012.2009.1080p" -> 2009).
fn movie_year(s: &str) -> Option<usize> {
    let pos = year_positions(s);
    let b = s.as_bytes();
    let bracketed = pos
        .iter()
        .rev()
        .find(|&&i| i > 0 && matches!(b[i - 1], b'(' | b'['));
    bracketed
        .or_else(|| pos.iter().rev().find(|&&i| i > 0))
        .copied()
}

/// Fill gaps from the file name.
fn fill_from_file_name(path: &Path, ext: &str, md: &mut Metadata) {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    let is_video = matches!(
        ext,
        "mkv" | "mp4" | "avi" | "mov" | "wmv" | "m4v" | "mpg" | "mpeg" | "webm" | "ts" | "m2ts"
    );
    if is_video {
        // "Arrival.2016.1080p.BluRay" / "Arrival (2016) [1080p]" -> title "Arrival", year 2016
        let spaced = stem.replace(['.', '_'], " ");
        if let Some(pos) = movie_year(&spaced) {
            let y = spaced[pos..pos + 4].to_string();
            let title = spaced[..pos].trim_end_matches(|c: char| " -([{".contains(c));
            if md.title.is_none() && !title.trim().is_empty() {
                md.title = clean(title);
            }
            md.year.get_or_insert(y);
        } else if md.title.is_none() {
            md.title = clean(&spaced);
        }
        return;
    }
    if md.author.is_none() || md.title.is_none() {
        // "Author - Title"
        if let Some((a, t)) = stem.split_once(" - ") {
            if md.author.is_none() {
                md.author = clean(a);
            }
            if md.title.is_none() {
                md.title = clean(t);
            }
        }
    }
    if md.title.is_none() {
        md.title = clean(stem);
    }
}

// ---- XML helpers (tiny, tolerant; these files are small) -----------------------------

fn unescape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else { break };
        let ent = &rest[1..end];
        let rep = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16)
                .ok()
                .and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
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

/// Text of the first `<tag ...>text</tag>` element (tag may include a namespace prefix).
fn xml_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&open) {
        let start = from + i + open.len();
        // Must be followed by '>' or whitespace (not a longer tag name like <dc:titles>).
        let next = xml[start..].chars().next()?;
        if next == '>' || next.is_whitespace() {
            let gt = start + xml[start..].find('>')?;
            if xml[..gt].ends_with('/') {
                from = gt;
                continue;
            }
            let close = format!("</{tag}>");
            let end = gt + 1 + xml[gt + 1..].find(&close)?;
            let inner = &xml[gt + 1..end];
            // Strip nested tags (e.g. XMP <rdf:Alt><rdf:li>…</rdf:li></rdf:Alt>).
            let mut text = String::new();
            let mut in_tag = false;
            for c in inner.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => text.push(c),
                    _ => {}
                }
            }
            return clean(&unescape_xml(&text));
        }
        from = start;
    }
    None
}

/// `content` of `<meta name="NAME" content="..."/>` (attribute order may vary).
fn meta_content(xml: &str, name: &str) -> Option<String> {
    let needle = format!("name=\"{name}\"");
    let i = xml.find(&needle)?;
    let tag_start = xml[..i].rfind('<')?;
    let tag_end = i + xml[i..].find('>')?;
    let tag = &xml[tag_start..tag_end];
    let c = tag.find("content=\"")? + 9;
    let e = c + tag[c..].find('"')?;
    clean(&unescape_xml(&tag[c..e]))
}

// ---- Formats -------------------------------------------------------------------------

fn zip_text(archive: &mut zip::ZipArchive<File>, name: &str) -> Option<String> {
    let mut f = archive.by_name(name).ok()?;
    if f.size() > 4 * 1024 * 1024 {
        return None;
    }
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    Some(s)
}

fn read_epub(path: &Path) -> Option<Metadata> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let container = zip_text(&mut zip, "META-INF/container.xml")?;
    let i = container.find("full-path=\"")? + 11;
    let opf_path = &container[i..i + container[i..].find('"')?];
    let opf = zip_text(&mut zip, opf_path)?;
    Some(Metadata {
        title: xml_text(&opf, "dc:title"),
        author: xml_text(&opf, "dc:creator"),
        series: meta_content(&opf, "calibre:series"),
        album: None,
        year: xml_text(&opf, "dc:date").and_then(|d| year_of(&d)),
    })
}

fn read_comic_info(path: &Path) -> Option<Metadata> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let name = zip
        .file_names()
        .filter_map(|n| n.ok())
        .find(|n| n.eq_ignore_ascii_case("ComicInfo.xml"))?
        .to_string();
    let xml = zip_text(&mut zip, &name)?;
    Some(Metadata {
        title: xml_text(&xml, "Title"),
        author: xml_text(&xml, "Writer"),
        series: xml_text(&xml, "Series"),
        album: None,
        year: xml_text(&xml, "Year").and_then(|y| year_of(&y)),
    })
}

fn read_audio(path: &Path) -> Option<Metadata> {
    use lofty::config::ParseOptions;
    use lofty::prelude::*;
    use lofty::tag::ItemKey;
    let tagged = lofty::probe::Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_properties(false))
        .read()
        .ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let get = |k: ItemKey| tag.get_string(k).and_then(clean);
    Some(Metadata {
        title: get(ItemKey::TrackTitle),
        author: get(ItemKey::AlbumArtist).or_else(|| get(ItemKey::TrackArtist)),
        series: None,
        album: get(ItemKey::AlbumTitle),
        year: get(ItemKey::Year)
            .or_else(|| get(ItemKey::RecordingDate))
            .and_then(|y| year_of(&y)),
    })
}

/// Decode a PDF literal string body (between the parentheses), handling escapes and UTF-16.
fn pdf_string(raw: &[u8]) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let c = raw[i];
        if c == b'\\' && i + 1 < raw.len() {
            i += 1;
            let e = raw[i];
            match e {
                b'n' => bytes.push(b'\n'),
                b'r' => bytes.push(b'\r'),
                b't' => bytes.push(b'\t'),
                b'(' | b')' | b'\\' => bytes.push(e),
                b'0'..=b'7' => {
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 3 && i < raw.len() && (b'0'..=b'7').contains(&raw[i]) {
                        v = v * 8 + (raw[i] - b'0') as u32;
                        i += 1;
                        n += 1;
                    }
                    bytes.push(v as u8);
                    continue;
                }
                _ => bytes.push(e),
            }
        } else {
            bytes.push(c);
        }
        i += 1;
    }
    let text = if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        // PDFDocEncoding is close enough to Latin-1 for names.
        bytes.iter().map(|&b| b as char).collect()
    };
    clean(&text)
}

/// Find `/Key (string)` in the raw bytes.
fn pdf_info(buf: &[u8], key: &str) -> Option<String> {
    let needle = format!("/{key}");
    let nb = needle.as_bytes();
    let mut i = 0;
    while i + nb.len() < buf.len() {
        if &buf[i..i + nb.len()] == nb {
            let mut j = i + nb.len();
            while j < buf.len() && (buf[j] == b' ' || buf[j] == b'\r' || buf[j] == b'\n') {
                j += 1;
            }
            if j < buf.len() && buf[j] == b'(' {
                // Balanced parentheses, honouring backslash escapes.
                let start = j + 1;
                let mut depth = 1;
                let mut k = start;
                while k < buf.len() && depth > 0 {
                    match buf[k] {
                        b'\\' => k += 1,
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    k += 1;
                }
                if depth == 0 {
                    if let Some(s) = pdf_string(&buf[start..k - 1]) {
                        return Some(s);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Reads only the first and last 512 KiB, where the Info dictionary and XMP metadata usually are.
fn read_pdf(path: &Path) -> Option<Metadata> {
    const CHUNK: u64 = 512 * 1024;
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut buf = Vec::new();
    (&mut f).take(CHUNK).read_to_end(&mut buf).ok()?;
    if len > CHUNK {
        f.seek(SeekFrom::Start(len.saturating_sub(CHUNK).max(CHUNK)))
            .ok()?;
        f.read_to_end(&mut buf).ok()?;
    }
    let xmp = String::from_utf8_lossy(&buf);
    Some(Metadata {
        title: pdf_info(&buf, "Title").or_else(|| xml_text(&xmp, "dc:title")),
        author: pdf_info(&buf, "Author").or_else(|| xml_text(&xmp, "dc:creator")),
        series: None,
        album: None,
        // PDF dates look like "D:20170316120000"
        year: pdf_info(&buf, "CreationDate").and_then(|d| {
            let digits = d.trim_start_matches("D:");
            year_of(digits.get(..4)?)
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn md(path: &str) -> Metadata {
        let mut m = Metadata::default();
        let p = Path::new(path);
        let ext = p
            .extension()
            .unwrap()
            .to_str()
            .unwrap()
            .to_ascii_lowercase();
        fill_from_file_name(p, &ext, &mut m);
        m
    }

    #[test]
    fn movie_names() {
        let m = md("Arrival.2016.1080p.BluRay.x264.mkv");
        assert_eq!(
            (m.title.as_deref(), m.year.as_deref()),
            (Some("Arrival"), Some("2016"))
        );
        let m = md("Blade Runner 2049 (2017) [1080p].mp4");
        assert_eq!(
            (m.title.as_deref(), m.year.as_deref()),
            (Some("Blade Runner 2049"), Some("2017"))
        );
        let m = md("2012.2009.1080p.mkv");
        assert_eq!(
            (m.title.as_deref(), m.year.as_deref()),
            (Some("2012"), Some("2009"))
        );
        let m = md("Amélie.2001.Café ß.mkv");
        assert_eq!(
            (m.title.as_deref(), m.year.as_deref()),
            (Some("Amélie"), Some("2001"))
        );
        assert_eq!(year_of("日本語 1999 ü"), Some("1999".into()));
        let m = md("Home Video.avi");
        assert_eq!((m.title.as_deref(), m.year), (Some("Home Video"), None));
    }

    #[test]
    fn book_names() {
        let m = md("Ted Chiang - Stories of Your Life.pdf");
        assert_eq!(
            (m.author.as_deref(), m.title.as_deref()),
            (Some("Ted Chiang"), Some("Stories of Your Life"))
        );
        let m = md("dune.epub");
        assert_eq!((m.author, m.title.as_deref()), (None, Some("dune")));
    }

    #[test]
    fn xml_helpers() {
        let opf = r#"<metadata><dc:title id="t">Dune &amp; Co</dc:title><dc:creator opf:role="aut">Frank
            Herbert</dc:creator><meta content="Dune Saga" name="calibre:series"/><dc:date>1965-08-01</dc:date></metadata>"#;
        assert_eq!(xml_text(opf, "dc:title").as_deref(), Some("Dune & Co"));
        assert_eq!(
            xml_text(opf, "dc:creator").as_deref(),
            Some("Frank Herbert")
        );
        assert_eq!(
            meta_content(opf, "calibre:series").as_deref(),
            Some("Dune Saga")
        );
        assert_eq!(
            xml_text(opf, "dc:date")
                .and_then(|d| year_of(&d))
                .as_deref(),
            Some("1965")
        );
        assert_eq!(xml_text("<dc:titles>x</dc:titles>", "dc:title"), None);
    }

    #[test]
    fn epub_and_cbz_files() {
        let d = tempfile::tempdir().unwrap();
        let epub = d.path().join("x.epub");
        let mut z = zip::ZipWriter::new(File::create(&epub).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#).unwrap();
        z.start_file("OEBPS/content.opf", o).unwrap();
        z.write_all(b"<package><dc:title>Exhalation</dc:title><dc:creator>Ted Chiang</dc:creator></package>").unwrap();
        z.finish().unwrap();
        let m = read_metadata(&epub);
        assert_eq!(
            (m.title.as_deref(), m.author.as_deref()),
            (Some("Exhalation"), Some("Ted Chiang"))
        );

        let cbz = d.path().join("saga 01.cbz");
        let mut z = zip::ZipWriter::new(File::create(&cbz).unwrap());
        z.start_file("ComicInfo.xml", o).unwrap();
        z.write_all(b"<ComicInfo><Series>Saga</Series><Writer>Brian K. Vaughan</Writer><Year>2012</Year></ComicInfo>").unwrap();
        z.finish().unwrap();
        let m = read_metadata(&cbz);
        assert_eq!(m.series.as_deref(), Some("Saga"));
        assert_eq!(m.year.as_deref(), Some("2012"));
        assert_eq!(
            m.title.as_deref(),
            Some("saga 01"),
            "falls back to file name"
        );
    }

    #[test]
    fn pdf_info_dictionary() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.pdf");
        std::fs::write(
            &p,
            b"%PDF-1.4\n1 0 obj << /Title (Designing Data\\(Intensive\\) Apps) /Author (\xfe\xff\x00M\x00a\x00r\x00t\x00i\x00n) /CreationDate (D:20170316) >> endobj",
        )
        .unwrap();
        let m = read_metadata(&p);
        assert_eq!(m.title.as_deref(), Some("Designing Data(Intensive) Apps"));
        assert_eq!(m.author.as_deref(), Some("Martin"));
        assert_eq!(m.year.as_deref(), Some("2017"));
    }

    #[test]
    fn unreadable_files_fall_back_to_name() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("Some Author - Some Book.epub");
        std::fs::write(&p, b"not a zip").unwrap();
        let m = read_metadata(&p);
        assert_eq!(m.author.as_deref(), Some("Some Author"));
    }
}
