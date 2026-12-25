//! What Hotrod needs from the computer beyond files and sandboxed commands.

use std::path::{Path, PathBuf};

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
    /// A manual page on this computer, or the part of it that is about something.
    Manual { page: String, about: String },
    /// The user's files by name and by the text in documents. Without words, the latest ones.
    /// How long the last start of the computer took, and what it waited for.
    Boot,
    /// The open windows, where the desktop allows seeing them.
    Windows,
    /// Which apps and projects the user was in lately.
    Activity { days: u32 },
    /// What was said earlier in the chat.
    Chat { words: Vec<String> },
    /// `about` describes them, to search by meaning.
    Files { words: Vec<String>, about: String, folder: Option<PathBuf>, days: Option<u64> },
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: i64,
    pub app: String,
    pub title: String,
    pub workspace: String,
    pub focused: bool,
    pub pid: u32,
}

/// An app to open, with what and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub app: String,
    pub open: Option<PathBuf>,
    /// Without one, the app opens where the user is, or for a project on a free workspace.
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub remote: String,
    pub url: String,
    pub branch: String,
    pub head: String,
    /// The new commits, one per line.
    pub overview: String,
}

/// What [`System::root`] answers when nothing was run, because the prompt was closed, left alone or got a wrong password.
pub const NO_PASSWORD: &str = "The password was not given, so nothing was run.";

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
    /// Close a program by the name `Probe::Usage` gives it, and report whether it really ended.
    async fn close(&self, app: &str, force: bool) -> Result<Output>;
    /// Run a command as root, after the system has asked for the password. `waiting` gets the process that needs it.
    async fn root(&self, command: &str, waiting: &(dyn Fn(u32) + Send + Sync)) -> Result<Output>;
    /// What pushing the current branch of a git project would send, and where to.
    async fn push_plan(&self, project: &Path) -> Result<PushPlan>;
    /// Push exactly the commit in the plan, never by force.
    async fn push(&self, project: &Path, plan: &PushPlan) -> Result<Output>;
    /// The proper name of an installed app, or an error that lists what is close.
    fn app_name(&self, asked: &str) -> Result<String>;
    /// Open an app and say what came of it.
    async fn open_app(&self, place: &Place) -> Result<String>;
    /// The open windows, or `None` if this desktop does not let Hotrod see them.
    async fn windows(&self) -> Result<Option<Vec<Window>>>;
    async fn move_window(&self, window: i64, workspace: &str) -> Result<()>;
    async fn focus_window(&self, window: i64) -> Result<()>;
    async fn show_workspace(&self, workspace: &str) -> Result<()>;
    /// A workspace with nothing on it, if the desktop has workspaces Hotrod can see.
    async fn free_workspace(&self) -> Result<Option<String>>;
    /// What a project probably needs. `used` are the apps it was worked on with lately, most used first.
    fn guess_setup(&self, project: &Path, used: &[String]) -> Vec<Place>;
    /// The websites Hotrod can search, with what each is good for. Empty if that is turned off.
    fn sites(&self) -> Vec<(&'static str, &'static str)>;
    /// Whether an address is on one of those sites.
    fn is_listed(&self, url: &str) -> bool;
    async fn search(&self, query: &str, sites: &[String]) -> Result<String>;
    /// Open a page in the user's own browser. Hotrod does not see it.
    async fn show_page(&self, url: &str) -> Result<()>;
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

/// Whether the user's request plainly orders this very thing, so that asking again would only annoy.
///
/// It must read as a verb, at most a few filler words, and the full name: "please stop firefox". Questions, doubts and
/// anything more elaborate are not orders. The model has no say in it.
pub fn ordered(request: &str, verbs: &[&str], name: &str) -> bool {
    const DOUBT: &[&str] = &[
        "don", "dont", "not", "never", "no", "if", "unless", "when", "whenever", "after", "before", "until", "once", "should", "how", "why", "what",
        "whether", "except", "but", "instead", "without", "later", "tomorrow", "maybe", "does", "did", "doesn", "didn", "won", "t", "cannot", "isn",
    ];
    const FILLER: &[&str] = &["the", "my", "all", "of", "that", "this", "app", "application", "program", "browser", "service", "folder", "directory", "file", "project", "down", "up", "whole", "entire"];
    const AFTER: &[&str] = &[
        "app", "application", "program", "browser", "process", "processes", "service", "folder", "directory", "file", "project", "please", "you", "now", "for", "and",
        "completely", "again", "that", "i", "we", "thanks", "thank", "too", "right",
    ];
    let lower = request.to_lowercase();
    let words = |t: &str| -> Vec<String> { t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect() };
    let polite = ["can you", "could you", "would you", "will you"].iter().any(|p| lower.trim_start().starts_with(p));
    let said = words(&lower);
    let name = words(&name.to_lowercase());
    if name.is_empty() || (lower.contains('?') && !polite) || said.iter().any(|w| DOUBT.contains(&w.as_str())) {
        return false;
    }
    let is_verb = |w: &str| verbs.iter().any(|v| w == *v || w.strip_suffix('s') == Some(v));
    (0..said.len()).filter(|i| is_verb(&said[*i])).any(|i| {
        let start = i + 1 + said[i + 1..].iter().take_while(|w| FILLER.contains(&w.as_str()) && **w != name[0]).count();
        said[start..].starts_with(&name) && said.get(start + name.len()).is_none_or(|w| AFTER.contains(&w.as_str()))
    })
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
    fn only_a_plain_order_counts() {
        const CLOSE: &[&str] = &["stop", "close", "quit"];
        for r in ["Please stop firefox", "can you close Firefox?", "close the firefox browser please", "stops all firefox processes"] {
            assert!(ordered(r, CLOSE, "firefox"), "{r}");
        }
        for r in [
            "why does firefox close by itself", "don't close firefox", "should I stop firefox?", "close the tab in firefox", "close firefox tabs",
            "stop it", "firefox is slow", "close firefox if it is idle", "stop gimp from opening firefox", "close everything but firefox",
        ] {
            assert!(!ordered(r, CLOSE, "firefox"), "{r}");
        }
        assert!(ordered("Thanks, now please deletes the demoapp directory you made", &["delete"], "demoapp"));
        assert!(ordered("delete main.c", &["delete"], "main.c"));
        assert!(!ordered("delete demoapp/main.c", &["delete"], "demoapp"));
        assert!(!ordered("delete main", &["delete"], "main.c"));
    }

    #[test]
    fn web_addresses() {
        assert_eq!(web_host("https://Example.com/a?b").unwrap(), "example.com");
        for bad in ["file:///etc/passwd", "https://good.com@evil.com/", "https://", "example.com", "https://a.com/x y"] {
            assert!(web_host(bad).is_err(), "{bad}");
        }
    }
}
