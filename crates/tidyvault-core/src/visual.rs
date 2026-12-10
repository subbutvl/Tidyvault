//! Visual fingerprints: a 64-bit "difference hash" of a picture, so the same picture saved at
//! another size, quality or format can be found. Used for images and for comic covers (the
//! first picture inside a CBZ).
//!
//! The picture is shrunk to 9×8 grey squares and each bit says whether a square is brighter
//! than its right-hand neighbour. Copies of one picture differ in only a few bits; different
//! pictures differ in about half of them. Rotated, mirrored or heavily cropped copies are not
//! matched.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// Bump when the way fingerprints are made changes, so cached ones are made again.
pub const FINGERPRINT_VERSION: i64 = 1;

/// Pictures bigger than this (in bytes) are not read.
const MAX_PICTURE_BYTES: u64 = 256 << 20;
/// Pictures wider or taller than this are not decoded.
const MAX_SIDE: u32 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub hash: u64,
    pub width: u32,
    pub height: u32,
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
    let ext = ext_of(&name);
    if ext == "jpg" || ext == "jpeg" {
        return fingerprint_jpeg(BufReader::new(File::open(path).ok()?));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    File::open(path).ok()?.read_to_end(&mut bytes).ok()?;
    fingerprint_bytes(&bytes, &ext)
}

/// Fingerprint of a comic's cover: the first picture in a CBZ, in page order.
pub fn fingerprint_cbz_cover(path: &Path) -> Option<Fingerprint> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let mut names: Vec<String> = zip
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            is_picture_name(n)
                && !lower.starts_with("__macosx/")
                && !lower.rsplit('/').next().unwrap_or("").starts_with('.')
        })
        .collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    let first = names.first()?;
    let entry = zip.by_name(first).ok()?;
    if entry.size() > MAX_PICTURE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.take(MAX_PICTURE_BYTES).read_to_end(&mut bytes).ok()?;
    fingerprint_bytes(&bytes, &ext_of(first))
}

/// Fingerprint of a picture held in memory; `ext` is its lower-case extension.
pub fn fingerprint_bytes(bytes: &[u8], ext: &str) -> Option<Fingerprint> {
    if ext == "jpg" || ext == "jpeg" {
        return fingerprint_jpeg(bytes);
    }
    let format = match ext {
        "png" => image::ImageFormat::Png,
        "gif" => image::ImageFormat::Gif,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        "tif" | "tiff" => image::ImageFormat::Tiff,
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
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
    from_grey(&grey, w, h).map(|hash| Fingerprint {
        hash,
        width: w,
        height: h,
    })
}

/// JPEG: decoded at 1/8 size where possible, which is many times faster for photos.
fn fingerprint_jpeg<R: Read>(reader: R) -> Option<Fingerprint> {
    let mut dec = jpeg_decoder::Decoder::new(reader);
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
    from_grey(&grey, sw as u32, sh as u32).map(|hash| Fingerprint {
        hash,
        width: w,
        height: h,
    })
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

/// Difference hash of a grey picture of `w`×`h` values.
fn from_grey(grey: &[f32], w: u32, h: u32) -> Option<u64> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || grey.len() < w * h {
        return None;
    }
    // Average into 9×8 cells; each cell covers a share of whole and part pixels.
    const CW: usize = 9;
    const CH: usize = 8;
    let mut cells = [[0f32; CW]; CH];
    for (cy, row) in cells.iter_mut().enumerate() {
        let y0 = cy * h / CH;
        let y1 = ((cy + 1) * h / CH).max(y0 + 1).min(h);
        for (cx, cell) in row.iter_mut().enumerate() {
            let x0 = cx * w / CW;
            let x1 = ((cx + 1) * w / CW).max(x0 + 1).min(w);
            let mut sum = 0f32;
            for y in y0..y1 {
                let line = &grey[y * w..y * w + w];
                sum += line[x0..x1].iter().sum::<f32>();
            }
            *cell = sum / ((y1 - y0) * (x1 - x0)) as f32;
        }
    }
    // A plain picture (all one colour, or nearly) has no shape to compare.
    let (lo, hi) = cells
        .iter()
        .flatten()
        .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    if hi - lo < 8.0 {
        return None;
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

    fn gradient(w: u32, h: u32) -> Vec<f32> {
        (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| ((x * 7 + y * 3) % 256) as f32 + (x ^ y) as f32 % 40.0)
            })
            .collect()
    }

    #[test]
    fn same_picture_at_other_sizes_is_close() {
        let a = from_grey(&gradient(90, 80), 90, 80).unwrap();
        // Same pattern at double size: every cell averages the same values.
        let big: Vec<f32> = (0..160)
            .flat_map(|y| (0..180).map(move |x| (x / 2, y / 2)))
            .map(|(x, y)| gradient(90, 80)[(y * 90 + x) as usize])
            .collect();
        let b = from_grey(&big, 180, 160).unwrap();
        assert!(distance(a, b) <= 2, "{}", distance(a, b));
    }

    #[test]
    fn plain_pictures_have_no_fingerprint() {
        assert_eq!(from_grey(&vec![120.0; 100], 10, 10), None);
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
