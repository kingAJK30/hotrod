//! The things Hotrod can do within a task. Each is judged, approved, logged and undone on its own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command::CommandSpec;
use crate::hidden::show;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// A sandboxed command. Without `write` or `network` it can only read.
    Command { command: String, folder: Option<PathBuf>, write: Vec<PathBuf>, network: bool, reason: String },
    Read { paths: Vec<PathBuf> },
    /// Create a file, or replace its whole content.
    Write { path: PathBuf, content: String },
    /// Replace text that occurs exactly once.
    Edit { path: PathBuf, old_text: String, new_text: String },
    Move { from: PathBuf, to: PathBuf },
    Delete { path: PathBuf },
}

impl Action {
    pub fn command_spec(&self) -> Option<CommandSpec> {
        match self {
            Action::Command { command, folder, write, network, .. } => {
                Some(CommandSpec { command: command.clone(), folder: folder.clone(), write: write.clone(), network: *network })
            }
            _ => None,
        }
    }

    /// Identifies the exact same action again. The model's stated reason is not part of it.
    pub fn fingerprint(&self) -> String {
        let mut same = self.clone();
        if let Action::Command { reason, .. } = &mut same {
            reason.clear();
        }
        crate::files::hash(serde_json::to_string(&same).expect("actions are plain data").as_bytes())
    }

    /// One line for people, written by Hotrod rather than the model.
    pub fn summary(&self, home: &Path) -> String {
        let s = |p: &PathBuf| show(home, p);
        match self {
            Action::Command { command, folder, write, network, .. } => {
                let mut grants = Vec::new();
                if !write.is_empty() {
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
            Action::Read { paths } => format!("Read {}", paths.iter().map(s).collect::<Vec<_>>().join(", ")),
            Action::Write { path, .. } => format!("Write {}", s(path)),
            Action::Edit { path, .. } => format!("Edit {}", s(path)),
            Action::Move { from, to } => format!("Move {} to {}", s(from), s(to)),
            Action::Delete { path } => format!("Delete {}", s(path)),
        }
    }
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
