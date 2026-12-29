use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize)]
pub struct EventRow {
    pub id: i64,
    pub ts: String,
    pub level: String,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessageRow {
    pub id: i64,
    pub kind: String,
    pub channel: String,
    pub sender: String,
    pub body: String,
    pub ts: String,
    pub direction: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatChannelSummary {
    pub kind: String,
    pub channel: String,
    pub last_ts: String,
    pub last_body: String,
}

pub type ShareCacheUpsert = (String, i64, u64, Vec<(u32, u32)>);

#[derive(Debug, Clone)]
pub struct CachedAudioMeta {
    pub mtime_secs: i64,
    pub size: u64,
    pub attributes: Vec<(u32, u32)>,
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS share_cache (
                real_path TEXT PRIMARY KEY,
                mtime_secs INTEGER NOT NULL,
                size INTEGER NOT NULL,
                attributes_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                level TEXT NOT NULL,
                kind TEXT NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_id ON events(id DESC);

            CREATE TABLE IF NOT EXISTS chat_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                channel TEXT NOT NULL,
                sender TEXT NOT NULL,
                body TEXT NOT NULL,
                ts TEXT NOT NULL,
                direction TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_chat_channel ON chat_messages(kind, channel, id DESC);
            ",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn load_share_cache(&self) -> Result<HashMap<String, CachedAudioMeta>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT real_path, mtime_secs, size, attributes_json FROM share_cache")?;
        let rows = stmt.query_map([], |row| {
            let path: String = row.get(0)?;
            let mtime_secs: i64 = row.get(1)?;
            let size: i64 = row.get(2)?;
            let attrs_json: String = row.get(3)?;
            let attributes: Vec<(u32, u32)> = serde_json::from_str(&attrs_json).unwrap_or_default();
            Ok((
                path,
                CachedAudioMeta {
                    mtime_secs,
                    size: size.max(0) as u64,
                    attributes,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub fn upsert_share_cache_batch(&self, entries: &[ShareCacheUpsert]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO share_cache (real_path, mtime_secs, size, attributes_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(real_path) DO UPDATE SET
                   mtime_secs = excluded.mtime_secs,
                   size = excluded.size,
                   attributes_json = excluded.attributes_json",
            )?;
            for (path, mtime, size, attrs) in entries {
                let json = serde_json::to_string(attrs)?;
                stmt.execute(params![path, *mtime, *size as i64, json])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_share_cache_paths(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM share_cache WHERE real_path = ?1")?;
            for p in paths {
                stmt.execute(params![p])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn log_event(&self, level: &str, kind: &str, message: &str) {
        let ts = Utc::now().to_rfc3339();
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO events (ts, level, kind, message) VALUES (?1, ?2, ?3, ?4)",
            params![ts, level, kind, message],
        );
        // Keep the event log bounded to the newest 5000 rows.
        let _ = conn.execute(
            "DELETE FROM events WHERE id <= (SELECT COALESCE(MAX(id), 0) - 5000 FROM events)",
            [],
        );
    }

    pub fn recent_events(&self, limit: usize) -> Vec<EventRow> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn
            .prepare("SELECT id, ts, level, kind, message FROM events ORDER BY id DESC LIMIT ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], |row| {
            Ok(EventRow {
                id: row.get(0)?,
                ts: row.get(1)?,
                level: row.get(2)?,
                kind: row.get(3)?,
                message: row.get(4)?,
            })
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn insert_chat_message(
        &self,
        kind: &str,
        channel: &str,
        sender: &str,
        body: &str,
        direction: &str,
    ) {
        let ts = Utc::now().to_rfc3339();
        let body: String = body.chars().take(4096).collect();
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO chat_messages (kind, channel, sender, body, ts, direction)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![kind, channel, sender, body, ts, direction],
        );
        let _ = conn.execute(
            "DELETE FROM chat_messages WHERE id <= (SELECT COALESCE(MAX(id), 0) - 20000 FROM chat_messages)",
            [],
        );
    }

    pub fn list_chat_channels(&self, kind: &str) -> Vec<ChatChannelSummary> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT m.kind, m.channel, m.ts, m.body
             FROM chat_messages m
             INNER JOIN (
                 SELECT channel, MAX(id) AS max_id
                 FROM chat_messages
                 WHERE kind = ?1
                 GROUP BY channel
             ) latest ON m.id = latest.max_id
             ORDER BY m.id DESC
             LIMIT 200",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![kind], |row| {
            Ok(ChatChannelSummary {
                kind: row.get(0)?,
                channel: row.get(1)?,
                last_ts: row.get(2)?,
                last_body: row.get(3)?,
            })
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn get_chat_messages(
        &self,
        kind: &str,
        channel: &str,
        limit: usize,
    ) -> Vec<ChatMessageRow> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, kind, channel, sender, body, ts, direction
             FROM chat_messages
             WHERE kind = ?1 AND channel = ?2
             ORDER BY id DESC
             LIMIT ?3",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![kind, channel, limit as i64], |row| {
            Ok(ChatMessageRow {
                id: row.get(0)?,
                kind: row.get(1)?,
                channel: row.get(2)?,
                sender: row.get(3)?,
                body: row.get(4)?,
                ts: row.get(5)?,
                direction: row.get(6)?,
            })
        }) else {
            return Vec::new();
        };
        let mut out: Vec<ChatMessageRow> = rows.flatten().collect();
        out.reverse();
        out
    }
}
