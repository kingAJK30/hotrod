//! Lets a command change a folder without changing it.
//!
//! The command works on a temporary layer over the real folder. Afterwards, build output moves to the real folder, and
//! everything else is handed back for the user to see first. This is what keeps formatters, `sed -i` and the like from
//! getting around the rule that code changes are shown as a diff.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hotrod_core::command::{After, FileChange, Held};
use hotrod_core::hidden::Hidden;
use hotrod_core::policy::is_code_name;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// Folders that hold what tools make. In a git project they count only if git ignores them.
const BUILD: &[&str] = &[
    "target", "node_modules", "dist", "build", "out", "result", "coverage", ".next", ".nuxt", ".svelte-kit", ".turbo", ".parcel-cache", ".vite", ".cache", "__pycache__",
    ".venv", "venv", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox", ".gradle", ".zig-cache", "zig-cache", "zig-out", "_build", "cmake-build-debug", "cmake-build-release", "builddir",
];
/// Larger files cannot be shown or backed up.
const MAX_FILE: u64 = 20 * 1024 * 1024;
const MAX_ALL: u64 = 100 * 1024 * 1024;
const MAX_CHANGES: usize = 400;

/// A real folder with the layer that takes the changes. The layer is deleted when this is dropped.
pub struct Layer {
    pub real: PathBuf,
    pub upper: PathBuf,
    pub work: PathBuf,
    /// Existing build folders, which the command changes directly.
    pub through: Vec<PathBuf>,
    base: PathBuf,
    rules: Rules,
}

impl Drop for Layer {
    fn drop(&mut self) {
        remove(&self.base);
    }
}

/// Delete a layer, including the parts the kernel made unreadable.
pub fn remove(path: &Path) {
    fn open_up(path: &Path) {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        for e in fs::read_dir(path).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                open_up(&e.path());
            }
        }
    }
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        open_up(path);
        let _ = fs::remove_dir_all(path);
    }
}

impl Layer {
    /// `home` must be resolved, and `real` a resolved folder in it. `scratch` is on the same file system if possible.
    pub fn new(home: &Path, real: &Path, scratch: &Path) -> Result<Self> {
        fs::create_dir_all(scratch)?;
        let base = tempfile::Builder::new().prefix("layer-").tempdir_in(scratch)?.keep();
        let (upper, work) = (base.join("upper"), base.join("work"));
        fs::create_dir(&upper)?;
        fs::create_dir(&work)?;
        let rules = Rules::new(home, real);
        let mut through = Vec::new();
        let mut todo = vec![(real.to_owned(), 0)];
        while let Some((dir, depth)) = todo.pop() {
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                // Links are not followed, so a link called `target` is not a build folder.
                if !e.file_type().is_ok_and(|t| t.is_dir()) || e.file_name() == ".git" {
                    continue;
                }
                if rules.is_build(&e.path()) {
                    through.push(e.path());
                } else if depth < 6 {
                    todo.push((e.path(), depth + 1));
                }
            }
        }
        Ok(Self { real: real.to_owned(), upper, work, through, base, rules })
    }

    /// Move build output to the real folder and describe the rest.
    pub fn collect(&mut self, hidden: &Hidden, held: &mut Held) -> Result<()> {
        let mut bytes = held.changes.iter().map(|c| if let After::File { data, .. } = &c.after { data.len() as u64 } else { 0 }).sum();
        self.walk(&self.upper.clone(), hidden, held, &mut bytes)
    }

    fn walk(&mut self, dir: &Path, hidden: &Hidden, held: &mut Held, bytes: &mut u64) -> Result<()> {
        let inside = dir.strip_prefix(&self.upper)?.to_owned();
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        // The command deleted this folder and made a new one in its place, so what the old one held is gone.
        if is_opaque(dir) && !inside.as_os_str().is_empty() {
            for e in fs::read_dir(self.real.join(&inside)).into_iter().flatten().flatten() {
                if !entries.iter().any(|n| n.file_name() == e.file_name()) {
                    self.gone(&e.path(), hidden, held);
                }
            }
        }
        for e in entries {
            let (layer, real) = (e.path(), self.real.join(&inside).join(e.file_name()));
            let meta = fs::symlink_metadata(&layer)?;
            let old = fs::symlink_metadata(&real).ok();
            if e.file_name() == ".git" {
                held.left_out.push((real, "git's own data can only be changed with the commit tool".into()));
                continue;
            }
            // How the kernel marks something as deleted.
            if meta.file_type().is_char_device() && meta.rdev() == 0 {
                self.gone(&real, hidden, held);
                continue;
            }
            if hidden.is_hidden(&real) {
                held.left_out.push((real, "it may hold secrets, so it is hidden from Hotrod".into()));
                continue;
            }
            if meta.is_dir() {
                if self.rules.is_build(&real) && old.is_none() {
                    carry(&layer, &real)?;
                    continue;
                }
                if old.as_ref().is_some_and(|o| !o.is_dir()) {
                    held.left_out.push((real, "it would replace a file with a folder".into()));
                    continue;
                }
                let empty = fs::read_dir(&layer)?.next().is_none();
                if old.is_none() && empty {
                    held.changes.push(FileChange { path: real, after: After::Folder });
                } else {
                    self.walk(&layer, hidden, held, bytes)?;
                }
                continue;
            }
            if meta.file_type().is_symlink() {
                if fs::read_link(&layer).ok() != fs::read_link(&real).ok() {
                    held.left_out.push((real, "links are not carried over".into()));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let ignored = self.rules.is_build(&real) || self.rules.is_ignored(&real, false);
            let name = real.strip_prefix(&self.rules.home).unwrap_or(&real).to_owned();
            // New files that git ignores are made by tools. New large documents, such as a converted video, are harmless.
            if old.is_none() && ((ignored && !dotted(&real, &self.rules.root)) || (meta.len() > MAX_FILE && !is_code_name(&name))) {
                carry(&layer, &real)?;
                continue;
            }
            if old.as_ref().is_some_and(|o| !o.is_file()) {
                held.left_out.push((real, "it would replace something that is not a file".into()));
                continue;
            }
            *bytes += meta.len();
            if meta.len() > MAX_FILE || *bytes > MAX_ALL || held.changes.len() >= MAX_CHANGES {
                held.left_out.push((real, "there is too much to show and back up".into()));
                continue;
            }
            let data = fs::read(&layer)?;
            let executable = meta.permissions().mode() & 0o100 != 0;
            let same = old.as_ref().is_some_and(|o| o.len() == meta.len() && (o.permissions().mode() & 0o100 != 0) == executable) && fs::read(&real).is_ok_and(|d| d == data);
            if same {
                continue;
            }
            // What tools rewrite in place, such as a cache that is not text.
            if ignored && data.contains(&0) {
                carry(&layer, &real)?;
                continue;
            }
            held.changes.push(FileChange { path: real, after: After::File { data, executable } });
        }
        Ok(())
    }

    /// Something was deleted. Whole folders are listed file by file.
    fn gone(&mut self, real: &Path, hidden: &Hidden, held: &mut Held) {
        let Ok(meta) = fs::symlink_metadata(real) else { return };
        if hidden.is_hidden(real) || hidden.contains_root(real) || real.file_name() == Some(OsStr::new(".git")) {
            held.left_out.push((real.to_owned(), "it is hidden from Hotrod or belongs to git".into()));
        } else if meta.is_dir() {
            if self.rules.is_build(real) {
                return remove(real);
            }
            for e in fs::read_dir(real).into_iter().flatten().flatten() {
                self.gone(&e.path(), hidden, held);
            }
        } else if !meta.is_file() || meta.len() > MAX_FILE || held.changes.len() >= MAX_CHANGES {
            held.left_out.push((real.to_owned(), "it cannot be backed up first, so it was not deleted".into()));
        } else {
            held.changes.push(FileChange { path: real.to_owned(), after: After::Gone });
        }
    }
}

fn dotted(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root).unwrap_or(path).iter().any(|p| p.to_string_lossy().starts_with('.'))
}

fn is_opaque(dir: &Path) -> bool {
    let mut value = [0u8; 8];
    rustix::fs::getxattr(dir, "user.overlay.opaque", &mut value).is_ok_and(|n| n > 0 && value[0] == b'y')
}

/// Move something from the layer to its real place, copying if that is on another drive.
fn carry(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy(from, to),
        r => r.with_context(|| format!("could not keep {}", to.display())),
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    } else if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if meta.is_file() {
        fs::copy(from, to)?;
    }
    Ok(())
}

/// Tells build output from the user's own files, by the rules on disk before the command ran.
struct Rules {
    home: PathBuf,
    root: PathBuf,
    git: bool,
    global: Gitignore,
    known: HashMap<PathBuf, Gitignore>,
}

impl Rules {
    fn new(home: &Path, folder: &Path) -> Self {
        let git = folder.ancestors().take_while(|p| p.starts_with(home) && *p != home).find(|p| p.join(".git").exists());
        let mut rules = Self { home: home.to_owned(), root: git.unwrap_or(folder).to_owned(), git: git.is_some(), global: Gitignore::global().0, known: HashMap::new() };
        // Read them all now, so that a command cannot change what counts as ignored.
        rules.load(folder, 0);
        for dir in folder.ancestors().take_while(|p| p.starts_with(&rules.root)).map(Path::to_owned).collect::<Vec<_>>() {
            rules.read(&dir);
        }
        rules
    }

    fn load(&mut self, dir: &Path, depth: usize) {
        self.read(dir);
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            if depth < 12 && e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != ".git" && !self.is_build(&e.path()) {
                self.load(&e.path(), depth + 1);
            }
        }
    }

    fn read(&mut self, dir: &Path) {
        if self.git && !self.known.contains_key(dir) {
            let mut b = GitignoreBuilder::new(dir);
            if dir == self.root {
                b.add(dir.join(".git/info/exclude"));
            }
            b.add(dir.join(".gitignore"));
            self.known.insert(dir.to_owned(), b.build().unwrap_or_else(|_| Gitignore::empty()));
        }
    }

    fn matches(&self, path: &Path, is_dir: bool) -> bool {
        for dir in path.ancestors().skip(1).take_while(|p| p.starts_with(&self.root)) {
            match self.known.get(dir).map(|g| g.matched(path, is_dir)) {
                Some(m) if m.is_ignore() => return true,
                Some(m) if m.is_whitelist() => return false,
                _ => {}
            }
        }
        self.global.matched(path, is_dir).is_ignore()
    }

    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        self.git && (self.matches(path, is_dir) || path.ancestors().skip(1).take_while(|p| p.starts_with(&self.root) && *p != self.root).any(|p| self.matches(p, true)))
    }

    /// Whether this folder, or one around it, is where tools put what they make.
    fn is_build(&self, path: &Path) -> bool {
        path.ancestors().take_while(|p| p.starts_with(&self.root) && *p != self.root)
            .any(|p| p.file_name().is_some_and(|n| BUILD.contains(&n.to_string_lossy().as_ref())) && (!self.git || self.is_ignored(p, true)))
    }
}
