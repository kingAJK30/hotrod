//! Finds the user's files: names by walking the home folder, which is quick, and text from an index of documents.
//!
//! The index holds copies of text, so it lives with Hotrod's own data and is never built from hidden files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use hotrod_core::command::{CommandSpec, Shell, text_of};
use hotrod_core::guard::redact;
use hotrod_core::hidden::{Hidden, show};
use crate::meaning::{Meaning, closeness, pack, pieces};
use rusqlite::{Connection, OptionalExtension, params};

/// Folders full of files that nobody means when they lose something.
const CLUTTER: &[&str] = &["node_modules", "target", ".git", ".cache", ".venv", "venv", "__pycache__", ".direnv", ".cargo", ".rustup", ".npm", "Trash", "site-packages"];
const PLAIN: &[&str] = &["txt", "md", "markdown", "org", "rst", "csv", "tsv", "tex"];
const MAX_TEXT: u64 = 2 * 1024 * 1024;
const MAX_DOCUMENT: u64 = 50 * 1024 * 1024;
/// Texts less alike than this are not offered. With nomic-embed-text, unrelated ones reach about 0.62.
const CLOSE: f32 = 0.64;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, changed INTEGER NOT NULL, size INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS meanings (file INTEGER NOT NULL, part INTEGER NOT NULL, numbers BLOB NOT NULL, PRIMARY KEY (file, part)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS about (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS texts USING fts5(name, body, tokenize = 'porter unicode61 remove_diacritics 2');
";

pub struct Index {
    home: PathBuf,
    hidden: Arc<Hidden>,
    db: Mutex<Connection>,
    /// Reads documents that are not plain text.
    shell: Arc<dyn Shell>,
    /// Whether to look inside documents at all.
    contents: bool,
    meaning: Option<Arc<dyn Meaning>>,
    updating: tokio::sync::Mutex<()>,
    left: AtomicUsize,
    built: AtomicBool,
}

struct Found {
    path: PathBuf,
    folder: bool,
    changed: i64,
    size: u64,
}

fn seconds(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Lower case and without the accents of common European languages.
fn plain(text: &str) -> String {
    text.to_lowercase().chars().map(|c| match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        c => c,
    }).collect()
}

fn ago(changed: i64) -> String {
    let days = (seconds(SystemTime::now()) - changed).max(0) / 86400;
    match days {
        0 => "changed in the last day".into(),
        1 => "changed 1 day ago".into(),
        2..60 => format!("changed {days} days ago"),
        60..730 => format!("changed {} months ago", days / 30),
        _ => format!("changed {} years ago", days / 365),
    }
}

impl Index {
    /// `file` is where the index is kept, or `None` to keep it in memory.
    pub fn new(home: PathBuf, hidden: Arc<Hidden>, shell: Arc<dyn Shell>, file: Option<&Path>, contents: bool, meaning: Option<Arc<dyn Meaning>>) -> Result<Self> {
        let open = || -> Result<Connection> {
            let db = match file {
                Some(f) => Connection::open(f)?,
                None => Connection::open_in_memory()?,
            };
            db.execute_batch(&format!("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA secure_delete = ON; {SCHEMA}"))?;
            if !contents {
                db.execute_batch("DELETE FROM files; DELETE FROM texts; DELETE FROM meanings;")?;
            }
            // Numbers from another model mean nothing to this one.
            let model = meaning.as_ref().map_or("", |m| m.name());
            let before: Option<String> = db.query_row("SELECT value FROM about WHERE key = 'model'", [], |r| r.get(0)).optional()?;
            if before.as_deref() != Some(model) {
                db.execute("DELETE FROM meanings", [])?;
                db.execute("INSERT OR REPLACE INTO about VALUES ('model', ?1)", [model])?;
            }
            Ok(db)
        };
        let db = open().or_else(|_| {
            // It can always be built again.
            if let Some(f) = file {
                let _ = std::fs::remove_file(f);
            }
            open()
        }).context("cannot open the file index")?;
        Ok(Self { home, hidden, db: Mutex::new(db), shell, contents, meaning, updating: Default::default(), left: AtomicUsize::new(0), built: AtomicBool::new(false) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Everything below `folder` except hidden files and clutter. For `documents`, also without dotfiles and what git ignores.
    fn walk(&self, folder: &Path, documents: bool) -> Vec<Found> {
        let found = Mutex::new(Vec::new());
        let hidden = self.hidden.clone();
        ignore::WalkBuilder::new(folder)
            .standard_filters(false)
            .hidden(documents)
            .git_ignore(documents)
            .git_exclude(documents)
            .parents(documents)
            .follow_links(false)
            .same_file_system(true)
            .filter_entry(move |e| !hidden.is_hidden(e.path()) && !e.file_name().to_str().is_some_and(|n| CLUTTER.contains(&n)) && !e.path().ends_with("go/pkg"))
            .build_parallel()
            .run(|| Box::new(|entry| {
                if let Ok(e) = entry
                    && e.depth() > 0
                    && let Some(kind) = e.file_type()
                    && let Ok(m) = e.metadata()
                {
                    let changed = m.modified().map_or(0, seconds);
                    found.lock().unwrap().push(Found { path: e.into_path(), folder: kind.is_dir(), changed, size: m.len() });
                }
                ignore::WalkState::Continue
            }));
        found.into_inner().unwrap()
    }

    /// Bring the index up to date. Without `slow`, documents that need another program to read are left for later.
    pub async fn update(&self, slow: bool) -> Result<()> {
        let Ok(_one) = self.updating.try_lock() else { return Ok(()) };
        if !self.contents {
            return Ok(());
        }
        let mut todo = tokio::task::block_in_place(|| self.outdated())?;
        // The latest are the likeliest to be asked for.
        todo.sort_by_key(|f| (text_of(&f.path).is_some(), std::cmp::Reverse(f.changed)));
        self.left.store(todo.len(), Ordering::Relaxed);
        for f in todo {
            let text = match text_of(&f.path) {
                Some(_) if !slow => break,
                Some(command) => {
                    let spec = CommandSpec { command, folder: f.path.parent().map(Path::to_owned), write: vec![], network: false, project: None };
                    match self.shell.run(&spec).await {
                        // The program that reads it is missing, so try again another time.
                        Ok(o) if o.code == Some(127) => None,
                        Ok(o) => Some(if o.code == Some(0) { o.text } else { String::new() }),
                        Err(_) => None,
                    }
                }
                None => tokio::fs::read(&f.path).await.ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
            };
            if let Some(text) = text {
                tokio::task::block_in_place(|| self.save(&f, &text))?;
            }
            self.left.fetch_sub(1, Ordering::Relaxed);
        }
        if slow {
            self.built.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Documents that are new or have changed. Drops the ones that are gone.
    fn outdated(&self) -> Result<Vec<Found>> {
        let wanted = |f: &Found| {
            let extension = f.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            !f.folder && ((PLAIN.contains(&extension.as_str()) && f.size <= MAX_TEXT) || (text_of(&f.path).is_some() && f.size <= MAX_DOCUMENT))
        };
        let now: HashMap<PathBuf, Found> = self.walk(&self.home, true).into_iter().filter(wanted).map(|f| (f.path.clone(), f)).collect();
        let mut db = self.db();
        let known: Vec<(i64, String, i64, i64)> = db.prepare("SELECT id, path, changed, size FROM files")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        let mut fresh = std::collections::HashSet::new();
        let tx = db.transaction()?;
        for (id, path, changed, size) in known {
            let path = PathBuf::from(path);
            match now.get(&path) {
                Some(f) if f.changed == changed && f.size as i64 == size => {
                    fresh.insert(path);
                }
                Some(_) => {}
                None => {
                    tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
                    tx.execute("DELETE FROM texts WHERE rowid = ?1", [id])?;
                    tx.execute("DELETE FROM meanings WHERE file = ?1", [id])?;
                }
            }
        }
        tx.commit()?;
        Ok(now.into_values().filter(|f| !fresh.contains(&f.path)).collect())
    }

    fn save(&self, f: &Found, text: &str) -> Result<()> {
        let Some(path) = f.path.to_str() else { return Ok(()) };
        let mut db = self.db();
        let tx = db.transaction()?;
        if let Some(old) = tx.query_row("SELECT id FROM files WHERE path = ?1", [path], |r| r.get::<_, i64>(0)).optional()? {
            tx.execute("DELETE FROM files WHERE id = ?1", [old])?;
            tx.execute("DELETE FROM texts WHERE rowid = ?1", [old])?;
            tx.execute("DELETE FROM meanings WHERE file = ?1", [old])?;
        }
        tx.execute("INSERT INTO files (path, changed, size) VALUES (?1, ?2, ?3)", params![path, f.changed, f.size as i64])?;
        let id = tx.last_insert_rowid();
        let name = f.path.file_name().unwrap_or_default().to_string_lossy();
        tx.execute("INSERT INTO texts (rowid, name, body) VALUES (?1, ?2, ?3)", params![id, name, redact(text)])?;
        Ok(tx.commit()?)
    }

    /// Work out what documents mean, a few at a time, for as long as `idle` says that nothing else needs the computer.
    pub async fn understand(&self, idle: impl Fn() -> bool) -> Result<()> {
        let Some(meaning) = &self.meaning else { return Ok(()) };
        while idle() {
            let next: Vec<(i64, String, String)> = {
                let db = self.db();
                let mut q = db.prepare(
                    "SELECT f.id, t.name, t.body FROM files f JOIN texts t ON t.rowid = f.id WHERE f.id NOT IN (SELECT file FROM meanings) ORDER BY f.changed DESC LIMIT 4",
                )?;
                q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
            };
            if next.is_empty() {
                break;
            }
            for (id, name, body) in next {
                let parts: Vec<String> = pieces(&body).into_iter().map(|p| format!("{name}\n{p}")).collect();
                let numbers = if parts.is_empty() { vec![] } else { meaning.numbers(&parts, false).await? };
                let mut db = self.db();
                let tx = db.transaction()?;
                // It may have changed or gone while the model was working.
                let same: Option<String> = tx.query_row("SELECT body FROM texts WHERE rowid = ?1", [id], |r| r.get(0)).optional()?;
                if same.as_deref() == Some(&body) {
                    // An empty first part marks a document with nothing to compare.
                    tx.execute("INSERT OR REPLACE INTO meanings VALUES (?1, -1, x'')", [id])?;
                    for (part, n) in numbers.iter().enumerate() {
                        tx.execute("INSERT OR REPLACE INTO meanings VALUES (?1, ?2, ?3)", params![id, part as i64, pack(n)])?;
                    }
                }
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// Documents whose meaning is closest to the question, best first.
    fn by_meaning(&self, question: &[u8], least: f32, folder: &Path, since: i64) -> Result<Vec<(f32, Found, String)>> {
        let db = self.db();
        let mut best: HashMap<i64, (f32, i64)> = HashMap::new();
        let mut q = db.prepare("SELECT file, part, numbers FROM meanings WHERE part >= 0")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (file, part, close) = (r.get(0)?, r.get(1)?, closeness(question, r.get_ref(2)?.as_blob()?));
            let e = best.entry(file).or_insert((close, part));
            if close > e.0 {
                *e = (close, part);
            }
        }
        let mut order: Vec<(i64, (f32, i64))> = best.into_iter().filter(|(_, (c, _))| *c >= least).collect();
        order.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        let mut out = Vec::new();
        for (file, (close, part)) in order {
            let (f, body) = db.query_row("SELECT f.path, f.changed, f.size, t.body FROM files f JOIN texts t ON t.rowid = f.id WHERE f.id = ?1", [file], |r| {
                Ok((Found { path: PathBuf::from(r.get::<_, String>(0)?), folder: false, changed: r.get(1)?, size: r.get::<_, i64>(2)? as u64 }, r.get::<_, String>(3)?))
            })?;
            if f.changed >= since && f.path.starts_with(folder) && !self.hidden.is_hidden(&f.path) && f.path.exists() {
                let piece = pieces(&body).get(part as usize).cloned().unwrap_or_default();
                out.push((close, f, piece.chars().take(160).collect()));
                if out.len() == 6 {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// `about` describes in words what is looked for, to compare by meaning.
    pub async fn find(&self, words: &[String], about: &str, folder: Option<&Path>, days: Option<u64>) -> Result<String> {
        // Take in what was saved a moment ago.
        self.update(false).await?;
        let about = if about.trim().is_empty() { words.join(" ") } else { about.trim().to_owned() };
        let (mut question, mut trouble) = (None, "");
        if let Some(m) = self.meaning.as_ref().filter(|_| !about.is_empty()) {
            // What was just saved is often what is looked for. The rest can wait.
            let start = std::time::Instant::now();
            let _ = tokio::time::timeout(Duration::from_secs(6), self.understand(|| start.elapsed() < Duration::from_secs(3))).await;
            match tokio::time::timeout(Duration::from_secs(20), m.numbers(&[about], true)).await {
                Ok(Ok(n)) => question = n.first().map(|n| pack(n)),
                _ => trouble = "\n[Searching by meaning did not work this time, so these are matches by words only.]",
            }
        }
        let mut out = tokio::task::block_in_place(|| self.search(words, question.as_deref(), folder.unwrap_or(&self.home), days))?;
        out.push_str(trouble);
        Ok(out)
    }

    fn search(&self, words: &[String], question: Option<&[u8]>, folder: &Path, days: Option<u64>) -> Result<String> {
        const COMMON: &[&str] = &["the", "my", "for", "and", "file", "files", "folder", "document", "documents", "where"];
        let words: Vec<String> = words.iter().flat_map(|w| plain(w).split(|c: char| !c.is_alphanumeric()).map(str::to_owned).collect::<Vec<_>>())
            .filter(|w| w.chars().count() > 1 && !COMMON.contains(&w.as_str())).collect();
        let since = days.map_or(0, |d| seconds(SystemTime::now()) - d.min(100_000) as i64 * 86400);
        let line = |f: &Found| {
            let size = if f.folder { "a folder".into() } else if f.size < 1 << 20 { format!("{} KB", f.size.div_ceil(1024)) } else { format!("{} MB", f.size >> 20) };
            format!("{}{}  ({size}, {})\n", show(&self.home, &f.path), if f.folder { "/" } else { "" }, ago(f.changed))
        };

        let mut names: Vec<(usize, Found)> = self.walk(folder, false).into_iter().filter(|f| f.changed >= since).filter_map(|f| {
            if words.is_empty() {
                let quiet = f.path.strip_prefix(&self.home).is_ok_and(|p| !p.iter().any(|c| c.to_string_lossy().starts_with('.')));
                return (quiet && !f.folder).then_some((0, f));
            }
            let name = plain(&f.path.file_name()?.to_string_lossy());
            let above = plain(&f.path.parent()?.strip_prefix(&self.home).ok()?.to_string_lossy());
            let hits = |t: &str| words.iter().filter(|w| t.contains(w.trim_end_matches('s'))).count();
            let in_name = hits(&name);
            // Files the user made come before settings and program data.
            let dotted = above.starts_with('.') || above.contains("/.") || name.starts_with('.');
            (in_name > 0).then(|| (in_name * 6 + hits(&above).min(2) * 2 + usize::from(!dotted) * 3, f))
        }).collect();
        names.sort_by_key(|(score, f)| (std::cmp::Reverse(*score), std::cmp::Reverse(f.changed)));

        let mut out = String::new();
        let most = 20;
        if !names.is_empty() {
            out.push_str(if words.is_empty() { "The latest files:\n" } else { "By name, best first:\n" });
            names.iter().take(most).for_each(|(_, f)| out.push_str(&line(f)));
            if names.len() > most {
                out.push_str(&format!("...and {} weaker matches. Use more specific words if none of these fit.\n", names.len() - most));
            }
        }
        let texts = if words.is_empty() { vec![] } else { self.by_text(&words, folder, since)? };
        let close = question.map(|q| self.by_meaning(q, CLOSE, folder, since)).transpose()?.unwrap_or_default();
        if !close.is_empty() {
            out.push_str("\nBy meaning, closest first. These may use other words, or not fit at all:\n");
            for (_, f, piece) in &close {
                out.push_str(&format!("{}    \"{}\"\n", line(f), piece.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
        if !texts.is_empty() {
            out.push_str("\nBy the text inside, best first:\n");
            for (f, snippet) in texts.iter().filter(|(f, _)| !close.iter().any(|(_, c, _)| c.path == f.path)) {
                out.push_str(&format!("{}    \"{}\"\n", line(f), snippet.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
        for r in self.hidden.roots().iter().filter(|r| r.starts_with(folder) && r.exists()) {
            let name = plain(&r.file_name().unwrap_or_default().to_string_lossy());
            if words.iter().any(|w| w.len() > 2 && name.contains(w.trim_end_matches('s'))) {
                out.push_str(&format!("\n{} exists. Its contents are hidden from Hotrod, but check_path can list the names in it.\n", show(&self.home, r)));
            }
        }
        if out.is_empty() {
            out = "Nothing matches. Try other words, such as a synonym, another language or part of the name.\n".into();
        }
        if !self.contents {
            out.push_str("\n[Only names were searched, because looking inside documents is turned off.]");
        } else if !self.built.load(Ordering::Relaxed) {
            out.push_str(&format!("\n[The text index is still being built: {} documents to go. Names are complete.]", self.left.load(Ordering::Relaxed)));
        }
        Ok(out)
    }

    fn by_text(&self, words: &[String], folder: &Path, since: i64) -> Result<Vec<(Found, String)>> {
        let db = self.db();
        let mut find = db.prepare(
            "SELECT f.path, f.changed, f.size, snippet(texts, 1, '', '', ' ... ', 14) FROM texts JOIN files f ON f.id = texts.rowid
             WHERE texts MATCH ?1 AND f.changed >= ?2 ORDER BY bm25(texts, 4.0, 1.0) LIMIT 300",
        )?;
        let quoted: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
        let mut out: Vec<(Found, String)> = Vec::new();
        // Documents with every word come first.
        for query in [quoted.join(" AND "), quoted.join(" OR ")] {
            let rows = find.query_map(params![query, since], |r| {
                Ok((Found { path: PathBuf::from(r.get::<_, String>(0)?), folder: false, changed: r.get(1)?, size: r.get::<_, i64>(2)? as u64 }, r.get::<_, String>(3)?))
            })?;
            for row in rows {
                let (f, snippet) = row?;
                // The rules may have changed since it was indexed.
                if out.len() < 10 && f.path.starts_with(folder) && !self.hidden.is_hidden(&f.path) && f.path.exists() && !out.iter().any(|(o, _)| o.path == f.path) {
                    out.push((f, snippet));
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hotrod_core::command::Output;

    /// Pretends to read a document.
    struct Reader;
    #[async_trait::async_trait]
    impl Shell for Reader {
        fn check(&self, _: &CommandSpec) -> Result<()> {
            Ok(())
        }
        async fn run(&self, s: &CommandSpec) -> Result<Output> {
            assert!(s.write.is_empty() && !s.network);
            Ok(Output { text: "The lease ends in Valencia".into(), code: Some(0), timed_out: false })
        }
    }

    /// Knows three topics, whatever the words.
    struct Topics;
    #[async_trait::async_trait]
    impl Meaning for Topics {
        fn name(&self) -> &str {
            "topics"
        }
        async fn numbers(&self, texts: &[String], _: bool) -> Result<Vec<Vec<f32>>> {
            let topic = |t: &str, words: &[&str]| if words.iter().any(|w| t.to_lowercase().contains(w)) { 1.0 } else { 0.0 };
            Ok(texts.iter().map(|t| {
                let mut v = vec![0.0; 256];
                v[0] = topic(t, &["lease", "rent", "apartment"]);
                v[1] = topic(t, &["bee", "honey", "hive"]);
                // Texts on no topic are unlike each other too.
                if v[0] + v[1] == 0.0 {
                    v[2 + t.bytes().map(usize::from).sum::<usize>() % 250] = 1.0;
                }
                v
            }).collect())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finds_by_meaning_once_there_was_time() {
        let (_t, i) = setup();
        std::fs::write(i.home.join("notes/essay.md"), "How a hive survives the winter without any flowers.").unwrap();
        i.update(true).await.unwrap();
        let find = |about: &'static str| i.find(&[], about, None, None);
        i.understand(|| false).await.unwrap();
        assert_eq!(i.db().query_row("SELECT count(*) FROM meanings", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "nothing is worked out while busy");
        let out = find("honey insects").await.unwrap();
        assert!(out.split("By meaning").nth(1).unwrap().lines().nth(1).unwrap().contains("essay.md") && !out.split("By meaning").nth(1).unwrap().contains("scan.pdf"), "{out}");
        assert!(find("my rent").await.unwrap().split("By meaning").nth(1).unwrap().contains("scan.pdf"));
        // Changed and deleted documents lose their old meaning.
        std::fs::write(i.home.join("notes/essay.md"), "Nothing about insects any more, only trains and buses.").unwrap();
        i.update(true).await.unwrap();
        assert!(!find("honey insects").await.unwrap().contains("By meaning"));
        let left: i64 = i.db().query_row("SELECT count(*) FROM meanings WHERE file NOT IN (SELECT id FROM files)", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    /// Shows how close real documents are to some questions: `QUERY='a|b' cargo test -p hotrod-daemon --lib how_close -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the model, and reads the user's documents"]
    async fn how_close_real_documents_are() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let server = Arc::new(crate::model::Server::new(Default::default()).unwrap());
        let m = Arc::new(crate::model::Embedder { server, model: "nomic-embed-text".into() });
        let i = Index::new(home.clone(), Arc::new(Hidden::new(&home, [])), Arc::new(Reader), None, true, Some(m.clone())).unwrap();
        i.update(false).await.unwrap();
        let start = std::time::Instant::now();
        i.understand(|| true).await.unwrap();
        let count = |sql: &str| i.db().query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        println!("{} documents, {} pieces, {:.0?}", count("SELECT count(*) FROM files"), count("SELECT count(*) FROM meanings"), start.elapsed());
        for q in std::env::var("QUERY").unwrap().split('|') {
            let n = pack(&m.numbers(&[q.to_owned()], true).await.unwrap()[0]);
            println!("## {q}");
            for (c, f, _) in i.by_meaning(&n, 0.0, &home, 0).unwrap() {
                println!("  {c:.2} {}", show(&home, &f.path));
            }
        }
    }

    fn setup() -> (tempfile::TempDir, Index) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap().join("home");
        for (f, text) in [
            ("Downloads/Biology Final Exam.txt", "Name the organelles"),
            ("src/studyapp/data/biology_textbook.txt", "a textbook"),
            ("notes/trip.md", "Flight to Málaga, password=hunter2hunter2"),
            ("notes/scan.pdf", "%PDF"),
            ("proj/node_modules/x/biology.md", "clutter"),
            ("proj/.env", "biology secret"),
            (".ssh/id_ed25519", "biology secret"),
        ] {
            std::fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
            std::fs::write(home.join(f), text).unwrap();
        }
        let hidden = Arc::new(Hidden::new(&home, []));
        (tmp, Index::new(home, hidden, Arc::new(Reader), None, true, Some(Arc::new(Topics))).unwrap())
    }

    async fn find(i: &Index, words: &[&str]) -> String {
        i.find(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>(), "", None, None).await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finds_names_and_text_but_nothing_hidden() {
        let (_t, i) = setup();
        assert!(find(&i, &["x"]).await.contains("still being built"));
        i.update(true).await.unwrap();
        let out = find(&i, &["biology", "final"]).await;
        assert!(out.lines().nth(1).unwrap().starts_with("~/Downloads/Biology Final Exam.txt"), "{out}");
        assert!(out.contains("biology_textbook") && !out.contains("node_modules") && !out.contains(".env") && !out.contains("still being built"), "{out}");
        assert!(find(&i, &["organelles"]).await.contains("Biology Final Exam.txt"));
        assert!(find(&i, &["malaga"]).await.contains("trip.md"), "accents do not matter");
        assert!(!find(&i, &["flight"]).await.contains("hunter2"));
        assert!(find(&i, &["valencia"]).await.contains("scan.pdf"));
        let keys = find(&i, &["ssh"]).await;
        assert!(keys.contains("~/.ssh exists") && !keys.contains("id_ed25519"), "{keys}");
        assert!(find(&i, &["\"quoted*", "(AND"]).await.contains("Nothing matches"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn follows_changes() {
        let (_t, i) = setup();
        i.update(true).await.unwrap();
        std::fs::write(i.home.join("notes/trip.md"), "Now it is Lisbon instead").unwrap();
        std::fs::write(i.home.join("notes/new.txt"), "Porto").unwrap();
        std::fs::remove_file(i.home.join("Downloads/Biology Final Exam.txt")).unwrap();
        assert!(find(&i, &["lisbon"]).await.contains("trip.md"));
        assert!(!find(&i, &["flight"]).await.contains("trip.md"));
        assert!(find(&i, &["porto"]).await.contains("new.txt"));
        assert!(!find(&i, &["organelles"]).await.contains("Exam"));
        assert!(i.find(&[], "", None, Some(1)).await.unwrap().contains("new.txt"));
        assert!(!i.find(&["porto".into()], "", Some(&i.home.join("src")), None).await.unwrap().contains("new.txt"));
    }
}
