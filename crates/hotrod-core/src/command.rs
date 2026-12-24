//! What a shell command is given, and what comes back.

use std::path::PathBuf;

use async_trait::async_trait;

/// A command and its grants. With no grants it can only read `folder` and the system's own programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub command: String,
    /// The only part of the home folder the command sees, besides `write`. `None` shows it none of the user's files.
    pub folder: Option<PathBuf>,
    pub write: Vec<PathBuf>,
    pub network: bool,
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
pub fn text_of(path: &std::path::Path) -> Option<String> {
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
    async fn run(&self, spec: &CommandSpec) -> anyhow::Result<Output>;
}
