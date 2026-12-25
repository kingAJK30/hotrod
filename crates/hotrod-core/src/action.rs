//! The things Hotrod can do within a task. Each is judged, approved, logged and undone on its own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::{CommandSpec, Draft, FileChange};
use crate::hidden::show;
use crate::system::{AudioChange, Place, Probe, ServiceVerb, web_host};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// A sandboxed command. Without `write` or `network` it can only read.
    Command { command: String, folder: Option<PathBuf>, write: Vec<PathBuf>, network: bool, project: Option<PathBuf>, reason: String },
    /// Make the changes a command wanted to make to the user's files.
    Apply { command: String, changes: Vec<FileChange> },
    /// `state` sums up the files as they were when the commits were drafted.
    Commit { project: PathBuf, commits: Vec<Draft>, overview: String, state: String },
    /// `head` is the commit that is sent, and `overview` lists what is new in it.
    Push { project: PathBuf, remote: String, url: String, branch: String, head: String, overview: String },
    Read { paths: Vec<PathBuf> },
    /// Create a file, or replace its whole content.
    Write { path: PathBuf, content: String },
    /// Replace text that occurs exactly once.
    Edit { path: PathBuf, old_text: String, new_text: String },
    Move { from: PathBuf, to: PathBuf },
    /// A file, or a folder with everything in it.
    Delete { path: PathBuf },
    MakeFolder { path: PathBuf },
    Look { probe: Probe },
    /// `named` says whether the user's own words fit the device.
    Audio { device: String, change: AudioChange, named: bool },
    Service { verb: ServiceVerb, unit: String },
    OpenApp { place: Place },
    /// Bring a window forward, or move it from one workspace to another.
    MoveWindow { window: i64, app: String, from: String, to: Option<String> },
    /// `overview` says what opens where, and where the choice comes from.
    OpenProject { project: PathBuf, places: Vec<Place>, overview: String },
    /// Close a running program.
    Close { app: String, force: bool },
    /// Runs outside the sandbox, after the system's password prompt.
    Root { command: String, reason: String },
    /// Open a page. `listed` says whether it is on one of the sites Hotrod can search.
    Web { url: String, listed: bool },
    SearchSites { query: String, sites: Vec<String> },
    /// Open a page in the user's browser.
    ShowPage { url: String },
    Remember { fact: String },
    Forget { id: i64, fact: String },
}

impl Action {
    pub fn command_spec(&self) -> Option<CommandSpec> {
        match self {
            Action::Command { command, folder, write, network, project, .. } => {
                Some(CommandSpec { command: command.clone(), folder: folder.clone(), write: write.clone(), network: *network, project: project.clone() })
            }
            _ => None,
        }
    }

    /// What an approval for longer than once covers: the exact same action, or for the web, the same site.
    pub fn fingerprint(&self) -> String {
        match self {
            // One yes covers the whole list.
            Action::SearchSites { .. } | Action::Web { listed: true, .. } => return "listed sites".into(),
            Action::Web { url, .. } => return format!("web {}", web_host(url).unwrap_or_default()),
            Action::ShowPage { url } => return format!("browser {}", web_host(url).unwrap_or_default()),
            _ => {}
        }
        let mut same = self.clone();
        if let Action::Command { reason: extra, .. } | Action::OpenProject { overview: extra, .. } = &mut same {
            extra.clear();
        }
        crate::files::hash(serde_json::to_string(&same).expect("actions are plain data").as_bytes())
    }

    /// What a standing rule for this action allows, in words.
    pub fn rule(&self, home: &Path) -> String {
        match self {
            Action::SearchSites { .. } | Action::Web { listed: true, .. } => "searching and reading any site on Hotrod's list, with words that may come from your files".into(),
            Action::ShowPage { url } => format!("opening pages of {} in your browser", web_host(url).unwrap_or_default()),
            Action::Web { url, .. } => format!("opening anything on {}, including addresses that carry text from your files", web_host(url).unwrap_or_default()),
            _ => format!("exactly this: {}", self.summary(home)),
        }
    }

    /// One line for people, written by Hotrod rather than the model.
    pub fn summary(&self, home: &Path) -> String {
        let s = |p: &PathBuf| show(home, p);
        match self {
            Action::Command { command, folder, write, network, project, .. } => {
                let mut grants = Vec::new();
                if let ([one], Some(p)) = (&write[..], project)
                    && one == p
                {
                    grants.push("keeping what it builds there".to_owned());
                } else if !write.is_empty() {
                    grants.push(format!("changing files in {}", write.iter().map(s).collect::<Vec<_>>().join(", ")));
                }
                if *network {
                    grants.push(match folder {
                        Some(f) => format!("using the network, able to send out anything it reads in {}", s(f)),
                        None => "using the network, without seeing any of your files".into(),
                    });
                }
                let with = if grants.is_empty() { String::new() } else { format!(", {}", grants.join(" and ")) };
                let place = folder.as_ref().map_or(String::new(), |f| format!(" in {}", s(f)));
                format!("Run `{}`{place}{with}", command.trim())
            }
            Action::Apply { command, changes } => match &changes[..] {
                [one] => format!("Change {}, as `{}` wants", s(&one.path), command.trim()),
                _ => format!("Change {} files, as `{}` wants", changes.len(), command.trim()),
            },
            Action::Commit { project, commits, .. } => format!("Make {} in {}", if commits.len() == 1 { "1 commit".into() } else { format!("{} commits", commits.len()) }, s(project)),
            Action::Push { project, remote, url, branch, .. } => format!("Push {branch} of {} to {remote} ({url})", s(project)),
            Action::Read { paths } => format!("Read {}", paths.iter().map(s).collect::<Vec<_>>().join(", ")),
            Action::Write { path, .. } => format!("Write {}", s(path)),
            Action::Edit { path, .. } => format!("Edit {}", s(path)),
            Action::Move { from, to } => format!("Move {} to {}", s(from), s(to)),
            Action::Delete { path } => format!("Delete {}", s(path)),
            Action::MakeFolder { path } => format!("Create the folder {}", s(path)),
            Action::OpenApp { place } => format!("Open {}", described(place, home)),
            Action::MoveWindow { app, to: None, .. } => format!("Bring {app} forward"),
            Action::MoveWindow { app, from, to: Some(to), .. } => format!("Move {app} from workspace {from} to {to}"),
            Action::OpenProject { project, places, .. } => format!("Open the project {} with {}", s(project), places.iter().map(|p| p.app.as_str()).collect::<Vec<_>>().join(", ")),
            Action::Close { app, force: false } => format!("Close {app}"),
            Action::Close { app, force: true } => format!("Force {app} to stop, losing anything unsaved"),
            Action::Look { probe } => match probe {
                Probe::Boot => "Check how long starting up took".into(),
                Probe::Windows => "Look at the open windows".into(),
                Probe::Chat { words } => format!("Search this chat for {}", words.join(", ")),
                Probe::Activity { days } => format!("Look at which apps and projects you used in the last {days} days"),
                Probe::Manual { page, about } if about.is_empty() => format!("Read the manual page {page}"),
                Probe::Manual { page, about } => format!("Look up {about} in the manual page {page}"),
                Probe::Files { words, about, folder, .. } => {
                    let place = folder.as_ref().map_or(String::new(), |f| format!(" in {}", s(f)));
                    if words.is_empty() && !about.is_empty() {
                        return format!("Look for files about {about}{place}");
                    }
                    if words.is_empty() { format!("Look for recent files{place}") } else { format!("Look for files about {}{place}", words.join(", ")) }
                }
                Probe::Usage => "Check memory, processor and disk use".into(),
                Probe::Services { name: None } => "Check for failed services".into(),
                Probe::Services { name: Some(n) } => format!("Check the service {n}"),
                Probe::Logs { contains, unit, .. } => {
                    let about: Vec<&str> = [unit, contains].into_iter().flatten().map(String::as_str).collect();
                    if about.is_empty() { "Read the system logs".into() } else { format!("Read the system logs about {}", about.join(", ")) }
                }
                Probe::Audio => "Check the sound devices".into(),
                Probe::Path { path } => format!("Check what is at {}", s(path)),
            },
            Action::Audio { device, change, .. } => match change {
                AudioChange::Default => format!("Play sound through {device}"),
                AudioChange::Volume(v) => format!("Set the volume of {device} to {v}%"),
                AudioChange::Mute(true) => format!("Mute {device}"),
                AudioChange::Mute(false) => format!("Unmute {device}"),
            },
            Action::Service { verb, unit } => format!("{}{} your service {unit}", verb.name()[..1].to_uppercase(), &verb.name()[1..]),
            Action::Root { command, .. } => format!("Run `{}` as root, outside the sandbox", command.trim()),
            Action::SearchSites { query, sites } if query.trim().is_empty() => format!("Get the latest from {}", sites.join(", ")),
            Action::SearchSites { query, sites } => format!("Search {} for \"{query}\"", sites.join(", ")),
            Action::ShowPage { url } => format!("Show {url} in your browser"),
            Action::Web { url, .. } => format!("Open {url}"),
            Action::Remember { fact } => format!("Remember: {fact}"),
            Action::Forget { fact, .. } => format!("Forget: {fact}"),
        }
    }
}

/// An app to open, in words.
pub fn described(place: &Place, home: &Path) -> String {
    let open = place.open.as_ref().map_or(String::new(), |p| format!(" in {}", show(home, p)));
    let on = place.workspace.as_ref().map_or(String::new(), |w| format!(" on workspace {w}"));
    format!("{}{open}{on}", place.app)
}

/// What an action could cost if it is wrong, mildest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    ReadOnly,
    Reversible,
    CodeEdit,
    SendsOut,
    Irreversible,
    Destructive,
}

impl Risk {
    pub fn label(self) -> &'static str {
        match self {
            Risk::ReadOnly => "read-only",
            Risk::Reversible => "can be undone",
            Risk::CodeEdit => "changes code or config",
            Risk::SendsOut => "uses the network",
            Risk::Irreversible => "cannot be undone",
            Risk::Destructive => "destructive",
        }
    }
}

/// How far an approval reaches, narrowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Once,
    Task,
    Always,
}
