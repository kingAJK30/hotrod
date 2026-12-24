//! Changes to files: shown as a diff, backed up first, and undoable.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::action::Action;
use crate::hidden::{Hidden, absolute, real, show};
use crate::policy::is_code_name;
use crate::system::AudioChange;

const MAX_TEXT: u64 = 2 * 1024 * 1024;
const MAX_BACKUP: u64 = 200 * 1024 * 1024;

pub struct Files {
    home: PathBuf,
    hidden: Arc<Hidden>,
    backups: PathBuf,
}

/// A change worked out but not made. Holds what the user is shown and exactly what will be written.
#[derive(Debug)]
pub struct Prepared {
    change: Change,
    /// The diff, or a sentence where a diff makes no sense.
    pub preview: String,
}

#[derive(Debug)]
enum Change {
    /// `before` is the hash the diff was made against, or `None` for a new file.
    Put { path: PathBuf, before: Option<String>, after: Vec<u8> },
    Move { from: PathBuf, to: PathBuf },
    Delete { path: PathBuf, before: String },
    /// Moved into the backups, where it is kept like any other backup.
    DeleteFolder { path: PathBuf },
    MakeFolder { path: PathBuf },
}

/// How to reverse a change, recorded before it is made.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Undo {
    /// Put the backup back, or remove the file if there is none. `now` is what Hotrod left there, `None` for nothing.
    Restore { path: PathBuf, backup: Option<PathBuf>, mode: u32, now: Option<String>, made_dirs: Vec<PathBuf> },
    MoveBack { from: PathBuf, to: PathBuf, made_dirs: Vec<PathBuf> },
    RestoreFolder { path: PathBuf, backup: PathBuf },
    /// Remove folders that were created, deepest first, unless something is in them.
    RemoveFolders { made: Vec<PathBuf> },
    /// Put a sound setting back. For the default device, `device` is the earlier one.
    Audio { device: String, change: AudioChange },
    ForgetAgain { id: i64 },
    RememberAgain { fact: String },
}

/// Why a change was not made.
#[derive(Debug)]
pub enum ApplyError {
    /// The file is not what the user was shown, so there must be a new diff and a new question.
    Changed,
    Failed(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for ApplyError {
    fn from(e: E) -> Self {
        ApplyError::Failed(e.into())
    }
}

pub fn hash(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_file(path: &Path) -> std::io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(hash(&fs::read(path)?))),
        Ok(_) => Ok(Some("not a regular file".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Files {
    /// `home` must have its symlinks resolved.
    pub fn new(home: PathBuf, hidden: Arc<Hidden>, backups: PathBuf) -> Self {
        Self { home, hidden, backups }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Turn a path from the model into a real one Hotrod may use. Links are followed first, so they cannot lead astray.
    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        if path.trim().is_empty() || path.contains('\0') {
            bail!("a path is missing");
        }
        let path = real(&absolute(&self.home, path));
        if !path.starts_with(&self.home) {
            let why = if path.starts_with("/nix/store") { ": it is managed by Nix, so change its source instead" } else { "" };
            bail!("{} is outside the home folder{why}", path.display());
        }
        if self.hidden.is_hidden(&path) {
            bail!("{} is hidden from Hotrod because it may hold secrets", show(&self.home, &path));
        }
        Ok(path)
    }

    pub fn is_hidden(&self, path: &Path) -> bool {
        self.hidden.is_hidden(path)
    }

    /// Whether a path holds code or config, by its name and content.
    pub fn is_code(&self, path: &Path) -> bool {
        if is_code_name(path.strip_prefix(&self.home).unwrap_or(path)) || path.is_dir() {
            return true;
        }
        let Ok(mut f) = fs::File::open(path) else { return false };
        let mut start = [0; 2];
        let script = f.read_exact(&mut start).is_ok() && &start == b"#!";
        script || f.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }

    /// Work out a file change without making it. Returns `None` for actions that are not file changes.
    pub fn prepare(&self, action: &Action) -> Result<Option<Prepared>> {
        let name = |p: &Path| show(&self.home, p);
        Ok(Some(match action {
            Action::Write { path, content } => {
                let before = self.text(path)?;
                self.put(path, before, content.clone())?
            }
            Action::Edit { path, old_text, new_text } => {
                let before = self.text(path)?.with_context(|| format!("{} does not exist", name(path)))?;
                let n = if old_text.is_empty() { 0 } else { before.matches(old_text.as_str()).count() };
                if n != 1 {
                    bail!("old_text occurs {n} times in {}, but must occur exactly once. Read the file and copy the text exactly.", name(path));
                }
                let after = before.replacen(old_text.as_str(), new_text, 1);
                self.put(path, Some(before), after)?
            }
            Action::Move { from, to } => {
                // The folder may hold hidden files, and a hidden place must not be created by a move.
                if self.hidden.contains_root(from) || self.home.starts_with(from) {
                    bail!("{} holds hidden files, so it cannot be moved", name(from));
                }
                if fs::symlink_metadata(from).is_err() {
                    bail!("{} does not exist", name(from));
                }
                let to = if to.is_dir() { to.join(from.file_name().context("no file name")?) } else { to.clone() };
                if fs::symlink_metadata(&to).is_ok() {
                    bail!("{} already exists", name(&to));
                }
                if to.starts_with(from) || self.hidden.is_hidden(&to) || self.hidden.contains_root(&to) {
                    bail!("cannot move it to {}", name(&to));
                }
                Prepared { preview: format!("{} -> {}", name(from), name(&to)), change: Change::Move { from: from.clone(), to } }
            }
            Action::MakeFolder { path } => {
                if path.is_dir() {
                    bail!("{} already exists", name(path));
                }
                Prepared { preview: String::new(), change: Change::MakeFolder { path: path.clone() } }
            }
            Action::Delete { path } => {
                let meta = fs::symlink_metadata(path).with_context(|| format!("{} does not exist", name(path)))?;
                if meta.is_dir() {
                    if self.hidden.contains_root(path) || self.home.starts_with(path) {
                        bail!("{} holds hidden files, so it cannot be deleted", name(path));
                    }
                    return Ok(Some(Prepared { preview: contents(path), change: Change::DeleteFolder { path: path.clone() } }));
                }
                if !meta.is_file() {
                    bail!("{} is not a regular file", name(path));
                }
                if meta.len() > MAX_BACKUP {
                    bail!("{} is too large to back up first", name(path));
                }
                let data = fs::read(path)?;
                let preview = match std::str::from_utf8(&data) {
                    Ok(text) if data.len() < 20_000 => diff(&name(path), text, "", "/dev/null"),
                    _ => format!("Delete {} ({} bytes)", name(path), data.len()),
                };
                Prepared { preview, change: Change::Delete { path: path.clone(), before: hash(&data) } }
            }
            _ => return Ok(None),
        }))
    }

    fn text(&self, path: &Path) -> Result<Option<String>> {
        let name = show(&self.home, path);
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(m) if !m.is_file() => bail!("{name} is not a regular file"),
            Ok(m) if m.len() > MAX_TEXT => bail!("{name} is too large to edit"),
            Ok(_) => Ok(Some(String::from_utf8(fs::read(path)?).ok().with_context(|| format!("{name} is not a text file"))?)),
        }
    }

    fn put(&self, path: &Path, before: Option<String>, after: String) -> Result<Prepared> {
        if before.as_ref() == Some(&after) {
            bail!("{} already says exactly that", show(&self.home, path));
        }
        let name = show(&self.home, path);
        let preview = match &before {
            Some(b) => diff(&name, b, &after, &name),
            None => diff("/dev/null", "", &after, &name),
        };
        let before = before.map(|b| hash(b.as_bytes()));
        Ok(Prepared { preview, change: Change::Put { path: path.to_owned(), before, after: after.into_bytes() } })
    }

    /// Back up what a change will replace. The result must be saved before calling [`Files::apply`].
    pub fn back_up(&self, prepared: &Prepared, id: i64) -> Result<Undo> {
        let save = |path: &Path| -> Result<(Option<PathBuf>, u32)> {
            let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
            fs::create_dir_all(&self.backups)?;
            fs::set_permissions(&self.backups, fs::Permissions::from_mode(0o700))?;
            let to = self.backups.join(id.to_string());
            let mut f = tempfile_in(&self.backups, 0o600)?;
            f.1.write_all(&fs::read(path)?)?;
            f.1.sync_all()?;
            fs::rename(&f.0, &to)?;
            Ok((Some(to), mode))
        };
        Ok(match &prepared.change {
            Change::Put { path, before, after } => {
                let (backup, mode) = if before.is_some() { save(path)? } else { (None, 0) };
                Undo::Restore { path: path.clone(), backup, mode, now: Some(hash(after)), made_dirs: missing_parents(path) }
            }
            Change::Delete { path, .. } => {
                let (backup, mode) = save(path)?;
                Undo::Restore { path: path.clone(), backup, mode, now: None, made_dirs: vec![] }
            }
            Change::DeleteFolder { path } => {
                fs::create_dir_all(&self.backups)?;
                fs::set_permissions(&self.backups, fs::Permissions::from_mode(0o700))?;
                Undo::RestoreFolder { path: path.clone(), backup: self.backups.join(id.to_string()) }
            }
            Change::MakeFolder { path } => Undo::RemoveFolders { made: std::iter::once(path.clone()).chain(missing_parents(path)).collect() },
            Change::Move { from, to } => Undo::MoveBack { from: to.clone(), to: from.clone(), made_dirs: missing_parents(to) },
        })
    }

    /// Make the change, unless the files are no longer what the user was shown. `id` is the one given to [`Files::back_up`].
    pub fn apply(&self, prepared: Prepared, id: i64) -> Result<(), ApplyError> {
        match prepared.change {
            Change::MakeFolder { path } => {
                self.still_allowed(&path)?;
                Ok(fs::create_dir_all(&path)?)
            }
            Change::DeleteFolder { path } => {
                self.still_allowed(&path)?;
                Ok(rename_new(&path, &self.backups.join(id.to_string())).with_context(|| format!("{} could not be moved to the backups", show(&self.home, &path)))?)
            }
            Change::Put { path, before, after } => {
                self.still_allowed(&path)?;
                if hash_file(&path)? != before {
                    return Err(ApplyError::Changed);
                }
                fs::create_dir_all(path.parent().context("no parent folder")?)?;
                let mode = before.is_some().then(|| fs::metadata(&path)).transpose()?.map(|m| m.permissions().mode() & 0o7777);
                Ok(put_file(&path, &after, mode, before.is_none())?)
            }
            Change::Move { from, to } => {
                self.still_allowed(&from)?;
                self.still_allowed(&to)?;
                fs::create_dir_all(to.parent().context("no parent folder")?)?;
                Ok(rename_new(&from, &to)?)
            }
            Change::Delete { path, before } => {
                self.still_allowed(&path)?;
                if hash_file(&path)? != Some(before) {
                    return Err(ApplyError::Changed);
                }
                Ok(fs::remove_file(&path)?)
            }
        }
    }

    /// A folder may have been swapped for a link since the path was resolved.
    fn still_allowed(&self, path: &Path) -> Result<()> {
        if real(path) != path || !path.starts_with(&self.home) || self.hidden.is_hidden(path) {
            bail!("{} no longer leads to the same place", show(&self.home, path));
        }
        Ok(())
    }

    /// Reverse a file change, unless something else has changed the file since.
    pub fn undo(&self, undo: &Undo) -> Result<()> {
        let changed = |p: &Path| anyhow::anyhow!("{} has changed since, so it was left alone", show(&self.home, p));
        let made = match undo {
            Undo::Restore { path, backup, mode, now, made_dirs } => {
                self.still_allowed(path)?;
                if hash_file(path)? != *now {
                    return Err(changed(path));
                }
                match backup {
                    Some(b) => {
                        let data = fs::read(b).context("the backup is gone")?;
                        fs::create_dir_all(path.parent().context("no parent folder")?)?;
                        put_file(path, &data, Some(*mode), now.is_none())?;
                    }
                    None => fs::remove_file(path)?,
                }
                made_dirs
            }
            Undo::MoveBack { from, to, made_dirs } => {
                self.still_allowed(from)?;
                self.still_allowed(to)?;
                if fs::symlink_metadata(from).is_err() || fs::symlink_metadata(to).is_ok() {
                    return Err(changed(from));
                }
                fs::create_dir_all(to.parent().context("no parent folder")?)?;
                rename_new(from, to)?;
                made_dirs
            }
            Undo::RestoreFolder { path, backup } => {
                self.still_allowed(path)?;
                if fs::symlink_metadata(path).is_ok() {
                    return Err(changed(path));
                }
                fs::create_dir_all(path.parent().context("no parent folder")?)?;
                return rename_new(backup, path);
            }
            Undo::RemoveFolders { made } => {
                self.still_allowed(made.first().context("no folder")?)?;
                if fs::read_dir(&made[0]).is_ok_and(|mut d| d.next().is_some()) {
                    bail!("{} is no longer empty, so it was left alone", show(&self.home, &made[0]));
                }
                made
            }
            _ => bail!("this is not a file change"),
        };
        // Deepest first. Folders with anything else in them stay.
        for d in made.iter() {
            let _ = fs::remove_dir(d);
        }
        Ok(())
    }

    /// Delete backups that are no longer needed.
    pub fn forget(&self, ids: &[i64]) {
        for id in ids {
            let backup = self.backups.join(id.to_string());
            let _ = if backup.is_dir() { fs::remove_dir_all(backup) } else { fs::remove_file(backup) };
        }
    }
}

/// What a folder holds, for a question about deleting it.
fn contents(path: &Path) -> String {
    const MOST: usize = 20_000;
    let (mut files, mut bytes, mut names, mut todo) = (0usize, 0u64, Vec::new(), vec![path.to_owned()]);
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push(e.path());
            } else {
                files += 1;
                bytes += e.metadata().map_or(0, |m| m.len());
                if names.len() < 8 {
                    names.push(e.path().strip_prefix(path).unwrap_or(&e.path()).display().to_string());
                }
            }
        }
        if files > MOST {
            return format!("More than {MOST} files, such as {}. It can be undone for 30 days.", names.join(", "));
        }
    }
    let list = if files > names.len() { format!("{} and {} more", names.join(", "), files - names.len()) } else { names.join(", ") };
    format!("{files} files, {} KB{}{list}. It can be undone for 30 days.", bytes.div_ceil(1024), if list.is_empty() { "" } else { ": " })
}

/// Folders that must be created for `path`, deepest first.
fn missing_parents(path: &Path) -> Vec<PathBuf> {
    path.ancestors().skip(1).take_while(|p| !p.exists()).map(Path::to_owned).collect()
}

fn tempfile_in(dir: &Path, mode: u32) -> Result<(PathBuf, fs::File)> {
    use std::os::unix::fs::OpenOptionsExt;
    for n in 0..100 {
        let path = dir.join(format!(".hotrod-{}-{n}.tmp", std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot write in {}", dir.display())),
        }
    }
    bail!("cannot create a temporary file in {}", dir.display())
}

/// Write a file in one step, so it is never left half-written.
fn put_file(path: &Path, data: &[u8], mode: Option<u32>, new: bool) -> Result<()> {
    let (tmp, mut f) = tempfile_in(path.parent().context("no parent folder")?, 0o644)?;
    let done = (|| {
        f.write_all(data)?;
        if let Some(mode) = mode {
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        f.sync_all()?;
        if new { rename_new(&tmp, path) } else { Ok(fs::rename(&tmp, path)?) }
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Rename without ever replacing an existing file.
fn rename_new(from: &Path, to: &Path) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).with_context(|| format!("could not move to {}", to.display()))
}

fn diff(from: &str, before: &str, after: &str, to: &str) -> String {
    similar::TextDiff::from_lines(before, after).unified_diff().context_radius(3).header(from, to).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Files) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let hidden = Arc::new(Hidden::new(&home, [".local/share/hotrod".into()]));
        let files = Files::new(home.clone(), hidden, home.join(".local/share/hotrod/backups"));
        fs::write(home.join("a.rs"), "one\ntwo\n").unwrap();
        fs::set_permissions(home.join("a.rs"), fs::Permissions::from_mode(0o755)).unwrap();
        (tmp, files)
    }
    fn change(f: &Files, a: &Action, id: i64) -> Undo {
        let p = f.prepare(a).unwrap().unwrap();
        let u = f.back_up(&p, id).unwrap();
        f.apply(p, id).unwrap();
        u
    }
    fn edit(f: &Files, new: &str) -> Action {
        Action::Edit { path: f.home.join("a.rs"), old_text: "two".into(), new_text: new.into() }
    }

    #[test]
    fn writes_what_the_diff_shows_and_undoes_it() {
        let (_t, f) = setup();
        let p = f.prepare(&edit(&f, "2")).unwrap().unwrap();
        assert!(p.preview.contains("-two\n+2\n"), "{}", p.preview);
        assert_eq!(fs::read_to_string(f.home.join("a.rs")).unwrap(), "one\ntwo\n", "preparing changes nothing");
        let u = change(&f, &edit(&f, "2"), 1);
        assert_eq!(fs::read_to_string(f.home.join("a.rs")).unwrap(), "one\n2\n");
        f.undo(&u).unwrap();
        assert_eq!(fs::read_to_string(f.home.join("a.rs")).unwrap(), "one\ntwo\n");
        assert_eq!(fs::metadata(f.home.join("a.rs")).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(f.undo(&u).is_err(), "not twice");
    }

    #[test]
    fn a_file_changed_since_the_diff_is_not_written() {
        let (_t, f) = setup();
        let p = f.prepare(&edit(&f, "2")).unwrap().unwrap();
        fs::write(f.home.join("a.rs"), "one\ntwo\nthree\n").unwrap();
        assert!(matches!(f.apply(p, 1), Err(ApplyError::Changed)));
        assert_eq!(fs::read_to_string(f.home.join("a.rs")).unwrap(), "one\ntwo\nthree\n");
        // Likewise for a new file that has appeared, and for undo.
        let new = Action::Write { path: f.home.join("b.rs"), content: "x".into() };
        let p = f.prepare(&new).unwrap().unwrap();
        fs::write(f.home.join("b.rs"), "theirs").unwrap();
        assert!(matches!(f.apply(p, 1), Err(ApplyError::Changed)));
        let u = change(&f, &edit(&f, "2"), 1);
        fs::write(f.home.join("a.rs"), "mine").unwrap();
        assert!(f.undo(&u).is_err());
        assert_eq!(fs::read_to_string(f.home.join("a.rs")).unwrap(), "mine");
    }

    #[test]
    fn new_moved_and_deleted_files_can_be_undone() {
        let (_t, f) = setup();
        let at = |p: &str| f.home.join(p);
        let u = change(&f, &Action::Write { path: at("x/y/n.md"), content: "hi".into() }, 1);
        assert!(at("x/y/n.md").exists());
        f.undo(&u).unwrap();
        assert!(!at("x").exists());
        let u = change(&f, &Action::Move { from: at("a.rs"), to: at("src/b.rs") }, 2);
        assert!(at("src/b.rs").exists() && !at("a.rs").exists());
        f.undo(&u).unwrap();
        assert!(at("a.rs").exists() && !at("src").exists());
        let u = change(&f, &Action::Delete { path: at("a.rs") }, 3);
        assert!(!at("a.rs").exists());
        f.undo(&u).unwrap();
        assert_eq!(fs::read_to_string(at("a.rs")).unwrap(), "one\ntwo\n");
        fs::write(at("taken"), "").unwrap();
        assert!(f.prepare(&Action::Move { from: at("a.rs"), to: at("taken") }).is_err(), "never overwrites");
    }

    #[test]
    fn whole_folders_can_be_made_deleted_and_brought_back() {
        let (_t, f) = setup();
        let at = |p: &str| f.home.join(p);
        let made = change(&f, &Action::MakeFolder { path: at("new/deep") }, 1);
        fs::write(at("new/deep/x.c"), "int x;").unwrap();
        assert!(f.undo(&made).is_err() && at("new/deep/x.c").exists(), "a folder in use stays");
        let p = f.prepare(&Action::Delete { path: at("new") }).unwrap().unwrap();
        assert!(p.preview.contains("1 files") && p.preview.contains("deep/x.c"), "{}", p.preview);
        let gone = change(&f, &Action::Delete { path: at("new") }, 2);
        assert!(!at("new").exists());
        f.undo(&gone).unwrap();
        assert_eq!(fs::read_to_string(at("new/deep/x.c")).unwrap(), "int x;");
        change(&f, &Action::Delete { path: at("new") }, 3);
        f.forget(&[3]);
        assert!(!f.backups.join("3").exists());
        fs::create_dir_all(at(".config/x")).unwrap();
        for p in ["", ".config", ".local"] {
            assert!(f.prepare(&Action::Delete { path: at(p) }).is_err(), "{p}");
        }
        let empty = change(&f, &Action::MakeFolder { path: at("a/b") }, 4);
        f.undo(&empty).unwrap();
        assert!(!at("a").exists());
    }

    #[test]
    fn hidden_and_outside_paths_are_refused_even_through_links() {
        let (_t, f) = setup();
        fs::create_dir_all(f.home.join(".ssh")).unwrap();
        std::os::unix::fs::symlink(f.home.join(".ssh"), f.home.join("keys")).unwrap();
        std::os::unix::fs::symlink("/etc", f.home.join("etc")).unwrap();
        for p in ["~/.ssh/config", "keys/config", "etc/passwd", "/etc/passwd", "../x", "proj/.env", ".local/share/hotrod/hotrod.db", ""] {
            assert!(f.resolve(p).is_err(), "{p}");
        }
        assert_eq!(f.resolve("~/new/file.md").unwrap(), f.home.join("new/file.md"));
        // A folder swapped for a link after the path was approved.
        fs::create_dir(f.home.join("d")).unwrap();
        let p = f.prepare(&Action::Write { path: f.home.join("d/authorized_keys"), content: "x".into() }).unwrap().unwrap();
        fs::remove_dir(f.home.join("d")).unwrap();
        std::os::unix::fs::symlink(f.home.join(".ssh"), f.home.join("d")).unwrap();
        assert!(f.apply(p, 1).is_err());
        assert!(!f.home.join(".ssh/authorized_keys").exists());
    }

    #[test]
    fn scripts_count_as_code_whatever_their_name() {
        let (_t, f) = setup();
        fs::write(f.home.join("notes.txt"), "#!/bin/sh\n").unwrap();
        fs::write(f.home.join("plain.txt"), "hi").unwrap();
        assert!(f.is_code(&f.home.join("notes.txt")));
        assert!(!f.is_code(&f.home.join("plain.txt")) && !f.is_code(&f.home.join("new.txt")));
    }
}
