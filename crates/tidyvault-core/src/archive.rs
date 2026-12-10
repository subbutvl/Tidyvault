//! Reading single entries from comic archives: CBZ (ZIP), CBR (RAR), CB7 (7-Zip) and CBT (tar).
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
    SevenZ,
    Tar,
}

/// What kind of archive `path` is, by its first bytes.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let mut head = Vec::with_capacity(512);
    File::open(path)
        .ok()?
        .take(512)
        .read_to_end(&mut head)
        .ok()?;
    let magic = head.as_slice();
    if magic.starts_with(b"PK\x03\x04") || magic.starts_with(b"PK\x05\x06") {
        Some(Kind::Zip)
    } else if magic.starts_with(b"Rar!\x1a\x07") {
        Some(Kind::Rar)
    } else if magic.starts_with(b"7z\xbc\xaf\x27\x1c") {
        Some(Kind::SevenZ)
    } else if magic.len() >= 262 && &magic[257..262] == b"ustar" {
        Some(Kind::Tar)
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
        Kind::SevenZ => Some(
            sevenz_rust2::Archive::open(path)
                .ok()?
                .files
                .iter()
                .filter(|e| !e.is_directory())
                .map(|e| e.name().replace('\\', "/"))
                .collect(),
        ),
        Kind::Tar => {
            let mut archive = tar::Archive::new(File::open(path).ok()?);
            Some(
                archive
                    .entries()
                    .ok()?
                    .filter_map(|e| e.ok())
                    .filter(|e| e.header().entry_type().is_file())
                    .filter_map(|e| Some(e.path().ok()?.to_string_lossy().replace('\\', "/")))
                    .collect(),
            )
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
        Kind::SevenZ => {
            let mut reader =
                sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()).ok()?;
            let entry = reader
                .archive()
                .files
                .iter()
                .find(|e| !e.is_directory() && e.name().replace('\\', "/") == name)?;
            if entry.size() > max {
                return None;
            }
            let stored = entry.name().to_string();
            reader.read_file(&stored).ok()
        }
        Kind::Tar => {
            let mut archive = tar::Archive::new(File::open(path).ok()?);
            for entry in archive.entries().ok()? {
                let mut entry = entry.ok()?;
                let here = entry.path().ok()?.to_string_lossy().replace('\\', "/");
                if here == name && entry.header().entry_type().is_file() {
                    if entry.size() > max {
                        return None;
                    }
                    let mut bytes = Vec::with_capacity(entry.size() as usize);
                    (&mut entry).take(max).read_to_end(&mut bytes).ok()?;
                    return Some(bytes);
                }
            }
            None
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
