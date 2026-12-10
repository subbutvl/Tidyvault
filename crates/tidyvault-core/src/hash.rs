//! Content hashing. A cheap "partial" hash (start + end of the file) filters out most
//! same-size files; only the survivors get a full read.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Bytes read from the start and from the end for the partial hash.
pub const PARTIAL_CHUNK: u64 = 64 * 1024;
/// Files up to this size are hashed fully in the partial step (reading them twice would be silly).
pub const SMALL_FILE: u64 = 4 * PARTIAL_CHUNK;
const BUF_SIZE: usize = 1024 * 1024;

#[derive(Debug)]
pub enum HashError {
    Io(io::Error),
    Cancelled,
}

impl From<io::Error> for HashError {
    fn from(e: io::Error) -> Self {
        HashError::Io(e)
    }
}

/// Result of the partial step. `full` is filled in when the file was small enough to hash whole.
pub struct PartialHash {
    pub partial: String,
    pub full: Option<String>,
}

pub fn partial_hash(
    path: &Path,
    size: u64,
    bytes_read: &AtomicU64,
) -> Result<PartialHash, HashError> {
    let mut f = File::open(path)?;
    if size <= SMALL_FILE {
        let mut buf = Vec::with_capacity(size as usize);
        f.read_to_end(&mut buf)?;
        bytes_read.fetch_add(buf.len() as u64, Ordering::Relaxed);
        if buf.len() as u64 != size {
            return Err(HashError::Io(io::Error::other(
                "file changed size while scanning",
            )));
        }
        let h = blake3::hash(&buf).to_hex().to_string();
        return Ok(PartialHash {
            partial: h.clone(),
            full: Some(h),
        });
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&size.to_le_bytes());
    let mut buf = vec![0u8; PARTIAL_CHUNK as usize];
    f.read_exact(&mut buf)?;
    hasher.update(&buf);
    f.seek(SeekFrom::Start(size - PARTIAL_CHUNK))?;
    f.read_exact(&mut buf)?;
    hasher.update(&buf);
    bytes_read.fetch_add(2 * PARTIAL_CHUNK, Ordering::Relaxed);
    Ok(PartialHash {
        partial: hasher.finalize().to_hex().to_string(),
        full: None,
    })
}

/// Hash the whole file, checking `cancel` between chunks so big movies can be interrupted.
pub fn full_hash(
    path: &Path,
    cancel: &AtomicBool,
    bytes_read: &AtomicU64,
) -> Result<String, HashError> {
    let mut f = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF_SIZE];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(HashError::Cancelled);
        }
        let n = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        hasher.update(&buf[..n]);
        bytes_read.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        File::create(&p).unwrap().write_all(data).unwrap();
        p
    }

    #[test]
    fn small_files_get_full_hash_in_partial_step() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "a", b"hello");
        let n = AtomicU64::new(0);
        let ph = partial_hash(&p, 5, &n).unwrap();
        assert_eq!(ph.full.as_deref(), Some(ph.partial.as_str()));
        let full = full_hash(&p, &AtomicBool::new(false), &n).unwrap();
        assert_eq!(ph.full.unwrap(), full);
    }

    #[test]
    fn partial_ignores_middle_but_full_does_not() {
        let d = tempfile::tempdir().unwrap();
        let size = (SMALL_FILE * 2) as usize;
        let a = vec![1u8; size];
        let mut b = a.clone();
        b[size / 2] = 2;
        let pa = write(d.path(), "a", &a);
        let pb = write(d.path(), "b", &b);
        let n = AtomicU64::new(0);
        let c = AtomicBool::new(false);
        assert_eq!(
            partial_hash(&pa, size as u64, &n).unwrap().partial,
            partial_hash(&pb, size as u64, &n).unwrap().partial
        );
        assert_ne!(
            full_hash(&pa, &c, &n).unwrap(),
            full_hash(&pb, &c, &n).unwrap()
        );
    }

    #[test]
    fn full_hash_honours_cancel() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "a", &[0u8; 10]);
        let r = full_hash(&p, &AtomicBool::new(true), &AtomicU64::new(0));
        assert!(matches!(r, Err(HashError::Cancelled)));
    }
}
