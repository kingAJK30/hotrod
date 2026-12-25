//! Reading and changing the settings file for clients, so that nobody has to edit it by hand.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use hotrod_core::api::{NewSettings, Settings};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::config::Config;

pub struct SettingsFile {
    home: PathBuf,
    own: PathBuf,
    /// Counts only for someone without their own.
    system: PathBuf,
}

impl SettingsFile {
    pub fn new(home: PathBuf, own: PathBuf, system: PathBuf) -> Self {
        Self { home, own, system }
    }

    fn path(&self) -> &Path {
        if self.own.exists() || !self.system.exists() { &self.own } else { &self.system }
    }

    pub fn load(&self) -> Result<Config> {
        Config::load(self.path())
    }

    /// Why the settings cannot be changed here. A file of one's own would silently replace all of the system's.
    fn fixed(&self) -> Option<String> {
        let path = self.path();
        let read_only = path == self.system || fs::metadata(path).is_ok_and(|m| m.permissions().readonly());
        read_only.then(|| format!("They come from {}, which is part of your system configuration. Change them there.", path.display()))
    }

    /// `models` are the ones to choose from.
    pub fn show(&self, models: Vec<String>) -> Result<Settings> {
        let c = self.load()?;
        Ok(Settings {
            model: c.model.name,
            models,
            contents: c.files.contents,
            search: c.web.search,
            hidden: c.hidden.iter().map(|p| p.display().to_string()).collect(),
            file: self.path().display().to_string(),
            fixed: self.fixed(),
        })
    }

    /// Change what is given and leave the rest of the file as it is, comments included.
    pub fn change(&self, new: &NewSettings) -> Result<()> {
        if let Some(why) = self.fixed() {
            bail!("the settings cannot be changed here. {why}");
        }
        let before = self.load()?;
        let text = if self.own.exists() { fs::read_to_string(&self.own)? } else { String::new() };
        let mut doc: DocumentMut = text.parse()?;
        if let Some(name) = &new.model {
            if name.trim().is_empty() {
                bail!("the model has no name");
            }
            set(&mut doc, "model", "name", name.trim().into())?;
        }
        if let Some(on) = new.contents {
            set(&mut doc, "files", "contents", on.into())?;
        }
        if let Some(on) = new.search {
            set(&mut doc, "web", "search", on.into())?;
        }
        if let Some(places) = &new.hidden {
            let mut all = Array::new();
            for p in places {
                all.push(if before.hidden.iter().any(|h| h.as_path() == Path::new(p)) { p.clone() } else { self.place(p)? });
            }
            doc["hidden"] = value(all);
        }
        let text = doc.to_string();
        toml::from_str::<Config>(&text).context("the settings would not work")?;

        // It may be a link into a folder of dotfiles, which stays one.
        let target = self.own.canonicalize().unwrap_or_else(|_| self.own.clone());
        let folder = target.parent().context("the settings have no folder")?;
        fs::create_dir_all(folder)?;
        // All of it or nothing, also when the power goes out.
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        if let Ok(m) = fs::metadata(&target) {
            fs::set_permissions(file.path(), m.permissions())?;
        }
        file.as_file().sync_all()?;
        file.persist(&target).with_context(|| format!("cannot write {}", target.display()))?;
        Ok(())
    }

    /// A place to hide, as it is written to the file. A typo would hide nothing without anyone noticing.
    fn place(&self, text: &str) -> Result<String> {
        let text = text.trim();
        let short = if text == "~" { "" } else { text.strip_prefix("~/").unwrap_or(text) };
        let path = self.home.join(short);
        if path.components().any(|c| c == Component::ParentDir) || self.home.starts_with(&path) {
            bail!("{text:?} cannot be hidden. Name a file or folder inside your home folder, or a full path");
        }
        if !path.exists() {
            bail!("there is nothing at {}", path.display());
        }
        Ok(path.strip_prefix(&self.home).unwrap_or(&path).to_str().context("the path is not text")?.trim_end_matches('/').to_owned())
    }
}

fn set(doc: &mut DocumentMut, table: &str, key: &str, new: toml_edit::Value) -> Result<()> {
    let table = doc.entry(table).or_insert(Item::Table(Table::new())).as_table_like_mut().with_context(|| format!("`{table}` in the settings is not a table"))?;
    match table.get_mut(key).and_then(Item::as_value_mut) {
        // Keeps a comment behind it.
        Some(old) => {
            let around = old.decor().clone();
            *old = new;
            *old.decor_mut() = around;
        }
        None => drop(table.insert(key, value(new))),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, SettingsFile) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap().join("home");
        fs::create_dir_all(home.join("Documents/private")).unwrap();
        let s = SettingsFile::new(home.clone(), home.join(".config/hotrod/config.toml"), tmp.path().join("etc.toml"));
        (tmp, s)
    }

    #[test]
    fn changes_only_what_was_asked_for() {
        let (_tmp, s) = setup();
        s.change(&NewSettings { search: Some(false), ..Default::default() }).unwrap();
        assert!(!s.load().unwrap().web.search && s.load().unwrap().files.contents);
        fs::write(&s.own, "# mine\n[model]\nname = \"a\" # the small one\ncontext = 9000\n").unwrap();
        s.change(&NewSettings { model: Some("b".into()), hidden: Some(vec!["~/Documents/private/".into()]), ..Default::default() }).unwrap();
        let text = fs::read_to_string(&s.own).unwrap();
        assert!(text.contains("# mine") && text.contains("name = \"b\" # the small one") && text.contains("context = 9000"), "{text}");
        let shown = s.show(vec![]).unwrap();
        assert_eq!((shown.model.as_str(), &shown.hidden[..], shown.fixed), ("b", &["Documents/private".to_owned()][..], None));
    }

    #[test]
    fn refuses_places_that_hide_everything_or_nothing() {
        let (_tmp, s) = setup();
        for p in ["", " ", "~", "~/", "/", ".", "..", "Documents/..", "Documents/privat", &s.home.display().to_string()] {
            assert!(s.change(&NewSettings { hidden: Some(vec![p.into()]), ..Default::default() }).is_err(), "{p:?}");
        }
        assert!(!s.own.exists());
        // One that is gone by now can stay in the list.
        s.change(&NewSettings { hidden: Some(vec!["Documents/private".into()]), ..Default::default() }).unwrap();
        fs::remove_dir(s.home.join("Documents/private")).unwrap();
        s.change(&NewSettings { hidden: Some(vec!["Documents/private".into()]), ..Default::default() }).unwrap();
    }

    #[test]
    fn leaves_the_settings_of_the_system_alone() {
        let (_tmp, s) = setup();
        fs::write(&s.system, "[web]\nsearch = false\n").unwrap();
        assert!(s.show(vec![]).unwrap().fixed.is_some());
        assert!(s.change(&NewSettings { search: Some(true), ..Default::default() }).is_err() && !s.own.exists());

        // As Home Manager does it.
        let store = s.home.join("store.toml");
        fs::write(&store, "").unwrap();
        fs::set_permissions(&store, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
        fs::create_dir_all(s.own.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&store, &s.own).unwrap();
        assert!(s.change(&NewSettings { search: Some(true), ..Default::default() }).is_err());

        // A link to a file of one's own stays a link.
        fs::set_permissions(&store, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        s.change(&NewSettings { search: Some(false), ..Default::default() }).unwrap();
        assert!(s.own.is_symlink() && fs::read_to_string(&store).unwrap().contains("search = false"));
    }
}
