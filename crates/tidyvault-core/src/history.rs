//! Log of every change Tidyvault makes to files (recycle, hard-link merge, organize moves), grouped into
//! batches (one click = one batch), so a batch can be reviewed and undone later.

use crate::cache::{Cache, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    /// `path` was moved to the Recycle Bin; `other_path` is the copy that was kept.
    Recycle,
    /// `path` was replaced by a hard link to `other_path`.
    Hardlink,
    /// `path` (the original location) was moved to `other_path` by Organize.
    Move,
}

impl ActionKind {
    fn as_str(self) -> &'static str {
        match self {
            ActionKind::Recycle => "recycle",
            ActionKind::Hardlink => "hardlink",
            ActionKind::Move => "move",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "recycle" => Some(ActionKind::Recycle),
            "hardlink" => Some(ActionKind::Hardlink),
            "move" => Some(ActionKind::Move),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: i64,
    /// When this change was made (Unix epoch milliseconds).
    pub ts: i64,
    pub kind: ActionKind,
    pub path: String,
    pub other_path: Option<String>,
    pub size: u64,
    pub undone: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryBatch {
    pub batch_id: i64,
    /// Unix epoch milliseconds.
    pub ts: i64,
    pub items: Vec<HistoryItem>,
}

pub struct LogEntry<'a> {
    pub kind: ActionKind,
    pub path: &'a str,
    pub other_path: Option<&'a str>,
    pub size: u64,
}

impl Cache {
    pub fn log_actions(&mut self, batch_id: i64, ts: i64, entries: &[LogEntry]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO actions (batch_id, ts, kind, path, other_path, size)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for e in entries {
                stmt.execute(params![
                    batch_id,
                    ts,
                    e.kind.as_str(),
                    e.path,
                    e.other_path,
                    e.size as i64
                ])?;
            }
        }
        tx.commit()
    }

    /// The most recent `limit` batches, newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<HistoryBatch>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.batch_id, a.ts, a.id, a.kind, a.path, a.other_path, a.size, a.undone
             FROM actions a
             JOIN (SELECT DISTINCT batch_id FROM actions ORDER BY batch_id DESC LIMIT ?1) b
               ON a.batch_id = b.batch_id
             ORDER BY a.batch_id DESC, a.id ASC",
        )?;
        let mut batches: BTreeMap<i64, HistoryBatch> = BTreeMap::new();
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        for row in rows {
            let (batch_id, ts, id, kind, path, other_path, size, undone) = row?;
            let Some(kind) = ActionKind::parse(&kind) else {
                continue;
            };
            batches
                .entry(batch_id)
                .or_insert_with(|| HistoryBatch {
                    batch_id,
                    ts: batch_id,
                    items: Vec::new(),
                })
                .items
                .push(HistoryItem {
                    id,
                    ts,
                    kind,
                    path,
                    other_path,
                    size: size as u64,
                    undone,
                });
        }
        Ok(batches.into_values().rev().collect())
    }

    pub fn batch_items(&self, batch_id: i64) -> Result<Vec<HistoryItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, path, other_path, size, undone, ts FROM actions WHERE batch_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![batch_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, path, other_path, size, undone, ts) = row?;
            if let Some(kind) = ActionKind::parse(&kind) {
                out.push(HistoryItem {
                    id,
                    ts,
                    kind,
                    path,
                    other_path,
                    size: size as u64,
                    undone,
                });
            }
        }
        Ok(out)
    }

    /// Fails if the database cannot be written (read-only, locked, disk full...).
    pub fn check_writable(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")
    }

    pub fn mark_undone(&mut self, ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("UPDATE actions SET undone = 1 WHERE id = ?1")?;
            for id in ids {
                stmt.execute(params![id])?;
            }
        }
        tx.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_and_lists_batches_newest_first() {
        let mut c = Cache::open_in_memory().unwrap();
        let e = |p: &'static str| LogEntry {
            kind: ActionKind::Recycle,
            path: p,
            other_path: Some("k"),
            size: 5,
        };
        c.log_actions(1, 100, &[e("a"), e("b")]).unwrap();
        c.log_actions(2, 200, &[e("c")]).unwrap();
        let h = c.history(10).unwrap();
        assert_eq!(h.iter().map(|b| b.batch_id).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(h[1].items.len(), 2);
        assert_eq!(c.history(1).unwrap().len(), 1);
        let ids: Vec<i64> = c.batch_items(1).unwrap().iter().map(|i| i.id).collect();
        c.mark_undone(&ids[..1]).unwrap();
        let items = c.batch_items(1).unwrap();
        assert!(items[0].undone && !items[1].undone);
    }
}
