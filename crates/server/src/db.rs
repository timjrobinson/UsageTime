//! SQLite storage. One file, WAL mode, no external services.

use crate::rules::{Matcher, Rule};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use usagetime_common::{IngestRequest, SpanKind, now_ms};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS devices (
    id        TEXT PRIMARY KEY,
    name      TEXT NOT NULL,
    platform  TEXT NOT NULL DEFAULT '',
    last_seen INTEGER NOT NULL DEFAULT 0
);
-- One row per distinct (app, window title). Classification lives here, so
-- scoring an activity scores every moment it was ever on screen.
CREATE TABLE IF NOT EXISTS activities (
    id          INTEGER PRIMARY KEY,
    app         TEXT NOT NULL,
    title       TEXT NOT NULL,
    score       INTEGER,            -- effective score: rule, else AI
    category    TEXT,
    source      TEXT,               -- 'rule' | 'ai'
    rule_id     INTEGER,
    ai_score    INTEGER,
    ai_category TEXT,
    ai_at       INTEGER,            -- when the AI last looked at it
    UNIQUE (app, title)
);
CREATE TABLE IF NOT EXISTS events (
    id          INTEGER PRIMARY KEY,
    device_id   TEXT NOT NULL,
    start       INTEGER NOT NULL,   -- unix ms
    end         INTEGER NOT NULL,
    kind        INTEGER NOT NULL,   -- 0 active, 1 afk
    activity_id INTEGER,
    UNIQUE (device_id, start)
);
CREATE INDEX IF NOT EXISTS events_end ON events (end);
CREATE INDEX IF NOT EXISTS events_activity ON events (activity_id);
CREATE TABLE IF NOT EXISTS rules (
    id         INTEGER PRIMARY KEY,
    app        TEXT,
    title      TEXT,
    mode       TEXT NOT NULL DEFAULT 'contains',
    score      INTEGER NOT NULL,
    category   TEXT,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

pub fn open(path: &std::path::Path) -> Result<Connection, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let conn = Connection::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;")
        .and_then(|_| conn.execute_batch(SCHEMA))
        .map_err(|e| format!("init database: {e}"))?;
    Ok(conn)
}

#[derive(Serialize, Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub last_seen: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Activity {
    pub id: i64,
    pub app: String,
    pub title: String,
    pub score: Option<i64>,
    pub category: Option<String>,
    pub source: Option<String>,
    /// The rule that decided the score, when `source` is "rule".
    pub rule_id: Option<i64>,
}

/// A stored span, clipped to the queried window.
#[derive(Clone, Debug)]
pub struct Event {
    pub dev: usize,
    pub start: i64,
    pub end: i64,
    pub afk: bool,
    pub aid: Option<i64>,
}

pub struct Loaded {
    pub devices: Vec<Device>,
    pub events: Vec<Event>,
    pub acts: HashMap<i64, Activity>,
}

type Res<T> = rusqlite::Result<T>;

pub fn devices(conn: &Connection) -> Res<Vec<Device>> {
    conn.prepare("SELECT id, name, platform, last_seen FROM devices ORDER BY name, id")?
        .query_map([], |r| Ok(Device { id: r.get(0)?, name: r.get(1)?, platform: r.get(2)?, last_seen: r.get(3)? }))?
        .collect()
}

pub fn rules(conn: &Connection) -> Res<Vec<Rule>> {
    conn.prepare(
        "SELECT r.id, r.app, r.title, r.mode, r.score, r.category, r.created_at,
                (SELECT COUNT(*) FROM activities a WHERE a.rule_id = r.id)
         FROM rules r ORDER BY r.created_at DESC, r.id DESC",
    )?
    .query_map([], |r| {
        Ok(Rule {
            id: r.get(0)?,
            app: r.get(1)?,
            title: r.get(2)?,
            mode: r.get(3)?,
            score: r.get(4)?,
            category: r.get(5)?,
            created_at: r.get(6)?,
            matches: r.get(7)?,
        })
    })?
    .collect()
}

/// Store a batch from a client. Idempotent: `(device, start)` identifies a span.
pub fn ingest(conn: &mut Connection, req: &IngestRequest) -> Res<usize> {
    let matcher = Matcher::new(rules(conn)?);
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO devices (id, name, platform, last_seen) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET platform = excluded.platform, last_seen = excluded.last_seen",
        params![req.device.id, req.device.name, req.device.platform, now_ms()],
    )?;
    let mut stored = 0;
    {
        let mut find = tx.prepare_cached("SELECT id FROM activities WHERE app = ?1 AND title = ?2")?;
        let mut add = tx.prepare_cached(
            "INSERT INTO activities (app, title, score, category, source, rule_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        let mut put = tx.prepare_cached(
            "INSERT INTO events (device_id, start, end, kind, activity_id) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(device_id, start) DO UPDATE SET end = excluded.end, kind = excluded.kind, activity_id = excluded.activity_id",
        )?;
        let mut cache: HashMap<(&str, &str), i64> = HashMap::new();
        for ev in &req.events {
            if ev.end <= ev.start || ev.start <= 0 {
                continue;
            }
            let aid = if ev.kind == SpanKind::Afk {
                None
            } else {
                let key = (ev.app.as_str(), ev.title.as_str());
                let id = match cache.get(&key) {
                    Some(id) => *id,
                    None => {
                        let id = match find.query_row(params![ev.app, ev.title], |r| r.get::<_, i64>(0)).optional()? {
                            Some(id) => id,
                            None => {
                                let rule = matcher.find(&ev.app, &ev.title);
                                add.execute(params![
                                    ev.app,
                                    ev.title,
                                    rule.map(|r| r.score),
                                    rule.and_then(|r| r.category.clone()),
                                    rule.map(|_| "rule"),
                                    rule.map(|r| r.id)
                                ])?;
                                tx.last_insert_rowid()
                            }
                        };
                        cache.insert(key, id);
                        id
                    }
                };
                Some(id)
            };
            put.execute(params![req.device.id, ev.start, ev.end, (ev.kind == SpanKind::Afk) as i64, aid])?;
            stored += 1;
        }
    }
    tx.commit()?;
    Ok(stored)
}

/// Everything that overlaps `[from, to)`, clipped to it.
pub fn load(conn: &Connection, from: i64, to: i64) -> Res<Loaded> {
    let devices = devices(conn)?;
    let index: HashMap<&str, usize> = devices.iter().enumerate().map(|(i, d)| (d.id.as_str(), i)).collect();
    let events: Vec<Event> = conn
        .prepare_cached(
            "SELECT device_id, start, end, kind, activity_id FROM events WHERE end > ?1 AND start < ?2 ORDER BY start",
        )?
        .query_map(params![from, to], |r| {
            let dev: String = r.get(0)?;
            Ok((dev, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<i64>>(4)?))
        })?
        .filter_map(|row| match row {
            Ok((dev, start, end, kind, aid)) => index.get(dev.as_str()).map(|&dev| {
                Ok(Event { dev, start: start.max(from), end: end.min(to), afk: kind == 1, aid })
            }),
            Err(e) => Some(Err(e)),
        })
        .collect::<Res<_>>()?;
    let acts = conn
        .prepare_cached(
            "SELECT id, app, title, score, category, source, rule_id FROM activities
             WHERE id IN (SELECT DISTINCT activity_id FROM events WHERE end > ?1 AND start < ?2)",
        )?
        .query_map(params![from, to], activity_row)?
        .map(|a| a.map(|a| (a.id, a)))
        .collect::<Res<_>>()?;
    Ok(Loaded { devices, events, acts })
}

fn activity_row(r: &rusqlite::Row) -> Res<Activity> {
    Ok(Activity { id: r.get(0)?, app: r.get(1)?, title: r.get(2)?, score: r.get(3)?, category: r.get(4)?, source: r.get(5)?, rule_id: r.get(6)? })
}

#[derive(Serialize)]
pub struct ActivityTotal {
    #[serde(flatten)]
    pub activity: Activity,
    pub secs: i64,
}

/// Search activities by app/title, most time first. `unscored` limits the
/// result to activities nothing has classified yet.
pub fn search_activities(conn: &Connection, q: &str, unscored: bool, since: i64, limit: i64) -> Res<Vec<ActivityTotal>> {
    let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    conn.prepare_cached(
        "SELECT a.id, a.app, a.title, a.score, a.category, a.source, a.rule_id, SUM(e.end - e.start) / 1000 AS secs
         FROM activities a JOIN events e ON e.activity_id = a.id
         WHERE (a.title LIKE ?1 ESCAPE '\\' OR a.app LIKE ?1 ESCAPE '\\')
           AND (?2 = 0 OR a.score IS NULL) AND e.end > ?3
         GROUP BY a.id ORDER BY secs DESC LIMIT ?4",
    )?
    .query_map(params![like, unscored as i64, since, limit], |r| Ok(ActivityTotal { activity: activity_row(r)?, secs: r.get(7)? }))?
    .collect()
}

/// Insert a rule, or update the existing one with the same matcher.
pub fn upsert_rule(conn: &mut Connection, rule: &Rule) -> Res<i64> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM rules WHERE app IS ?1 AND title IS ?2 AND mode = ?3",
            params![rule.app, rule.title, rule.mode],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => {
            conn.execute("UPDATE rules SET score = ?1, category = ?2 WHERE id = ?3", params![rule.score, rule.category, id])?;
            id
        }
        None => {
            conn.execute(
                "INSERT INTO rules (app, title, mode, score, category, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![rule.app, rule.title, rule.mode, rule.score, rule.category, now_ms()],
            )?;
            conn.last_insert_rowid()
        }
    };
    reclassify(conn)?;
    Ok(id)
}

pub fn update_rule(conn: &mut Connection, id: i64, rule: &Rule) -> Res<bool> {
    let n = conn.execute(
        "UPDATE rules SET app = ?1, title = ?2, mode = ?3, score = ?4, category = ?5 WHERE id = ?6",
        params![rule.app, rule.title, rule.mode, rule.score, rule.category, id],
    )?;
    reclassify(conn)?;
    Ok(n > 0)
}

pub fn delete_rule(conn: &mut Connection, id: i64) -> Res<bool> {
    let n = conn.execute("DELETE FROM rules WHERE id = ?1", [id])?;
    reclassify(conn)?;
    Ok(n > 0)
}

/// Re-derive every activity's effective score from the current rules, falling
/// back to the AI's opinion. Returns how many activities changed.
pub fn reclassify(conn: &mut Connection) -> Res<usize> {
    let matcher = Matcher::new(rules(conn)?);
    let tx = conn.transaction()?;
    let mut changed = 0;
    {
        type Row = (i64, String, String, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>);
        let rows: Vec<Row> = tx
            .prepare("SELECT id, app, title, score, category, source, rule_id, ai_score, ai_category FROM activities")?
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
            })?
            .collect::<Res<_>>()?;
        let mut set = tx.prepare("UPDATE activities SET score = ?1, category = ?2, source = ?3, rule_id = ?4 WHERE id = ?5")?;
        for (id, app, title, score, category, source, rule_id, ai_score, ai_category) in rows {
            let new = match matcher.find(&app, &title) {
                Some(r) => (Some(r.score), r.category.clone().or(ai_category), Some("rule"), Some(r.id)),
                None => (ai_score, ai_category, ai_score.map(|_| "ai"), None),
            };
            if new.0 != score || new.1 != category || new.2 != source.as_deref() || new.3 != rule_id {
                set.execute(params![new.0, new.1, new.2, new.3, id])?;
                changed += 1;
            }
        }
    }
    tx.commit()?;
    Ok(changed)
}

/// Activities nobody has classified yet, most-used first: `(id, app, title)`.
pub fn ai_candidates(conn: &Connection, limit: i64) -> Res<Vec<(i64, String, String)>> {
    conn.prepare(
        "SELECT a.id, a.app, a.title FROM activities a JOIN events e ON e.activity_id = a.id
         WHERE a.score IS NULL AND a.ai_at IS NULL
         GROUP BY a.id HAVING SUM(e.end - e.start) >= 20000
         ORDER BY SUM(e.end - e.start) DESC LIMIT ?1",
    )?
    .query_map([limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
    .collect()
}

/// `(activity id, (score, category))`; `None` = looked at but undecided.
pub type Verdict = (i64, Option<(i64, Option<String>)>);

/// Record AI verdicts.
pub fn store_ai(conn: &mut Connection, verdicts: &[Verdict]) -> Res<()> {
    let tx = conn.transaction()?;
    {
        let mut set = tx.prepare("UPDATE activities SET ai_score = ?1, ai_category = ?2, ai_at = ?3 WHERE id = ?4")?;
        for (id, verdict) in verdicts {
            let (score, category) = match verdict {
                Some((s, c)) => (Some(*s), c.clone()),
                None => (None, None),
            };
            set.execute(params![score, category, now_ms(), id])?;
        }
    }
    tx.commit()?;
    reclassify(conn)?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn rename_device(conn: &Connection, id: &str, name: &str) -> Res<bool> {
    Ok(conn.execute("UPDATE devices SET name = ?1 WHERE id = ?2", params![name, id])? > 0)
}

/// Remove a device and everything it reported.
pub fn delete_device(conn: &mut Connection, id: &str) -> Res<bool> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM events WHERE device_id = ?1", [id])?;
    let n = tx.execute("DELETE FROM devices WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(n > 0)
}

pub fn categories(conn: &Connection) -> Res<Vec<String>> {
    conn.prepare(
        "SELECT category FROM (SELECT category FROM rules UNION SELECT category FROM activities)
         WHERE category IS NOT NULL AND category != '' ORDER BY 1",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use usagetime_common::{DeviceInfo, Span};

    fn rule(app: &str, score: i64) -> Rule {
        Rule { id: 0, app: Some(app.into()), title: None, mode: "contains".into(), score, category: None, created_at: 0, matches: 0 }
    }

    fn score_of(conn: &Connection, app: &str) -> (Option<i64>, Option<String>) {
        conn.query_row("SELECT score, source FROM activities WHERE app = ?1", [app], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    /// The AI only ever sees activities nothing has scored, and can never
    /// change a score the user set by hand.
    #[test]
    fn ai_never_touches_hand_scored_activities() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let span = |i: i64, app: &str| Span { start: i * 100_000, end: i * 100_000 + 60_000, kind: SpanKind::Active, app: app.into(), title: "t".into() };
        let req = IngestRequest {
            device: DeviceInfo { id: "d".into(), name: "d".into(), platform: String::new() },
            events: vec![span(1, "editor"), span(2, "game"), span(3, "browser")],
        };
        ingest(&mut conn, &req).unwrap();
        upsert_rule(&mut conn, &rule("editor", 2)).unwrap();

        // Hand-scored "editor" is not offered to the AI.
        let apps: Vec<String> = ai_candidates(&conn, 100).unwrap().into_iter().map(|c| c.1).collect();
        assert_eq!(apps.len(), 2);
        assert!(!apps.contains(&"editor".to_string()));

        // Even if a verdict for it arrives anyway (e.g. the rule was created
        // while the model was thinking), the user's score stands.
        let id = |app: &str| conn.query_row("SELECT id FROM activities WHERE app = ?1", [app], |r| r.get::<_, i64>(0)).unwrap();
        let verdicts = vec![(id("editor"), Some((-2, None))), (id("game"), Some((-2, None))), (id("browser"), None)];
        store_ai(&mut conn, &verdicts).unwrap();
        assert_eq!(score_of(&conn, "editor"), (Some(2), Some("rule".into())));
        assert_eq!(score_of(&conn, "game"), (Some(-2), Some("ai".into())));

        // Already AI-scored or already looked at: not sent again.
        assert!(ai_candidates(&conn, 100).unwrap().is_empty());

        // A later hand score replaces the AI's, and survives further AI runs.
        upsert_rule(&mut conn, &rule("game", 1)).unwrap();
        assert_eq!(score_of(&conn, "game"), (Some(1), Some("rule".into())));
        assert!(ai_candidates(&conn, 100).unwrap().is_empty());
    }
}
