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

/// Runs commands inside the sandbox. An error means the command did not run at all.
#[async_trait]
pub trait Shell: Send + Sync {
    /// Whether the command could run with these grants, without running it.
    fn check(&self, spec: &CommandSpec) -> anyhow::Result<()>;
    async fn run(&self, spec: &CommandSpec) -> anyhow::Result<Output>;
}
