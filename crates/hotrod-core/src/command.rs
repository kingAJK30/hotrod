//! What a shell command is given, and what comes back.

use std::path::{Path, PathBuf};

use anyhow::bail;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// A command and its grants. With no grants it can only read `folder` and the system's own programs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandSpec {
    pub command: String,
    /// The only part of the home folder the command sees, besides `write`. `None` shows it none of the user's files.
    pub folder: Option<PathBuf>,
    pub write: Vec<PathBuf>,
    pub network: bool,
    /// The project whose development tools and caches it gets. Only for projects the user let run their own commands.
    pub project: Option<PathBuf>,
}

/// What a command left at a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    File { data: Vec<u8>, executable: bool },
    /// A new, empty folder.
    Folder,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub after: After,
}

/// What a command wanted to change in the user's files. None of it has happened yet.
#[derive(Debug, Clone, Default)]
pub struct Held {
    pub changes: Vec<FileChange>,
    /// Changes that cannot be offered, with the reason.
    pub left_out: Vec<(PathBuf, String)>,
}

/// One commit to be made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub message: String,
    pub files: Vec<PathBuf>,
}

/// The commit a branch was at before and after new ones were made. `before` is `None` for the first commit ever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    pub before: Option<String>,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub text: String,
    /// `None` when it was stopped rather than exiting.
    pub code: Option<i32>,
    pub timed_out: bool,
}

/// The command that prints the text of a document that is not plain text, if this is one. It is meant for the sandbox,
/// since such files may come from anywhere.
pub fn text_of(path: &Path) -> Option<String> {
    let quoted = format!("'{}'", path.to_str()?.replace('\'', r"'\''"));
    // Tags become spaces, and ends of paragraphs become new lines.
    let xml = |part: &str| format!(r"set -o pipefail; unzip -p {quoted} {part} | sed -e 's/<\/[a-z]*:p>/\n/g' -e 's/<[^>]*>/ /g'");
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "pdf" => Some(format!("pdftotext -l 40 -- {quoted} -")),
        "docx" => Some(xml("word/document.xml")),
        "odt" | "ods" | "odp" => Some(xml("content.xml")),
        _ => None,
    }
}

/// Runs commands inside the sandbox. An error means the command did not run at all.
#[async_trait]
pub trait Shell: Send + Sync {
    /// Whether the command could run with these grants, without running it.
    fn check(&self, spec: &CommandSpec) -> anyhow::Result<()>;
    /// Run a command that only reads or uses the network.
    async fn run(&self, spec: &CommandSpec) -> anyhow::Result<Output>;
    /// Run a command that may change the folders in `write`. Build output is kept. Everything else is held back.
    async fn run_held(&self, _: &CommandSpec) -> anyhow::Result<(Output, Held)> {
        bail!("commands cannot change files here")
    }
    /// The files in a git project that are not committed as they are now, with git's letters for what happened to them.
    async fn uncommitted(&self, _: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
        bail!("git cannot be used here")
    }
    /// Make commits of whole files. The output says what git and the project's hooks said.
    async fn commit(&self, _: &Path, _: &[Draft]) -> anyhow::Result<(Output, Option<Committed>)> {
        bail!("git cannot be used here")
    }
    /// Take back commits, leaving the files as they are.
    async fn uncommit(&self, _: &Path, _: &Committed) -> anyhow::Result<()> {
        bail!("git cannot be used here")
    }
}
