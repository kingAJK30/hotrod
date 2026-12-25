//! Settings from `~/.config/hotrod/config.toml`. Every one is optional.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub model: ModelConfig,
    pub web: WebConfig,
    pub files: FilesConfig,
    /// More paths to hide from Hotrod, relative to the home folder or absolute.
    pub hidden: Vec<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    pub api: ApiKind,
    pub url: String,
    pub name: String,
    pub thinking: bool,
    /// Context size in tokens. Servers other than Ollama must be started with at least this much.
    pub context: usize,
    /// How long Ollama keeps the model in GPU memory after use.
    pub keep_loaded: String,
    /// The environment variable that holds the API key, for servers that need one.
    pub key_variable: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    /// The address of a search service to use instead of the usual ones, with `{query}` where the words go, or "off".
    /// It may be on this computer, unlike other addresses.
    pub search: Option<String>,
    /// The header that carries the search service's key, and the environment variable that holds it.
    pub key_header: Option<String>,
    pub key_variable: Option<String>,
    /// The environment variable that holds an Exa key. With one, Exa is asked first and has higher limits.
    pub exa_key_variable: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FilesConfig {
    /// Whether to keep an index of the text in documents. Without it, files are found by name only.
    pub contents: bool,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self { contents: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiKind {
    Ollama,
    OpenAi,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            api: ApiKind::Ollama,
            url: "http://127.0.0.1:11434".into(),
            name: "gemma4:12b".into(),
            thinking: true,
            context: 32 * 1024,
            keep_loaded: "10m".into(),
            key_variable: None,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_settings_keep_the_defaults_and_typos_are_errors() {
        let c: Config = toml::from_str("hidden = ['private']\n[model]\napi = 'openai'\nname = 'x'").unwrap();
        assert_eq!((c.model.api, c.model.name.as_str(), c.model.context), (ApiKind::OpenAi, "x", 32768));
        assert!(toml::from_str::<Config>("hiden = []").is_err());
    }
}
