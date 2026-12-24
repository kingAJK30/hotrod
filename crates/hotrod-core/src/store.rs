//! The action log, standing rules and conversations, in one SQLite database.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::action::Risk;
use crate::files::Undo;
use crate::guard::redact;

const SCHEMA: &str = "
CREATE TABLE tasks (id INTEGER PRIMARY KEY AUTOINCREMENT, conversation INTEGER NOT NULL, prompt TEXT NOT NULL, answer TEXT, stop TEXT,
    created INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE TABLE actions (id INTEGER PRIMARY KEY AUTOINCREMENT, task INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, summary TEXT NOT NULL,
    detail TEXT NOT NULL, risk TEXT NOT NULL, status TEXT NOT NULL, result TEXT, output TEXT, undo TEXT, undone INTEGER,
    created INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE TABLE approvals (id INTEGER PRIMARY KEY AUTOINCREMENT, action INTEGER NOT NULL REFERENCES actions(id) ON DELETE CASCADE, reply TEXT NOT NULL,
    verdict TEXT NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()));
CREATE TABLE rules (id INTEGER PRIMARY KEY AUTOINCREMENT, fingerprint TEXT NOT NULL UNIQUE, summary TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch()));
PRAGMA user_version = 1;
";

const MEMORY: &str = "
CREATE TABLE memory (id INTEGER PRIMARY KEY AUTOINCREMENT, fact TEXT NOT NULL UNIQUE, origin TEXT NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()));
PRAGMA user_version = 2;
";

/// How long full output and undo backups are kept.
const KEEP_DAYS: i64 = 30;

pub struct Store(Mutex<Connection>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggedAction {
    pub id: i64,
    pub task: i64,
    pub created: i64,
    pub summary: String,
    pub risk: Risk,
    pub status: String,
    pub result: Option<String>,
    /// The user's replies and how each was read.
    pub approvals: Vec<(String, String)>,
    pub can_undo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: i64,
    pub summary: String,
    pub created: i64,
}

/// Something Hotrod remembers about the user, their projects or past fixes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: i64,
    pub fact: String,
    /// The request it came from.
    pub origin: String,
    pub created: i64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::start(Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::start(Connection::open_in_memory()?)
    }

    fn start(db: Connection) -> Result<Self> {
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")?;
        match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => db.execute_batch(&format!("BEGIN; {SCHEMA} {MEMORY} COMMIT;"))?,
            1 => db.execute_batch(&format!("BEGIN; {MEMORY} COMMIT;"))?,
            2 => {}
            v => bail!("the database is from a newer Hotrod (version {v})"),
        }
        // Anything still open belonged to a service that stopped.
        db.execute_batch(
            "UPDATE tasks SET stop = 'interrupted' WHERE stop IS NULL;
             UPDATE actions SET status = 'interrupted' WHERE status IN ('waiting', 'running');",
        )?;
        Ok(Self(Mutex::new(db)))
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start a task, in a new conversation unless one is given.
    pub fn add_task(&self, conversation: Option<i64>, prompt: &str) -> Result<(i64, i64)> {
        let db = self.db();
        db.execute("INSERT INTO tasks (conversation, prompt) VALUES (?1, ?2)", params![conversation.unwrap_or(0), redact(prompt)])?;
        let id = db.last_insert_rowid();
        let conversation = conversation.unwrap_or(id);
        db.execute("UPDATE tasks SET conversation = ?1 WHERE id = ?2", [conversation, id])?;
        Ok((id, conversation))
    }

    pub fn finish_task(&self, id: i64, answer: &str, stop: &str) -> Result<()> {
        let db = self.db();
        db.execute("UPDATE tasks SET answer = ?1, stop = ?2 WHERE id = ?3", params![redact(answer), stop, id])?;
        db.execute("UPDATE actions SET status = 'cancelled' WHERE task = ?1 AND status IN ('waiting', 'running')", [id])?;
        Ok(())
    }

    /// Earlier prompts and answers in a conversation, oldest first.
    pub fn history(&self, conversation: i64, before: i64, limit: usize) -> Result<Vec<(String, String)>> {
        let db = self.db();
        let mut q = db.prepare("SELECT prompt, answer FROM tasks WHERE conversation = ?1 AND id < ?2 AND answer <> '' ORDER BY id DESC LIMIT ?3")?;
        let mut rows = q.query_map(params![conversation, before, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn add_action(&self, task: i64, summary: &str, detail: &str, risk: Risk, status: &str) -> Result<i64> {
        let db = self.db();
        db.execute(
            "INSERT INTO actions (task, summary, detail, risk, status) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task, redact(summary), redact(detail), serde_json::to_string(&risk)?, status],
        )?;
        Ok(db.last_insert_rowid())
    }

    pub fn set_status(&self, action: i64, status: &str) -> Result<()> {
        self.db().execute("UPDATE actions SET status = ?1 WHERE id = ?2", params![status, action])?;
        Ok(())
    }

    pub fn finish_action(&self, action: i64, status: &str, result: &str, output: &str) -> Result<()> {
        self.db().execute(
            "UPDATE actions SET status = ?1, result = ?2, output = ?3 WHERE id = ?4",
            params![status, redact(result), redact(output), action],
        )?;
        Ok(())
    }

    pub fn set_undo(&self, action: i64, undo: &Undo) -> Result<()> {
        self.db().execute("UPDATE actions SET undo = ?1 WHERE id = ?2", params![serde_json::to_string(undo)?, action])?;
        Ok(())
    }

    /// The given action, or the latest one that can still be undone.
    pub fn undoable(&self, action: Option<i64>) -> Result<Option<(i64, String, Undo)>> {
        let row = self.db().query_row(
            "SELECT id, summary, undo FROM actions WHERE undo IS NOT NULL AND undone IS NULL AND status = 'done' AND (?1 IS NULL OR id = ?1) ORDER BY id DESC LIMIT 1",
            [action],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)),
        ).optional()?;
        row.map(|(id, summary, undo)| Ok((id, summary, serde_json::from_str(&undo)?))).transpose()
    }

    pub fn set_undone(&self, action: i64) -> Result<()> {
        self.db().execute("UPDATE actions SET undone = unixepoch() WHERE id = ?1", [action])?;
        Ok(())
    }

    pub fn add_approval(&self, action: i64, reply: &str, verdict: &str) -> Result<()> {
        self.db().execute("INSERT INTO approvals (action, reply, verdict) VALUES (?1, ?2, ?3)", params![action, redact(reply), verdict])?;
        Ok(())
    }

    pub fn actions(&self, limit: usize) -> Result<Vec<LoggedAction>> {
        let db = self.db();
        let mut q = db.prepare(
            "SELECT id, task, created, summary, risk, status, result, undo IS NOT NULL AND status = 'done', undone IS NOT NULL FROM actions ORDER BY id DESC LIMIT ?1",
        )?;
        let mut replies = db.prepare("SELECT reply, verdict FROM approvals WHERE action = ?1 ORDER BY id")?;
        let mut out = Vec::new();
        let mut rows = q.query([limit as i64])?;
        while let Some(r) = rows.next()? {
            let (id, undone): (i64, bool) = (r.get(0)?, r.get(8)?);
            out.push(LoggedAction {
                id,
                task: r.get(1)?,
                created: r.get(2)?,
                summary: r.get(3)?,
                risk: serde_json::from_str(&r.get::<_, String>(4)?)?,
                status: if undone { "undone".into() } else { r.get(5)? },
                result: r.get(6)?,
                approvals: replies.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?,
                can_undo: r.get::<_, bool>(7)? && !undone,
            });
        }
        out.reverse();
        Ok(out)
    }

    pub fn output(&self, action: i64) -> Result<Option<String>> {
        Ok(self.db().query_row("SELECT detail || char(10) || coalesce(output, '') FROM actions WHERE id = ?1", [action], |r| r.get(0)).optional()?)
    }

    pub fn add_rule(&self, fingerprint: &str, summary: &str) -> Result<()> {
        self.db().execute("INSERT OR IGNORE INTO rules (fingerprint, summary) VALUES (?1, ?2)", params![fingerprint, redact(summary)])?;
        Ok(())
    }

    pub fn rule_for(&self, fingerprint: &str) -> Result<Option<i64>> {
        Ok(self.db().query_row("SELECT id FROM rules WHERE fingerprint = ?1", [fingerprint], |r| r.get(0)).optional()?)
    }

    pub fn rules(&self) -> Result<Vec<Rule>> {
        let db = self.db();
        let mut q = db.prepare("SELECT id, summary, created FROM rules ORDER BY id")?;
        Ok(q.query_map([], |r| Ok(Rule { id: r.get(0)?, summary: r.get(1)?, created: r.get(2)? }))?.collect::<Result<_, _>>()?)
    }

    pub fn remove_rule(&self, id: i64) -> Result<bool> {
        Ok(self.db().execute("DELETE FROM rules WHERE id = ?1", [id])? > 0)
    }

    pub fn memories(&self) -> Result<Vec<Memory>> {
        let db = self.db();
        let mut q = db.prepare("SELECT id, fact, origin, created FROM memory ORDER BY id")?;
        Ok(q.query_map([], |r| Ok(Memory { id: r.get(0)?, fact: r.get(1)?, origin: r.get(2)?, created: r.get(3)? }))?.collect::<Result<_, _>>()?)
    }

    /// Returns the new memory's number, or the old one's if this is already known.
    pub fn remember(&self, fact: &str, origin: &str) -> Result<i64> {
        let db = self.db();
        let origin: String = redact(origin).chars().take(120).collect();
        db.execute("INSERT OR IGNORE INTO memory (fact, origin) VALUES (?1, ?2)", params![fact, origin])?;
        Ok(db.query_row("SELECT id FROM memory WHERE fact = ?1", [fact], |r| r.get(0))?)
    }

    pub fn edit_memory(&self, id: i64, fact: &str) -> Result<bool> {
        Ok(self.db().execute("UPDATE memory SET fact = ?1 WHERE id = ?2", params![fact, id])? > 0)
    }

    pub fn forget(&self, id: i64) -> Result<bool> {
        Ok(self.db().execute("DELETE FROM memory WHERE id = ?1", [id])? > 0)
    }

    /// Clear the log of finished tasks. Returns the actions whose backups are no longer needed.
    pub fn clear_log(&self) -> Result<Vec<i64>> {
        let db = self.db();
        let gone = ids(&db, "SELECT a.id FROM actions a JOIN tasks t ON t.id = a.task WHERE a.undo IS NOT NULL AND t.stop IS NOT NULL", [])?;
        db.execute("DELETE FROM tasks WHERE stop IS NOT NULL", [])?;
        Ok(gone)
    }

    /// Drop old output and undo records. Returns the actions whose backups are no longer needed.
    pub fn forget_old(&self) -> Result<Vec<i64>> {
        let db = self.db();
        let old = format!("created < unixepoch() - {KEEP_DAYS} * 86400");
        let gone = ids(&db, &format!("SELECT id FROM actions WHERE undo IS NOT NULL AND {old}"), [])?;
        db.execute(&format!("UPDATE actions SET output = NULL, undo = NULL WHERE {old}"), [])?;
        Ok(gone)
    }
}

fn ids(db: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<i64>> {
    Ok(db.prepare(sql)?.query_map(p, |r| r.get(0))?.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_without_secrets_and_clears() {
        let s = Store::in_memory().unwrap();
        let (task, conversation) = s.add_task(None, "deploy with token=hunter2hunter2").unwrap();
        let a = s.add_action(task, "Run `x`", "x --password hunter2", Risk::SendsOut, "waiting").unwrap();
        s.add_approval(a, "yes", "once").unwrap();
        s.finish_action(a, "done", "exit 0", "Authorization: Bearer hunter2hunter2").unwrap();
        s.finish_task(task, "Done", "done").unwrap();
        assert!(!s.output(a).unwrap().unwrap().contains("hunter2"));
        assert!(!s.history(conversation, i64::MAX, 5).unwrap()[0].0.contains("hunter2"));
        assert_eq!(s.actions(10).unwrap()[0].approvals, [("yes".to_owned(), "once".to_owned())]);
        s.clear_log().unwrap();
        assert!(s.actions(10).unwrap().is_empty());
    }

    #[test]
    fn a_database_from_the_first_version_gains_memory() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        let s = Store::start(db).unwrap();
        let id = s.remember("Notes live in ~/Notes", "where are my notes?").unwrap();
        assert_eq!(s.remember("Notes live in ~/Notes", "again").unwrap(), id);
        assert_eq!(s.memories().unwrap().len(), 1);
        assert!(s.forget(id).unwrap() && s.memories().unwrap().is_empty());
    }

    #[test]
    fn old_output_is_dropped_but_the_log_stays() {
        let s = Store::in_memory().unwrap();
        let (task, _) = s.add_task(None, "x").unwrap();
        let a = s.add_action(task, "Delete ~/a", "", Risk::Reversible, "waiting").unwrap();
        s.set_undo(a, &Undo::MoveBack { from: "/a".into(), to: "/b".into(), made_dirs: vec![] }).unwrap();
        s.finish_action(a, "done", "ok", "long output").unwrap();
        assert!(s.forget_old().unwrap().is_empty());
        s.db().execute("UPDATE actions SET created = created - 31 * 86400", []).unwrap();
        assert_eq!(s.forget_old().unwrap(), [a]);
        assert!(s.undoable(None).unwrap().is_none());
        assert_eq!(s.actions(10).unwrap().len(), 1);
    }
}
