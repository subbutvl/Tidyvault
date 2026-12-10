//! Play length of movies and audio, read from the container headers only (a few small reads,
//! never the whole file): Matroska/WebM, MP4/MOV, AVI, and every audio format `lofty` knows.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Length in milliseconds, if the file says.
pub fn media_duration_ms(path: &Path) -> Option<u64> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ms = match ext.as_str() {
        "mkv" | "webm" | "mka" | "mk3d" => matroska(path),
        "mp4" | "m4v" | "mov" | "m4a" | "m4b" | "3gp" => mp4(path),
        "avi" => avi(path),
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "aac" | "aiff" | "ape" | "wv" | "wma" => {
            audio(path)
        }
        _ => None,
    }?;
    // Ignore nonsense: zero, or longer than a week.
    (ms > 0 && ms < 7 * 24 * 3_600_000).then_some(ms)
}

fn audio(path: &Path) -> Option<u64> {
    use lofty::prelude::*;
    let file = lofty::read_from_path(path).ok()?;
    Some(file.properties().duration().as_millis() as u64)
}

fn read_exact_at(f: &mut File, pos: u64, buf: &mut [u8]) -> Option<()> {
    f.seek(SeekFrom::Start(pos)).ok()?;
    f.read_exact(buf).ok()
}

// ---- MP4 / MOV ----------------------------------------------------------------------------

/// Walk the boxes in `[start, end)` and return the position and end of the first `kind`.
fn find_box(f: &mut File, start: u64, end: u64, kind: &[u8; 4]) -> Option<(u64, u64)> {
    let mut pos = start;
    for _ in 0..10_000 {
        if pos + 8 > end {
            return None;
        }
        let mut h = [0u8; 8];
        read_exact_at(f, pos, &mut h)?;
        let mut size = u32::from_be_bytes(h[..4].try_into().ok()?) as u64;
        let mut header = 8;
        if size == 1 {
            let mut big = [0u8; 8];
            read_exact_at(f, pos + 8, &mut big)?;
            size = u64::from_be_bytes(big);
            header = 16;
        } else if size == 0 {
            size = end - pos;
        }
        if size < header {
            return None;
        }
        if &h[4..8] == kind {
            return Some((pos + header, (pos + size).min(end)));
        }
        pos = pos.checked_add(size)?;
    }
    None
}

fn mp4(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let (moov, moov_end) = find_box(&mut f, 0, len, b"moov")?;
    let (mvhd, _) = find_box(&mut f, moov, moov_end, b"mvhd")?;
    let mut b = [0u8; 32];
    read_exact_at(&mut f, mvhd, &mut b)?;
    let (scale, dur) = if b[0] == 1 {
        (
            u32::from_be_bytes(b[20..24].try_into().ok()?) as u64,
            u64::from_be_bytes(b[24..32].try_into().ok()?),
        )
    } else {
        (
            u32::from_be_bytes(b[12..16].try_into().ok()?) as u64,
            u32::from_be_bytes(b[16..20].try_into().ok()?) as u64,
        )
    };
    (scale > 0).then(|| dur.saturating_mul(1000) / scale)
}

// ---- AVI ----------------------------------------------------------------------------------

fn avi(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut head = Vec::new();
    (&mut f).take(4096).read_to_end(&mut head).ok()?;
    if head.len() < 12 || &head[..4] != b"RIFF" || &head[8..12] != b"AVI " {
        return None;
    }
    let at = head.windows(4).position(|w| w == b"avih")? + 8;
    let u32_at = |o: usize| -> Option<u64> {
        Some(u32::from_le_bytes(head.get(o..o + 4)?.try_into().ok()?) as u64)
    };
    let us_per_frame = u32_at(at)?;
    let frames = u32_at(at + 16)?;
    Some(us_per_frame * frames / 1000)
}

// ---- Matroska / WebM ----------------------------------------------------------------------

/// An EBML element id (marker bits kept) at `pos`; returns (id, length in bytes).
fn ebml_id(b: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *b.get(pos)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 4 {
        return None;
    }
    let mut id = 0u32;
    for i in 0..len {
        id = (id << 8) | *b.get(pos + i)? as u32;
    }
    Some((id, len))
}

/// An EBML size at `pos`; returns (size or None if unknown, length in bytes).
fn ebml_size(b: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let first = *b.get(pos)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let mut v = (first as u64) & (0xFF >> len);
    let mut all_ones = v == (0xFF >> len) as u64;
    for i in 1..len {
        let byte = *b.get(pos + i)?;
        all_ones &= byte == 0xFF;
        v = (v << 8) | byte as u64;
    }
    Some(((!all_ones).then_some(v), len))
}

const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const CLUSTER: u32 = 0x1F43_B675;
const TIMECODE_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;

fn matroska(path: &Path) -> Option<u64> {
    let f = File::open(path).ok()?;
    let mut b = Vec::new();
    // Segment Info sits near the start, after the EBML header and usually a SeekHead, so
    // read a little first and only read more for files that put something big before it.
    let mut reader = f.take(64 * 1024);
    reader.read_to_end(&mut b).ok()?;
    if let Some(ms) = matroska_in(&b) {
        return Some(ms);
    }
    if b.len() < 64 * 1024 || b.get(..4)? != [0x1A, 0x45, 0xDF, 0xA3] {
        return None;
    }
    let f = reader.into_inner();
    f.take((1 << 20) - 64 * 1024).read_to_end(&mut b).ok()?;
    matroska_in(&b)
}

fn matroska_in(b: &[u8]) -> Option<u64> {
    if b.get(..4)? != [0x1A, 0x45, 0xDF, 0xA3] {
        return None;
    }
    let (_, id_len) = ebml_id(b, 0)?;
    let (size, size_len) = ebml_size(b, id_len)?;
    let mut pos = id_len + size_len + size? as usize;
    // Find the Segment, then look through its children for Info.
    let (id, l) = ebml_id(b, pos)?;
    if id != SEGMENT {
        return None;
    }
    let (_, sl) = ebml_size(b, pos + l)?;
    pos += l + sl;
    while pos < b.len() {
        let (id, l) = ebml_id(b, pos)?;
        let (size, sl) = ebml_size(b, pos + l)?;
        let body = pos + l + sl;
        if id == CLUSTER {
            return None; // media data starts; no Info before it
        }
        let size = size? as usize;
        if id == INFO {
            return matroska_info(b.get(body..body + size)?);
        }
        pos = body + size;
    }
    None
}

fn matroska_info(b: &[u8]) -> Option<u64> {
    let mut scale: u64 = 1_000_000; // nanoseconds per tick (default)
    let mut ticks: Option<f64> = None;
    let mut pos = 0;
    while pos < b.len() {
        let (id, l) = ebml_id(b, pos)?;
        let (size, sl) = ebml_size(b, pos + l)?;
        let size = size? as usize;
        let body = b.get(pos + l + sl..pos + l + sl + size)?;
        match id {
            TIMECODE_SCALE => scale = body.iter().fold(0u64, |v, &x| (v << 8) | x as u64),
            DURATION => {
                ticks = match size {
                    4 => Some(f32::from_be_bytes(body.try_into().ok()?) as f64),
                    8 => Some(f64::from_be_bytes(body.try_into().ok()?)),
                    _ => None,
                }
            }
            _ => {}
        }
        pos += l + sl + size;
    }
    let ns = ticks? * scale as f64;
    (ns.is_finite() && ns > 0.0).then(|| (ns / 1_000_000.0) as u64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A minimal Matroska file of `secs` seconds (header + Segment > SeekHead, Info).
    pub(crate) fn mkv_bytes(secs: f64) -> Vec<u8> {
        let mut info = vec![0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]; // TimecodeScale 1_000_000
        info.extend_from_slice(&[0x44, 0x89, 0x88]);
        info.extend_from_slice(&(secs * 1000.0).to_be_bytes());
        let mut seg = vec![0x11, 0x4D, 0x9B, 0x74, 0x82, 0xEC, 0x80]; // empty-ish SeekHead
        seg.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x80 | info.len() as u8]);
        seg.extend_from_slice(&info);
        seg.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0x81, 0x00]);
        let mut out = vec![0x1A, 0x45, 0xDF, 0xA3, 0x84, 0x42, 0x86, 0x81, 0x01];
        // Segment with unknown size, as live-written files have.
        out.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        out.extend_from_slice(&seg);
        out
    }

    pub(crate) fn mp4_bytes(secs: u32) -> Vec<u8> {
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&600u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&(secs * 600).to_be_bytes());
        let mut out = Vec::new();
        out.extend_from_slice(&24u32.to_be_bytes());
        out.extend_from_slice(b"ftypisom\0\0\0\0isommp41");
        out.extend_from_slice(&16u32.to_be_bytes());
        out.extend_from_slice(b"mdat12345678");
        out.extend_from_slice(&(8 + 8 + mvhd.len() as u32).to_be_bytes());
        out.extend_from_slice(b"moov");
        out.extend_from_slice(&(8 + mvhd.len() as u32).to_be_bytes());
        out.extend_from_slice(b"mvhd");
        out.extend_from_slice(&mvhd);
        out
    }

    fn avi_bytes(secs: u32) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0AVI LIST\0\0\0\0hdrlavih\x38\0\0\0".to_vec();
        let mut hdr = vec![0u8; 56];
        hdr[0..4].copy_from_slice(&40_000u32.to_le_bytes()); // 25 fps
        hdr[16..20].copy_from_slice(&(secs * 25).to_le_bytes());
        out.extend_from_slice(&hdr);
        out
    }

    #[test]
    fn reads_container_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: Vec<u8>| {
            let p = dir.path().join(name);
            std::fs::File::create(&p)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            p
        };
        assert_eq!(
            media_duration_ms(&write("a.mkv", mkv_bytes(6960.5))),
            Some(6_960_500)
        );
        assert_eq!(
            media_duration_ms(&write("a.mp4", mp4_bytes(7000))),
            Some(7_000_000)
        );
        assert_eq!(
            media_duration_ms(&write("a.avi", avi_bytes(5400))),
            Some(5_400_000)
        );
        assert_eq!(
            media_duration_ms(&write("b.mkv", b"not a movie".to_vec())),
            None
        );
        // A large element (e.g. attachments) before Info: found by the second, larger read.
        let mut big = mkv_bytes(100.0);
        let seg_children = 9 + 12;
        let mut void = vec![0xEC, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x86, 0xA0]; // 100_000 bytes
        void.extend(std::iter::repeat_n(0u8, 100_000));
        big.splice(seg_children..seg_children, void);
        assert_eq!(media_duration_ms(&write("big.mkv", big)), Some(100_000));
        assert_eq!(media_duration_ms(&write("b.mp4", vec![0; 64])), None);
        assert_eq!(media_duration_ms(&write("c.txt", mp4_bytes(5))), None);
    }
}
