//! The programs a project says it needs, from its Nix development shell.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio::process::Command;

pub type Variables = Vec<(String, String)>;

/// Remembers each project's variables until its Nix files change.
#[derive(Default)]
pub struct Tools(tokio::sync::Mutex<HashMap<PathBuf, (String, Variables)>>);

impl Tools {
    /// The variables of the project's development shell, or none if it has no such thing.
    pub async fn of(&self, project: &Path) -> Result<Variables> {
        let files = ["flake.nix", "flake.lock", "shell.nix", "default.nix"].map(|f| std::fs::read(project.join(f)).unwrap_or_default());
        let flake = !files[0].is_empty();
        if !flake && files[2].is_empty() {
            return Ok(vec![]);
        }
        let state = hotrod_core::files::hash(&files.join(&0));
        let mut known = self.0.lock().await;
        if let Some((s, variables)) = known.get(project)
            && *s == state
        {
            return Ok(variables.clone());
        }
        let variables = load(project, flake).await?;
        known.insert(project.to_owned(), (state, variables.clone()));
        Ok(variables)
    }
}

async fn load(project: &Path, flake: bool) -> Result<Variables> {
    let mut c = Command::new("nix");
    c.args(["--extra-experimental-features", "nix-command flakes", "--no-accept-flake-config", "print-dev-env", "--json", "--no-write-lock-file"]);
    if !flake {
        c.args(["--file", "shell.nix"]);
    }
    c.current_dir(project).env("PATH", crate::sandbox::search_path()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(900), c.output()).await.context("the project's Nix shell took more than 15 minutes to prepare")?.context("nix is not installed")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = text.lines().rev().take(6).collect();
        bail!("the project's Nix shell could not be prepared: {}", tail.into_iter().rev().collect::<Vec<_>>().join(" "));
    }
    read(&serde_json::from_slice(&out.stdout)?)
}

fn read(shell: &Value) -> Result<Variables> {
    // These describe the build that produced the shell, or belong to the sandbox.
    const OURS: &[&str] = &["HOME", "USER", "LOGNAME", "SHELL", "TERM", "PWD", "OLDPWD", "SHLVL", "TMP", "TMPDIR", "TEMP", "TEMPDIR", "NIX_BUILD_TOP", "NIX_ENFORCE_PURITY", "NIX_LOG_FD", "LD_PRELOAD", "SSH_AUTH_SOCK"];
    let all = shell["variables"].as_object().context("nix answered in an unknown form")?;
    Ok(all.iter().filter(|(name, v)| v["type"] == "exported" && !OURS.contains(&name.as_str()))
        .filter_map(|(name, v)| Some((name.clone(), v["value"].as_str()?.to_owned()))).filter(|(_, v)| v.len() < 100_000).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_the_shell_exports() {
        let shell = serde_json::json!({ "variables": {
            "PATH": { "type": "exported", "value": "/nix/store/x/bin" }, "HOME": { "type": "exported", "value": "/homeless" },
            "local": { "type": "var", "value": "1" }, "list": { "type": "array", "value": ["a"] },
        } });
        assert_eq!(read(&shell).unwrap(), [("PATH".to_owned(), "/nix/store/x/bin".to_owned())]);
    }
}
