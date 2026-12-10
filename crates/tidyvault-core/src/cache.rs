//! Local SQLite cache of every file seen and its hashes, keyed by path and validated by
//! size + modified time. Re-scanning an unchanged folder reads nothing from disk, and files
//! from earlier batches can be compared against new ones without being re-walked.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

pub type Result<T> = rusqlite::Result<T>;

/// (path, size, mtime, partial hash, full hash) to store after hashing.
pub type HashRow = (String, u64, i64, Option<String>, Option<String>);

/// (path, size, mtime, category, metadata) to store after reading a file's information.
pub type MetaRow = (String, u64, i64, String, crate::metadata::FileMeta);

/// (path, size, mtime, fingerprint) to store after looking at a picture. `None`: the picture
/// could not be read or is plain, so it is not looked at again until it changes.
pub type PrintRow = (String, u64, i64, Option<crate::visual::Fingerprint>);

/// (path, size, mtime, inner-page fingerprints) to store after looking at a comic's pages.
pub type PagesRow = (String, u64, i64, Option<crate::visual::PagePrints>);

const SCHEMA_VERSION: i32 = 8;

/// Bump when the metadata readers change, so cached results from older readers are ignored.
pub const META_VERSION: i64 = 2;
/// Version for comics alone (3: ComicInfo.xml inside CBR; 4: CB7 and CBT), so other files
/// aren't read again.
pub const COMIC_META_VERSION: i64 = 4;

/// The metadata reader version for files of `category`.
pub fn meta_version(category: &str) -> i64 {
    if category == "comics" {
        COMIC_META_VERSION
    } else {
        META_VERSION
    }
}

pub struct Cache {
    pub(crate) conn: Connection,
}

/// A file row needed for library comparison.
#[derive(Debug, Clone)]
pub struct CachedFile {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    /// The file, or a folder it was found under, is hidden/system.
    pub hidden: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub files: u64,
    pub total_bytes: u64,
    pub hashed_files: u64,
}

impl Cache {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS files (
                    path         TEXT PRIMARY KEY,
                    size         INTEGER NOT NULL,
                    mtime        INTEGER NOT NULL,
                    partial_hash TEXT,
                    full_hash    TEXT,
                    seen_at      INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS files_size ON files(size);
                 CREATE INDEX IF NOT EXISTS files_full_hash ON files(full_hash);",
            )?;
        }
        if version < 2 {
            // v2: remember whether a file was found in a hidden location, so later batches
            // that exclude hidden files don't pull it back in from the library.
            conn.execute_batch("ALTER TABLE files ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;")?;
        }
        if version < 3 {
            // v3: history of every change made to files, used for undo.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS actions (
                    id         INTEGER PRIMARY KEY,
                    batch_id   INTEGER NOT NULL,
                    ts         INTEGER NOT NULL,
                    kind       TEXT NOT NULL,
                    path       TEXT NOT NULL,
                    other_path TEXT,
                    size       INTEGER NOT NULL,
                    undone     INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE INDEX IF NOT EXISTS actions_batch ON actions(batch_id);",
            )?;
        }
        if version < 4 {
            // v4: what Organize and Similar files read from each file (title, author...).
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS metadata (
                    path     TEXT PRIMARY KEY,
                    size     INTEGER NOT NULL,
                    mtime    INTEGER NOT NULL,
                    category TEXT NOT NULL,
                    version  INTEGER NOT NULL,
                    json     TEXT NOT NULL
                 );",
            )?;
        }
        if version < 5 {
            // v5: visual fingerprints of pictures and comic covers.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS fingerprints (
                    path    TEXT PRIMARY KEY,
                    size    INTEGER NOT NULL,
                    mtime   INTEGER NOT NULL,
                    version INTEGER NOT NULL,
                    hash    INTEGER,
                    width   INTEGER,
                    height  INTEGER
                 );",
            )?;
        }
        if version < 6 {
            // v6: a small grey thumbnail per picture, to find turned and mirrored copies.
            conn.execute_batch("ALTER TABLE fingerprints ADD COLUMN thumb BLOB;")?;
        }
        if version < 7 {
            // v7: sets of similar files the user said are not the same, as pairs of paths.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS dismissed (
                    a  TEXT NOT NULL,
                    b  TEXT NOT NULL,
                    ts INTEGER NOT NULL,
                    PRIMARY KEY (a, b)
                 );",
            )?;
        }
        if version < 8 {
            // v8: fingerprints of a few inner pages of each comic.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS page_prints (
                    path    TEXT PRIMARY KEY,
                    size    INTEGER NOT NULL,
                    mtime   INTEGER NOT NULL,
                    version INTEGER NOT NULL,
                    data    BLOB
                 );",
            )?;
        }
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self { conn })
    }

    /// Metadata read earlier for `files` (path, size, mtime, category), for those whose size,
    /// modified time and category still match and that were read by the current readers.
    pub fn cached_metadata(
        &self,
        files: &[(&str, u64, i64, &str)],
    ) -> Result<std::collections::HashMap<String, crate::metadata::FileMeta>> {
        let mut out = std::collections::HashMap::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT size, mtime, category, version, json FROM metadata WHERE path = ?1",
        )?;
        for (path, size, mtime, cat) in files {
            let row = stmt
                .query_row(params![path], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .optional()?;
            if let Some((s, m, c, v, json)) = row {
                if s as u64 == *size && m == *mtime && c == *cat && v == meta_version(cat) {
                    if let Ok(meta) = serde_json::from_str(&json) {
                        out.insert(path.to_string(), meta);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Remember metadata read from files: (path, size, mtime, category, metadata).
    pub fn store_metadata(&mut self, rows: &[MetaRow]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO metadata (path, size, mtime, category, version, json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (path, size, mtime, cat, meta) in rows {
                let json = serde_json::to_string(meta).unwrap_or_default();
                stmt.execute(params![
                    path,
                    *size as i64,
                    mtime,
                    cat,
                    meta_version(cat),
                    json
                ])?;
            }
        }
        tx.commit()
    }

    /// Fingerprints made earlier for `files` (path, size, mtime) that haven't changed since.
    /// A `None` value means the picture was looked at and had no usable fingerprint.
    /// `version`: [`crate::visual::FINGERPRINT_VERSION`] for images,
    /// [`crate::visual::COVER_VERSION`] for comic covers.
    pub fn cached_fingerprints(
        &self,
        files: &[(&str, u64, i64)],
        version: i64,
    ) -> Result<std::collections::HashMap<String, Option<crate::visual::Fingerprint>>> {
        let mut out = std::collections::HashMap::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT hash, width, height, thumb FROM fingerprints
             WHERE path = ?1 AND size = ?2 AND mtime = ?3 AND version = ?4",
        )?;
        for (path, size, mtime) in files {
            let row = stmt
                .query_row(params![path, *size as i64, mtime, version], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<Vec<u8>>>(3)?,
                    ))
                })
                .optional()?;
            if let Some((hash, w, h, thumb)) = row {
                let print = match (hash, thumb.and_then(|t| t.try_into().ok())) {
                    (Some(hash), Some(thumb)) => Some(crate::visual::Fingerprint {
                        hash: hash as u64,
                        width: w.unwrap_or(0) as u32,
                        height: h.unwrap_or(0) as u32,
                        thumb,
                    }),
                    (None, _) => None,
                    // A fingerprint without its thumbnail: make it again.
                    (Some(_), None) => continue,
                };
                out.insert(path.to_string(), print);
            }
        }
        Ok(out)
    }

    /// Remember fingerprints: (path, size, mtime, fingerprint).
    pub fn store_fingerprints(&mut self, rows: &[PrintRow], version: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO fingerprints
                   (path, size, mtime, version, hash, width, height, thumb)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (path, size, mtime, print) in rows {
                stmt.execute(params![
                    path,
                    *size as i64,
                    mtime,
                    version,
                    print.map(|p| p.hash as i64),
                    print.map(|p| p.width as i64),
                    print.map(|p| p.height as i64),
                    print.as_ref().map(|p| p.thumb.to_vec()),
                ])?;
            }
        }
        tx.commit()
    }

    /// Inner-page fingerprints made earlier for comics (path, size, mtime) that haven't
    /// changed since. A `None` value: the comic was looked at and has no usable pages.
    pub fn cached_page_prints(
        &self,
        files: &[(&str, u64, i64)],
    ) -> Result<std::collections::HashMap<String, Option<crate::visual::PagePrints>>> {
        let mut out = std::collections::HashMap::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT data FROM page_prints
             WHERE path = ?1 AND size = ?2 AND mtime = ?3 AND version = ?4",
        )?;
        for (path, size, mtime) in files {
            let row = stmt
                .query_row(
                    params![path, *size as i64, mtime, crate::visual::PAGES_VERSION],
                    |r| r.get::<_, Option<Vec<u8>>>(0),
                )
                .optional()?;
            if let Some(data) = row {
                let prints = data.and_then(|d| crate::visual::PagePrints::from_bytes(&d));
                out.insert(path.to_string(), prints);
            }
        }
        Ok(out)
    }

    /// Remember inner-page fingerprints: (path, size, mtime, prints).
    pub fn store_page_prints(&mut self, rows: &[PagesRow]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO page_prints (path, size, mtime, version, data)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (path, size, mtime, prints) in rows {
                stmt.execute(params![
                    path,
                    *size as i64,
                    mtime,
                    crate::visual::PAGES_VERSION,
                    prints.as_ref().map(|p| p.to_bytes()),
                ])?;
            }
        }
        tx.commit()
    }

    /// Remember that these files are not copies of each other (every pair of them).
    pub fn dismiss_set(&mut self, paths: &[String], now: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO dismissed (a, b, ts) VALUES (?1, ?2, ?3)",
            )?;
            for (i, a) in paths.iter().enumerate() {
                for b in &paths[i + 1..] {
                    let (a, b) = if a <= b { (a, b) } else { (b, a) };
                    stmt.execute(params![a, b, now])?;
                }
            }
        }
        tx.commit()
    }

    /// Whether every pair of these files was said not to be copies. A set with a file the
    /// user hasn't seen with the others yet is shown again.
    pub fn is_dismissed_set(&self, paths: &[String]) -> Result<bool> {
        if paths.len() < 2 {
            return Ok(false);
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT 1 FROM dismissed WHERE (a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)",
        )?;
        for (i, a) in paths.iter().enumerate() {
            for b in &paths[i + 1..] {
                if !stmt.exists(params![a, b])? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Forget every "not a match" choice. Returns how many pairs were forgotten.
    pub fn clear_dismissed(&mut self) -> Result<usize> {
        self.conn.execute("DELETE FROM dismissed", [])
    }

    /// Record files seen by a walk. Hashes are kept if size and mtime are unchanged,
    /// and cleared otherwise.
    pub fn upsert_seen(&mut self, files: &[CachedFile], now: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO files (path, size, mtime, seen_at, hidden) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(path) DO UPDATE SET
                   partial_hash = CASE WHEN files.size = excluded.size AND files.mtime = excluded.mtime
                                       THEN files.partial_hash ELSE NULL END,
                   full_hash    = CASE WHEN files.size = excluded.size AND files.mtime = excluded.mtime
                                       THEN files.full_hash ELSE NULL END,
                   size = excluded.size, mtime = excluded.mtime, seen_at = excluded.seen_at,
                   hidden = excluded.hidden",
            )?;
            for f in files {
                stmt.execute(params![f.path, f.size as i64, f.mtime, now, f.hidden])?;
            }
        }
        tx.commit()
    }

    /// Cached (partial, full) hashes for a file, only if size and mtime still match.
    pub fn hashes(
        &self,
        path: &str,
        size: u64,
        mtime: i64,
    ) -> Result<(Option<String>, Option<String>)> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT partial_hash, full_hash FROM files WHERE path = ?1 AND size = ?2 AND mtime = ?3",
        )?;
        Ok(stmt
            .query_row(params![path, size as i64, mtime], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .unwrap_or((None, None)))
    }

    /// Store computed hashes. `None` leaves an existing value alone.
    pub fn store_hashes(&mut self, rows: &[HashRow]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE files SET partial_hash = COALESCE(?4, partial_hash),
                                  full_hash    = COALESCE(?5, full_hash)
                 WHERE path = ?1 AND size = ?2 AND mtime = ?3",
            )?;
            for (path, size, mtime, partial, full) in rows {
                stmt.execute(params![path, *size as i64, mtime, partial, full])?;
            }
        }
        tx.commit()
    }

    /// Files remembered from earlier scans whose size is one of `sizes`.
    pub fn files_with_sizes(&mut self, sizes: &[u64]) -> Result<Vec<CachedFile>> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS wanted_sizes (size INTEGER PRIMARY KEY);
             DELETE FROM wanted_sizes;",
        )?;
        {
            let mut ins =
                tx.prepare_cached("INSERT OR IGNORE INTO wanted_sizes (size) VALUES (?1)")?;
            for s in sizes {
                ins.execute(params![*s as i64])?;
            }
        }
        let out = {
            let mut stmt = tx.prepare(
                "SELECT f.path, f.size, f.mtime, f.hidden FROM files f JOIN wanted_sizes w ON f.size = w.size",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(CachedFile {
                    path: r.get(0)?,
                    size: r.get::<_, i64>(1)? as u64,
                    mtime: r.get(2)?,
                    hidden: r.get(3)?,
                })
            })?;
            rows.collect::<Result<Vec<_>>>()?
        };
        tx.execute_batch("DELETE FROM wanted_sizes;")?;
        tx.commit()?;
        Ok(out)
    }

    /// Drop entries for files that no longer exist (deleted, moved, recycled).
    pub fn forget(&mut self, paths: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM files WHERE path = ?1")?;
            let mut meta = tx.prepare_cached("DELETE FROM metadata WHERE path = ?1")?;
            let mut prints = tx.prepare_cached("DELETE FROM fingerprints WHERE path = ?1")?;
            let mut pages = tx.prepare_cached("DELETE FROM page_prints WHERE path = ?1")?;
            let mut pairs = tx.prepare_cached("DELETE FROM dismissed WHERE a = ?1 OR b = ?1")?;
            for p in paths {
                pairs.execute(params![p])?;
                stmt.execute(params![p])?;
                meta.execute(params![p])?;
                prints.execute(params![p])?;
                pages.execute(params![p])?;
            }
        }
        tx.commit()
    }

    /// A file was moved or renamed on the same drive: keep its hashes under the new path.
    pub fn rename_path(&mut self, from: &str, to: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE OR REPLACE files SET path = ?2 WHERE path = ?1",
            params![from, to],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE metadata SET path = ?2 WHERE path = ?1",
            params![from, to],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE fingerprints SET path = ?2 WHERE path = ?1",
            params![from, to],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE page_prints SET path = ?2 WHERE path = ?1",
            params![from, to],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE dismissed SET a = ?2 WHERE a = ?1",
            params![from, to],
        )?;
        self.conn.execute(
            "UPDATE OR REPLACE dismissed SET b = ?2 WHERE b = ?1",
            params![from, to],
        )?;
        Ok(())
    }

    pub fn stats(&self) -> Result<CacheStats> {
        self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size), 0), COUNT(full_hash) FROM files",
            [],
            |r| {
                Ok(CacheStats {
                    files: r.get::<_, i64>(0)? as u64,
                    total_bytes: r.get::<_, i64>(1)? as u64,
                    hashed_files: r.get::<_, i64>(2)? as u64,
                })
            },
        )
    }

    /// Forget remembered files and hashes. The action history is kept so undo still works.
    pub fn clear(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "DELETE FROM files; DELETE FROM metadata; DELETE FROM fingerprints;
             DELETE FROM page_prints; VACUUM;",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, size: u64, mtime: i64) -> CachedFile {
        CachedFile {
            path: path.into(),
            size,
            mtime,
            hidden: false,
        }
    }

    #[test]
    fn hashes_survive_only_if_file_unchanged() {
        let mut c = Cache::open_in_memory().unwrap();
        c.upsert_seen(&[f("a", 10, 1), f("b", 10, 1)], 0).unwrap();
        c.store_hashes(&[
            ("a".into(), 10, 1, Some("pa".into()), Some("fa".into())),
            ("b".into(), 10, 1, Some("pb".into()), None),
        ])
        .unwrap();
        assert_eq!(
            c.hashes("a", 10, 1).unwrap(),
            (Some("pa".into()), Some("fa".into()))
        );
        // Same file seen again unchanged: hashes kept.
        c.upsert_seen(&[f("a", 10, 1)], 1).unwrap();
        assert_eq!(c.hashes("a", 10, 1).unwrap().1.as_deref(), Some("fa"));
        // Modified: hashes dropped.
        c.upsert_seen(&[f("a", 10, 2)], 2).unwrap();
        assert_eq!(c.hashes("a", 10, 2).unwrap(), (None, None));
        // Lookup with stale mtime finds nothing.
        assert_eq!(c.hashes("b", 10, 99).unwrap(), (None, None));
    }

    #[test]
    fn migrates_a_version_1_database() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files (path TEXT PRIMARY KEY, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
                                 partial_hash TEXT, full_hash TEXT, seen_at INTEGER NOT NULL);
             INSERT INTO files VALUES ('old', 10, 1, 'p', 'f', 0);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        let mut c = Cache::init(conn).unwrap();
        assert_eq!(c.hashes("old", 10, 1).unwrap().1.as_deref(), Some("f"));
        assert!(!c.files_with_sizes(&[10]).unwrap()[0].hidden);
        assert!(c.history(5).unwrap().is_empty());
    }

    #[test]
    fn page_prints_round_trip() {
        let mut c = Cache::open_in_memory().unwrap();
        let p = crate::visual::PagePrints {
            pages: 24,
            centers: [Some(7), None],
            around: [vec![7, 9], vec![3]],
        };
        c.store_page_prints(&[
            ("a".into(), 10, 1, Some(p.clone())),
            ("b".into(), 5, 1, None),
        ])
        .unwrap();
        let got = c
            .cached_page_prints(&[("a", 10, 1), ("b", 5, 1), ("a", 10, 2)])
            .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got["a"], Some(p));
        assert_eq!(got["b"], None);
        c.forget(&["a".into()]).unwrap();
        assert!(c.cached_page_prints(&[("a", 10, 1)]).unwrap().is_empty());
    }

    #[test]
    fn fingerprints_survive_only_if_file_unchanged() {
        let mut c = Cache::open_in_memory().unwrap();
        let p = crate::visual::Fingerprint {
            hash: u64::MAX - 5,
            width: 40,
            height: 30,
            thumb: [7; crate::visual::THUMB * crate::visual::THUMB],
        };
        let v = crate::visual::FINGERPRINT_VERSION;
        c.store_fingerprints(&[("a".into(), 10, 1, Some(p)), ("b".into(), 5, 1, None)], v)
            .unwrap();
        let got = c
            .cached_fingerprints(&[("a", 10, 1), ("b", 5, 1), ("a2", 1, 1)], v)
            .unwrap();
        assert_eq!(got.get("a"), Some(&Some(p)));
        assert_eq!(got.get("b"), Some(&None));
        assert!(!got.contains_key("a2"));
        assert!(c
            .cached_fingerprints(&[("a", 10, 2)], v)
            .unwrap()
            .is_empty());
        // Another version (covers) doesn't see image fingerprints.
        assert!(c
            .cached_fingerprints(&[("a", 10, 1)], v + 1)
            .unwrap()
            .is_empty());
        c.rename_path("a", "z").unwrap();
        assert_eq!(c.cached_fingerprints(&[("z", 10, 1)], v).unwrap().len(), 1);
        c.forget(&["z".into()]).unwrap();
        assert!(c
            .cached_fingerprints(&[("z", 10, 1)], v)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn dismissed_sets() {
        let mut c = Cache::open_in_memory().unwrap();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        c.dismiss_set(&s(&["b", "a", "c"]), 1).unwrap();
        assert!(c.is_dismissed_set(&s(&["a", "b"])).unwrap());
        assert!(c.is_dismissed_set(&s(&["c", "a", "b"])).unwrap());
        // A new file joined the set: show it again.
        assert!(!c.is_dismissed_set(&s(&["a", "b", "d"])).unwrap());
        c.rename_path("a", "z").unwrap();
        assert!(c.is_dismissed_set(&s(&["z", "b"])).unwrap());
        c.forget(&["b".into()]).unwrap();
        assert!(!c.is_dismissed_set(&s(&["z", "b"])).unwrap());
        assert!(c.is_dismissed_set(&s(&["z", "c"])).unwrap());
        assert_eq!(c.clear_dismissed().unwrap(), 1);
        assert!(!c.is_dismissed_set(&s(&["z", "c"])).unwrap());
    }

    #[test]
    fn finds_files_by_size_and_forgets() {
        let mut c = Cache::open_in_memory().unwrap();
        c.upsert_seen(&[f("a", 10, 1), f("b", 20, 1), f("c", 10, 1)], 0)
            .unwrap();
        let mut got: Vec<_> = c
            .files_with_sizes(&[10, 30])
            .unwrap()
            .into_iter()
            .map(|x| x.path)
            .collect();
        got.sort();
        assert_eq!(got, vec!["a", "c"]);
        c.forget(&["a".into()]).unwrap();
        assert_eq!(c.files_with_sizes(&[10]).unwrap().len(), 1);
        assert_eq!(c.stats().unwrap().files, 2);
    }
}
