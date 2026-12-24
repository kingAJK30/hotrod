//! What Hotrod needs from the computer beyond files and sandboxed commands.

use std::path::PathBuf;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::command::Output;

/// Something that can only be looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "probe", rename_all = "snake_case")]
pub enum Probe {
    /// Memory, processor and disk use, added up per application.
    Usage,
    /// One service, or everything that has failed.
    Services { name: Option<String> },
    Logs { contains: Option<String>, unit: Option<String>, since: Option<String>, problems_only: bool, previous_boot: bool },
    Audio,
    /// What is at a path: its kind, owner and the names inside, but no contents.
    Path { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: u32,
    pub name: String,
    pub default: bool,
    /// In percent.
    pub volume: u32,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioChange {
    Default,
    Volume(u32),
    Mute(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceVerb {
    Start,
    Stop,
    Restart,
}

impl ServiceVerb {
    pub fn name(self) -> &'static str {
        match self {
            ServiceVerb::Start => "start",
            ServiceVerb::Stop => "stop",
            ServiceVerb::Restart => "restart",
        }
    }
}

#[async_trait]
pub trait System: Send + Sync {
    /// The operating system and the time, for the model.
    async fn describe(&self) -> String;
    async fn look(&self, probe: &Probe) -> Result<String>;
    /// The audio outputs.
    async fn outputs(&self) -> Result<Vec<AudioDevice>>;
    /// Change the output with this exact name.
    async fn set_audio(&self, name: &str, change: &AudioChange) -> Result<()>;
    /// Control one of the user's own services.
    async fn service(&self, verb: ServiceVerb, unit: &str) -> Result<Output>;
    /// Run a command as root, after the system has asked for the password. `waiting` gets the process that needs it.
    async fn root(&self, command: &str, waiting: &(dyn Fn(u32) + Send + Sync)) -> Result<Output>;
    /// The address that searches for `query`.
    fn search_url(&self, query: &str) -> Result<String>;
    /// A public web page as text.
    async fn fetch(&self, url: &str) -> Result<String>;
}

/// Whether the user's own words name this device. The model must not get to decide that.
pub fn names_device(user_text: &str, device: &str) -> bool {
    const GENERIC: &[&str] = &["audio", "usb", "analog", "digital", "stereo", "output", "sound", "device", "controller", "high", "definition", "pro", "the", "and"];
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(|w| w.trim_end_matches('s').to_owned()).collect()
    };
    let said = words(user_text);
    words(device).iter().any(|w| !GENERIC.contains(&w.as_str()) && said.contains(w))
}

/// The host of a web address Hotrod may open, or why not.
pub fn web_host(url: &str) -> Result<String, String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).ok_or("the address must start with https:// or http://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.contains('@') || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err("that is not a plain web address".into());
    }
    Ok(host.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_users_words_name_a_device() {
        assert!(names_device("no sound from my headset", "Cloud Wireless Headset Analog Stereo"));
        assert!(names_device("use the speaker", "USB Audio Speakers"));
        assert!(!names_device("no sound from my headset", "USB Audio Speakers"));
        assert!(!names_device("fix my usb audio output", "USB Audio S/PDIF Output"));
    }

    #[test]
    fn web_addresses() {
        assert_eq!(web_host("https://Example.com/a?b").unwrap(), "example.com");
        for bad in ["file:///etc/passwd", "https://good.com@evil.com/", "https://", "example.com", "https://a.com/x y"] {
            assert!(web_host(bad).is_err(), "{bad}");
        }
    }
}
