//! Reading single entries from comic archives: CBZ (ZIP) and CBR (RAR).
//!
//! The kind is read from the file's first bytes, not its extension: a `.cbr` that is really a
//! ZIP (or the other way round) is common. RAR archives are read with the bundled UnRAR code,
//! which only extracts; nothing here writes archives.

use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Rar,
}

/// What kind of archive `path` is, by its first bytes.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let mut magic = [0u8; 7];
    let mut f = File::open(path).ok()?;
    let n = f.read(&mut magic).ok()?;
    let magic = &magic[..n];
    if magic.starts_with(b"PK\x03\x04") || magic.starts_with(b"PK\x05\x06") {
        Some(Kind::Zip)
    } else if magic.starts_with(b"Rar!\x1a\x07") {
        Some(Kind::Rar)
    } else {
        None
    }
}

/// Names of the files in the archive (folders left out), in stored order.
pub fn entry_names(path: &Path) -> Option<Vec<String>> {
    match kind_of(path)? {
        Kind::Zip => {
            let zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
            Some(
                zip.file_names()
                    .filter_map(|n| n.ok().map(|n| n.into_owned()))
                    .filter(|n| !n.ends_with('/'))
                    .collect(),
            )
        }
        Kind::Rar => {
            let mut out = Vec::new();
            let mut archive = unrar::Archive::new(path).open_for_listing().ok()?;
            loop {
                let Ok(Some(header)) = archive.read_header() else {
                    break;
                };
                let entry = header.entry();
                if !entry.is_directory() {
                    out.push(rar_name(&entry.filename));
                }
                match header.skip() {
                    Ok(next) => archive = next,
                    Err(_) => break,
                }
            }
            Some(out)
        }
    }
}

/// The bytes of entry `name`, if it is at most `max` bytes once unpacked.
pub fn read_entry(path: &Path, name: &str, max: u64) -> Option<Vec<u8>> {
    match kind_of(path)? {
        Kind::Zip => {
            let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
            let entry = zip.by_name(name).ok()?;
            if entry.size() > max {
                return None;
            }
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry.take(max).read_to_end(&mut bytes).ok()?;
            Some(bytes)
        }
        Kind::Rar => {
            let mut archive = unrar::Archive::new(path).open_for_processing().ok()?;
            loop {
                let header = archive.read_header().ok()??;
                let entry = header.entry();
                if !entry.is_directory() && rar_name(&entry.filename) == name {
                    if entry.unpacked_size > max {
                        return None;
                    }
                    let (bytes, _) = header.read().ok()?;
                    return Some(bytes);
                }
                archive = header.skip().ok()?;
            }
        }
    }
}

/// RAR names use the system's separator; compare them with `/` like ZIP names.
fn rar_name(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Find an entry by name, ignoring case, and return its stored name.
pub fn find_entry(names: &[String], wanted: &str) -> Option<String> {
    names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(wanted))
        .cloned()
}
