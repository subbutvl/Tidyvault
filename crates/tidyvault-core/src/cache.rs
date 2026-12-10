//! Local SQLite cache of every file seen and its hashes, keyed by path and validated by
//! size + modified time. Re-scanning an unchanged folder reads nothing from disk, and files
//! from earlier batches can be compared against new ones without being re-walked.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

pub type Result<T> = rusqlite::Result<T>;

/// (path, size, mtime, partial hash, full hash) to store after hashing.
pub type HashRow = (String, u64, i64, Option<String>, Option<String>);

const SCHEMA_VERSION: i32 = 3;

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
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self { conn })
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

    /// A file was moved: keep its hashes under the new path.
    pub fn rename_path(&mut self, from: &str, to: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM files WHERE path = ?1", params![to])?;
        tx.execute(
            "UPDATE files SET path = ?2 WHERE path = ?1",
            params![from, to],
        )?;
        tx.commit()
    }

    /// Drop entries for files that no longer exist (deleted, moved, recycled).
    pub fn forget(&mut self, paths: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM files WHERE path = ?1")?;
            for p in paths {
                stmt.execute(params![p])?;
            }
        }
        tx.commit()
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
        self.conn.execute_batch("DELETE FROM files; VACUUM;")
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
