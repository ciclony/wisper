//! Histórico local de transcrições (SQLite).

use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::{Connection, params};

use crate::settings::data_dir;

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    pub created_at: chrono::DateTime<chrono::Local>,
    pub app: String,
    pub mode: String,
    pub raw_text: String,
    pub final_text: String,
    pub duration_ms: i64,
    pub latency_ms: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub sessions: i64,
    pub words: i64,
    pub speaking_ms: i64,
    pub today_words: i64,
}

impl Stats {
    /// Palavras por minuto falando.
    pub fn wpm(&self) -> f64 {
        if self.speaking_ms <= 0 {
            return 0.0;
        }
        self.words as f64 / (self.speaking_ms as f64 / 60_000.0)
    }

    /// Minutos economizados em relação a digitar a 40 palavras/min.
    pub fn minutes_saved(&self) -> f64 {
        let typing = self.words as f64 / 40.0;
        let speaking = self.speaking_ms as f64 / 60_000.0;
        (typing - speaking).max(0.0)
    }
}

#[derive(Clone)]
pub struct History {
    conn: Arc<Mutex<Connection>>,
}

pub fn word_count(s: &str) -> i64 {
    s.split_whitespace().count() as i64
}

impl History {
    pub fn open() -> anyhow::Result<Self> {
        let conn = Connection::open(data_dir().join("history.sqlite3"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at TEXT NOT NULL,
                app TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL DEFAULT '',
                mode TEXT NOT NULL DEFAULT 'dictate',
                raw_text TEXT NOT NULL DEFAULT '',
                final_text TEXT NOT NULL DEFAULT '',
                words INTEGER NOT NULL DEFAULT 0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                latency_ms INTEGER NOT NULL DEFAULT 0,
                asr TEXT NOT NULL DEFAULT '',
                llm TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_history_created ON history(created_at);",
        )?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        app: &str,
        title: &str,
        mode: &str,
        raw: &str,
        final_text: &str,
        duration_ms: i64,
        latency_ms: i64,
        asr: &str,
        llm: &str,
    ) {
        let now = chrono::Local::now().to_rfc3339();
        let _ = self.conn.lock().execute(
            "INSERT INTO history (created_at, app, title, mode, raw_text, final_text, words, duration_ms, latency_ms, asr, llm)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![now, app, title, mode, raw, final_text, word_count(final_text), duration_ms, latency_ms, asr, llm],
        );
    }

    pub fn list(&self, query: &str, limit: i64) -> Vec<Entry> {
        let conn = self.conn.lock();
        let like = format!("%{}%", query.trim());
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, created_at, app, mode, raw_text, final_text, duration_ms, latency_ms
             FROM history WHERE final_text LIKE ?1 OR app LIKE ?1
             ORDER BY id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![like, limit], |r| {
            let created: String = r.get(1)?;
            Ok(Entry {
                id: r.get(0)?,
                created_at: chrono::DateTime::parse_from_rfc3339(&created)
                    .map(|d| d.with_timezone(&chrono::Local))
                    .unwrap_or_else(|_| chrono::Local::now()),
                app: r.get(2)?,
                mode: r.get(3)?,
                raw_text: r.get(4)?,
                final_text: r.get(5)?,
                duration_ms: r.get(6)?,
                latency_ms: r.get(7)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn delete(&self, id: i64) {
        let _ = self.conn.lock().execute("DELETE FROM history WHERE id = ?1", params![id]);
    }

    pub fn clear(&self) {
        let _ = self.conn.lock().execute("DELETE FROM history", []);
    }

    pub fn stats(&self) -> Stats {
        let conn = self.conn.lock();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut s = Stats::default();
        if let Ok((a, b, c)) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(words),0), COALESCE(SUM(duration_ms),0) FROM history",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ) {
            s.sessions = a;
            s.words = b;
            s.speaking_ms = c;
        }
        s.today_words = conn
            .query_row(
                "SELECT COALESCE(SUM(words),0) FROM history WHERE substr(created_at,1,10) = ?1",
                params![today],
                |r| r.get(0),
            )
            .unwrap_or(0);
        s
    }
}
