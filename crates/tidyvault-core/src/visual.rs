//! Visual fingerprints: a 64-bit "difference hash" of a picture, so the same picture saved at
//! another size, quality or format can be found. Used for images and for comic covers (the
//! first picture inside a CBZ or CBR).
//!
//! The picture is shrunk to a 16×16 grey thumbnail, turned upright as its EXIF orientation
//! says, then averaged into 9×8 cells; each bit says whether a cell is brighter than its
//! right-hand neighbour. Copies of one picture differ in only a few bits; different pictures
//! differ in about half of them. Rotated or mirrored copies are found by hashing the thumbnail
//! turned each of the eight ways ([`Fingerprint::turned`]). Heavily cropped copies are not.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Seek};
use std::path::Path;

/// Bump when the way fingerprints are made changes, so cached ones are made again.
pub const FINGERPRINT_VERSION: i64 = 2;
/// Version for comic covers alone (3: CBR covers, and archives named with the wrong
/// extension; 4: CB7 and CBT), so a change to covers doesn't make every image be read again.
pub const COVER_VERSION: i64 = 4;

/// Pictures bigger than this (in bytes) are not read.
const MAX_PICTURE_BYTES: u64 = 256 << 20;
/// Pictures wider or taller than this are not decoded.
const MAX_SIDE: u32 = 30_000;
/// Side of the grey thumbnail kept for each picture.
pub const THUMB: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    /// Hash of the picture as it is shown (upright).
    pub hash: u64,
    /// Size as shown, in pixels.
    pub width: u32,
    pub height: u32,
    /// 16×16 grey thumbnail, upright, row by row.
    pub thumb: [u8; THUMB * THUMB],
}

/// The eight ways a picture can be turned or flipped. Index 0 leaves it as it is; 1 and 3 are
/// quarter turns, 2 a half turn; 4–7 are mirror images.
pub const TURNS: usize = 8;

/// Whether turn `k` swaps width and height.
pub fn turn_swaps_sides(k: usize) -> bool {
    matches!(k, 1 | 3 | 6 | 7)
}

impl Fingerprint {
    /// Hash of the picture turned or flipped by `k` (see [`TURNS`]).
    pub fn turned(&self, k: usize) -> u64 {
        dhash(&turn(&self.thumb, k)).unwrap_or(self.hash)
    }
}

/// Extensions whose pictures can be fingerprinted (HEIC and others are skipped).
pub const PICTURE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff"];

fn ext_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_picture_name(name: &str) -> bool {
    PICTURE_EXTS.contains(&ext_of(name).as_str())
}

/// Number of bits that differ.
pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Fingerprint of an image file, or `None` if it can't be read or is a plain, even picture.
pub fn fingerprint_file(path: &Path) -> Option<Fingerprint> {
    let name = path.file_name()?.to_string_lossy();
    if !is_picture_name(&name) {
        return None;
    }
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAX_PICTURE_BYTES {
        return None;
    }
    // Read straight from the file: several pictures are read at once, so whole files are
    // not held in memory.
    fingerprint_from(|| File::open(path).ok().map(BufReader::new), &ext_of(&name))
}

/// Fingerprint of a comic's cover: the first picture in a comic archive, in page order.
pub fn fingerprint_comic_cover(path: &Path) -> Option<Fingerprint> {
    let names = comic_pictures(path)?;
    let first = names.first()?;
    let bytes = crate::archive::read_entry(path, first, MAX_PICTURE_BYTES)?;
    fingerprint_bytes(&bytes, &ext_of(first))
}

/// The pictures of a comic in page order (natural order of names), without macOS extras and
/// hidden files.
fn comic_pictures(path: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = crate::archive::entry_names(path)?
        .into_iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            is_picture_name(n)
                && !lower.starts_with("__macosx/")
                && !lower.rsplit('/').next().unwrap_or("").starts_with('.')
        })
        .collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    Some(names)
}

/// Bump when inner-page fingerprints change.
pub const PAGES_VERSION: i64 = 1;
/// Comics with fewer pages are compared by cover only.
pub const MIN_PAGES: usize = 8;
/// Pages either side of each sample point that are fingerprinted too, so a copy with an
/// extra page or two (a scanner's credits page) still lines up.
pub const PAGE_SLACK: usize = 2;
/// Where in the comic the sample points are: a third and two thirds of the way in.
pub const PAGE_POINTS: usize = 2;

/// Fingerprints of a few inner pages of a comic: for each sample point, the page there and
/// the pages around it. Used to match copies whose covers differ (variant covers, rescans).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PagePrints {
    /// Pages in the comic.
    pub pages: u32,
    /// For each sample point, the hash of the page at that point (`None`: blank or unreadable).
    pub centers: [Option<u64>; PAGE_POINTS],
    /// For each sample point, hashes of the pages around it (the center included).
    pub around: [Vec<u64>; PAGE_POINTS],
}

impl PagePrints {
    /// Page index of each sample point in a comic of `pages` pages.
    pub fn point(pages: usize, i: usize) -> usize {
        pages * (i + 1) / (PAGE_POINTS + 1)
    }

    /// Stored form: pages, then per point the center (0 = none) and its neighbours.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.pages.to_le_bytes().to_vec();
        for i in 0..PAGE_POINTS {
            out.extend(self.centers[i].unwrap_or(0).to_le_bytes());
            out.push(self.around[i].len() as u8);
            for h in &self.around[i] {
                out.extend(h.to_le_bytes());
            }
        }
        out
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let mut at = 0;
        let mut take = |n: usize| -> Option<&[u8]> {
            let s = b.get(at..at + n)?;
            at += n;
            Some(s)
        };
        let pages = u32::from_le_bytes(take(4)?.try_into().ok()?);
        let mut out = PagePrints {
            pages,
            ..Default::default()
        };
        for i in 0..PAGE_POINTS {
            let c = u64::from_le_bytes(take(8)?.try_into().ok()?);
            out.centers[i] = (c != 0).then_some(c);
            let n = take(1)?[0] as usize;
            for _ in 0..n {
                out.around[i].push(u64::from_le_bytes(take(8)?.try_into().ok()?));
            }
        }
        Some(out)
    }

    /// Both sample points of `self` have a page that looks like one around the same point of
    /// `other`, within `max` bits.
    pub fn matches(&self, other: &PagePrints, max: u32) -> bool {
        (0..PAGE_POINTS).all(|i| {
            self.centers[i].is_some_and(|c| other.around[i].iter().any(|h| distance(c, *h) <= max))
        })
    }
}

/// Fingerprint the inner sample pages of a comic. `None` if it is too short to sample or
/// can't be read.
pub fn fingerprint_comic_pages(path: &Path) -> Option<PagePrints> {
    let names = comic_pictures(path)?;
    let n = names.len();
    if n < MIN_PAGES {
        return None;
    }
    // Page 0 is the cover: never sampled.
    let ranges: Vec<std::ops::RangeInclusive<usize>> = (0..PAGE_POINTS)
        .map(|i| {
            let p = PagePrints::point(n, i);
            p.saturating_sub(PAGE_SLACK).max(1)..=(p + PAGE_SLACK).min(n - 1)
        })
        .collect();
    let mut wanted: Vec<String> = ranges
        .iter()
        .flat_map(|r| r.clone().map(|i| names[i].clone()))
        .collect();
    wanted.dedup();
    // Each page is hashed as it is read and then dropped: one page is in memory at a time.
    let mut hashes: HashMap<String, u64> = HashMap::new();
    crate::archive::for_entries(path, &wanted, MAX_PICTURE_BYTES, |name, bytes| {
        if let Some(p) = fingerprint_bytes(&bytes, &ext_of(&name)) {
            hashes.insert(name, p.hash);
        }
    });
    let mut out = PagePrints {
        pages: n as u32,
        ..Default::default()
    };
    for (i, r) in ranges.into_iter().enumerate() {
        out.centers[i] = hashes.get(&names[PagePrints::point(n, i)]).copied();
        out.around[i] = r.filter_map(|j| hashes.get(&names[j]).copied()).collect();
    }
    out.centers.iter().any(|c| c.is_some()).then_some(out)
}

/// Fingerprint of a picture held in memory; `ext` is its lower-case extension.
pub fn fingerprint_bytes(bytes: &[u8], ext: &str) -> Option<Fingerprint> {
    fingerprint_from(|| Some(Cursor::new(bytes)), ext)
}

/// Fingerprint of a picture read from `open()`, which is called once for the pixels and once
/// for the EXIF orientation.
fn fingerprint_from<R, F>(open: F, ext: &str) -> Option<Fingerprint>
where
    R: BufRead + Seek,
    F: Fn() -> Option<R>,
{
    let (grey, w, h, full_w, full_h) = if ext == "jpg" || ext == "jpeg" {
        decode_jpeg(open()?)?
    } else {
        decode_other(open()?, ext)?
    };
    let thumb = thumb_of(&grey, w as usize, h as usize)?;
    let k = turn_for_orientation(open().map(exif_orientation).unwrap_or(1));
    let thumb = turn(&thumb, k);
    let (width, height) = if turn_swaps_sides(k) {
        (full_h, full_w)
    } else {
        (full_w, full_h)
    };
    Some(Fingerprint {
        hash: dhash(&thumb)?,
        width,
        height,
        thumb,
    })
}

/// Grey values, decoded size, and the picture's full size.
type Decoded = (Vec<f32>, u32, u32, u32, u32);

fn decode_other<R: BufRead + Seek>(source: R, ext: &str) -> Option<Decoded> {
    let format = match ext {
        "png" => image::ImageFormat::Png,
        "gif" => image::ImageFormat::Gif,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        "tif" | "tiff" => image::ImageFormat::Tiff,
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(source, format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    // Transparent areas count as white, the way they are usually shown.
    let rgba = img.to_rgba8();
    let grey: Vec<f32> = rgba
        .pixels()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            let l = luma(p[0], p[1], p[2]);
            l * a + 255.0 * (1.0 - a)
        })
        .collect();
    Some((grey, w, h, w, h))
}

/// JPEG: decoded at 1/8 size where possible, which is many times faster for photos.
fn decode_jpeg<R: BufRead>(source: R) -> Option<Decoded> {
    let mut dec = jpeg_decoder::Decoder::new(source);
    dec.read_info().ok()?;
    let info = dec.info()?;
    let (w, h) = (info.width as u32, info.height as u32);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let (sw, sh) = dec.scale(64, 64).ok()?;
    let pixels = dec.decode().ok()?;
    let info = dec.info()?;
    let grey: Vec<f32> = match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => pixels.iter().map(|&v| v as f32).collect(),
        jpeg_decoder::PixelFormat::L16 => pixels
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]) as f32 / 257.0)
            .collect(),
        jpeg_decoder::PixelFormat::RGB24 => pixels
            .chunks_exact(3)
            .map(|c| luma(c[0], c[1], c[2]))
            .collect(),
        jpeg_decoder::PixelFormat::CMYK32 => pixels
            .chunks_exact(4)
            .map(|c| {
                // Adobe CMYK JPEGs are stored inverted.
                let k = c[3] as f32 / 255.0;
                let f = |v: u8| v as f32 * k;
                luma(f(c[0]) as u8, f(c[1]) as u8, f(c[2]) as u8)
            })
            .collect(),
    };
    Some((grey, sw as u32, sh as u32, w, h))
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

/// EXIF orientation (1–8), 1 when the picture doesn't say.
fn exif_orientation<R: BufRead + Seek>(mut source: R) -> u32 {
    exif::Reader::new()
        .read_from_container(&mut source)
        .ok()
        .and_then(|e| {
            e.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
                .value
                .get_uint(0)
        })
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1)
}

/// The turn (see [`TURNS`]) that shows a picture stored with EXIF orientation `o` upright.
fn turn_for_orientation(o: u32) -> usize {
    match o {
        2 => 4,
        3 => 2,
        4 => 5,
        5 => 6,
        6 => 1,
        7 => 7,
        8 => 3,
        _ => 0,
    }
}

/// Turn or flip a thumbnail: 0 as is, 1 quarter turn clockwise, 2 half turn, 3 quarter turn
/// anticlockwise, 4 mirror left-right, 5 mirror top-bottom, 6 transpose, 7 anti-transpose.
pub fn turn(t: &[u8; THUMB * THUMB], k: usize) -> [u8; THUMB * THUMB] {
    let n = THUMB - 1;
    let mut out = [0u8; THUMB * THUMB];
    for y in 0..THUMB {
        for x in 0..THUMB {
            let (sx, sy) = match k {
                1 => (y, n - x),
                2 => (n - x, n - y),
                3 => (n - y, x),
                4 => (n - x, y),
                5 => (x, n - y),
                6 => (y, x),
                7 => (n - y, n - x),
                _ => (x, y),
            };
            out[y * THUMB + x] = t[sy * THUMB + sx];
        }
    }
    out
}

/// Average a grey picture of `w`×`h` values into a 16×16 thumbnail. `None` for a plain
/// picture (all one colour, or nearly), which has no shape to compare.
fn thumb_of(grey: &[f32], w: usize, h: usize) -> Option<[u8; THUMB * THUMB]> {
    if w == 0 || h == 0 || grey.len() < w * h {
        return None;
    }
    let mut out = [0u8; THUMB * THUMB];
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for ty in 0..THUMB {
        let y0 = ty * h / THUMB;
        let y1 = ((ty + 1) * h / THUMB).max(y0 + 1).min(h);
        for tx in 0..THUMB {
            let x0 = tx * w / THUMB;
            let x1 = ((tx + 1) * w / THUMB).max(x0 + 1).min(w);
            let mut sum = 0f32;
            for y in y0..y1 {
                sum += grey[y * w + x0..y * w + x1].iter().sum::<f32>();
            }
            let v = sum / ((y1 - y0) * (x1 - x0)) as f32;
            lo = lo.min(v);
            hi = hi.max(v);
            out[ty * THUMB + tx] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    (hi - lo >= 8.0).then_some(out)
}

/// Difference hash of a thumbnail: 9×8 cells, one bit per pair of neighbours in a row.
fn dhash(t: &[u8; THUMB * THUMB]) -> Option<u64> {
    const CW: usize = 9;
    const CH: usize = 8;
    let mut cells = [[0f32; CW]; CH];
    for (cy, row) in cells.iter_mut().enumerate() {
        let y0 = cy * THUMB / CH;
        let y1 = ((cy + 1) * THUMB / CH).max(y0 + 1);
        for (cx, cell) in row.iter_mut().enumerate() {
            let x0 = cx * THUMB / CW;
            let x1 = ((cx + 1) * THUMB / CW).max(x0 + 1);
            let mut sum = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += t[y * THUMB + x] as u32;
                }
            }
            *cell = sum as f32 / ((y1 - y0) * (x1 - x0)) as f32;
        }
    }
    let mut hash = 0u64;
    for row in &cells {
        for x in 0..CW - 1 {
            hash = (hash << 1) | (row[x] > row[x + 1]) as u64;
        }
    }
    Some(hash)
}

/// Compare names the way people number pages: `page2` before `page10`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (nt, mt) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let ord = nt.len().cmp(&mt.len()).then(nt.cmp(mt));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

// ---- Finding close fingerprints --------------------------------------------------------------

/// A BK-tree over fingerprints: finds every one within a distance without comparing all pairs.
pub struct BkTree {
    nodes: Vec<BkNode>,
}

/// (hash, caller's index, children as (distance, node)).
type BkNode = (u64, usize, Vec<(u32, usize)>);

impl BkTree {
    /// `items`: (hash, caller's index).
    pub fn new(items: &[(u64, usize)]) -> Self {
        let mut t = BkTree {
            nodes: Vec::with_capacity(items.len()),
        };
        for &(h, i) in items {
            t.insert(h, i);
        }
        t
    }

    fn insert(&mut self, hash: u64, idx: usize) {
        if self.nodes.is_empty() {
            self.nodes.push((hash, idx, Vec::new()));
            return;
        }
        let mut at = 0;
        loop {
            let d = distance(self.nodes[at].0, hash);
            match self.nodes[at].2.iter().find(|(cd, _)| *cd == d) {
                Some(&(_, child)) => at = child,
                None => {
                    let n = self.nodes.len();
                    self.nodes.push((hash, idx, Vec::new()));
                    self.nodes[at].2.push((d, n));
                    return;
                }
            }
        }
    }

    /// (caller's index, distance) of every entry within `max` bits of `hash`.
    pub fn within(&self, hash: u64, max: u32) -> Vec<(usize, u32)> {
        let mut out = Vec::new();
        if self.nodes.is_empty() {
            return out;
        }
        let mut stack = vec![0usize];
        while let Some(at) = stack.pop() {
            let (h, idx, children) = &self.nodes[at];
            let d = distance(*h, hash);
            if d <= max {
                out.push((*idx, d));
            }
            for &(cd, child) in children {
                if cd + max >= d && cd <= d + max {
                    stack.push(child);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: usize, h: usize) -> Vec<f32> {
        (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                    128.0 + 100.0 * (fx * 7.0).sin() * (fy * 3.0 + fx).cos()
                })
            })
            .collect()
    }

    #[test]
    fn same_picture_at_other_sizes_is_close() {
        let a = dhash(&thumb_of(&gradient(160, 120), 160, 120).unwrap()).unwrap();
        let b = dhash(&thumb_of(&gradient(640, 480), 640, 480).unwrap()).unwrap();
        assert!(distance(a, b) <= 3, "{}", distance(a, b));
    }

    #[test]
    fn plain_pictures_have_no_fingerprint() {
        assert_eq!(thumb_of(&[120.0; 100], 10, 10), None);
    }

    #[test]
    fn turns_undo_each_other() {
        let t = thumb_of(&gradient(64, 64), 64, 64).unwrap();
        assert_eq!(turn(&turn(&t, 1), 3), t);
        assert_eq!(turn(&turn(&t, 2), 2), t);
        for k in 4..8 {
            assert_eq!(turn(&turn(&t, k), k), t, "turn {k}");
        }
        assert_ne!(turn(&t, 1), t);
        // EXIF 6 (stored turned left) is shown with a clockwise quarter turn.
        assert_eq!(turn_for_orientation(6), 1);
        assert!(turn_swaps_sides(1) && !turn_swaps_sides(2));
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["p10.jpg", "p2.jpg", "P1.jpg", "cover.jpg"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["cover.jpg", "P1.jpg", "p2.jpg", "p10.jpg"]);
    }

    #[test]
    fn bk_tree_finds_close_hashes() {
        let items: Vec<(u64, usize)> = vec![(0, 0), (0b111, 1), (u64::MAX, 2), (0b1, 3)];
        let t = BkTree::new(&items);
        let mut got: Vec<usize> = t.within(0, 3).into_iter().map(|(i, _)| i).collect();
        got.sort();
        assert_eq!(got, vec![0, 1, 3]);
        assert_eq!(t.within(u64::MAX, 0), vec![(2, 0)]);
    }
}
