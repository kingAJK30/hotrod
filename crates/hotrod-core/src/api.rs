//! What clients and the service say to each other, as JSON over HTTP on a Unix socket.
//!
//! | Request | |
//! |---|---|
//! | `GET /v1/status` | [`Status`] |
//! | `POST /v1/tasks` | [`NewTask`] to [`Started`] |
//! | `GET /v1/tasks/{id}/events` | [`crate::task::Event`]s as a live stream, from the beginning |
//! | `POST /v1/tasks/{id}/reply` | [`Answer`] to the open question; 409 if it is no longer open |
//! | `POST /v1/tasks/{id}/cancel` | |
//! | `GET /v1/chat?before=&limit=`, `DELETE /v1/chat` | [`crate::store::Turn`]s of the one chat, oldest first |
//! | `GET /v1/chat/search?q=` | turns with these words, best first |
//! | `GET /v1/subjects`, `POST /v1/subjects` | the chat's bookmarks; [`NewSubject`] starts one at a message, 409 if one starts there |
//! | `PUT /v1/subjects/{id}`, `DELETE /v1/subjects/{id}` | [`NewTitle`]; deleting also deletes what was said |
//! | `POST /v1/subjects/{id}/join` | remove only the bookmark, joining it with the subject before it |
//! | `GET /v1/actions?before=&limit=`, `DELETE /v1/actions` | the action log, oldest first |
//! | `GET /v1/actions/{id}` | one action's details and full output, as text |
//! | `POST /v1/undo` | [`UndoRequest`] to [`Undone`] |
//! | `GET /v1/memory`, `PUT /v1/memory/{id}`, `DELETE /v1/memory/{id}` | what Hotrod remembers; [`NewFact`] to change one |
//! | `GET /v1/activity`, `PUT /v1/activity`, `DELETE /v1/activity` | [`History`] of apps and projects; [`Recording`] to pause it |
//! | `GET /v1/setups`, `DELETE /v1/setups/{id}` | how projects are opened |
//! | `GET /v1/rules`, `DELETE /v1/rules/{id}` | standing rules |
//! | `GET /v1/settings`, `PUT /v1/settings` | [`Settings`]; [`NewSettings`] to change some, which restarts the service. 409 while a task is running |

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub model: String,
    /// False if the model runs on another machine, so that task text leaves this one.
    pub model_is_local: bool,
    /// Why the model cannot be used right now, if it cannot.
    pub model_problem: Option<String>,
    /// Why shell commands are off, if they are.
    pub sandbox_problem: Option<String>,
    /// Why files cannot be found by meaning, if they cannot.
    pub meaning_problem: Option<String>,
    /// The desktop whose windows Hotrod can see and place, if any.
    pub desktop: Option<String>,
    pub records_activity: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewTask {
    pub text: String,
    /// Go on with this subject. Otherwise Hotrod finds out itself whether the message starts a new one.
    #[serde(default)]
    pub subject: Option<i64>,
    /// Start a new subject in any case.
    #[serde(default)]
    pub new_subject: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Started {
    pub task: i64,
}

/// Everything from this task on, up to where the subject ends now, becomes a subject of its own.
#[derive(Debug, Serialize, Deserialize)]
pub struct NewSubject {
    pub task: i64,
    /// Taken from the message if not given.
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewTitle {
    pub title: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Answer {
    pub question: u64,
    #[serde(default)]
    pub text: String,
    /// A button. It counts as exactly this, where words are interpreted.
    #[serde(default)]
    pub choice: Option<crate::task::Choice>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NewFact {
    pub fact: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct History {
    pub recording: bool,
    pub activity: Vec<crate::store::Activity>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Recording {
    pub recording: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UndoRequest {
    /// The latest change if not given.
    pub action: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Undone {
    pub action: i64,
    pub summary: String,
}

/// What clients can change of the settings file. The rest is only in the file.
#[derive(Debug, Serialize, Deserialize)]
pub struct Settings {
    pub model: String,
    /// The ones on the model server. Empty if it cannot be reached.
    pub models: Vec<String>,
    /// Whether the text in documents is indexed.
    pub contents: bool,
    /// Whether Hotrod may search its list of websites.
    pub search: bool,
    /// More places Hotrod may not see, relative to the home folder or absolute.
    pub hidden: Vec<String>,
    /// Where they are kept.
    pub file: String,
    /// Why they cannot be changed here, if so.
    pub fixed: Option<String>,
}

/// What is left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NewSettings {
    pub model: Option<String>,
    pub contents: Option<bool>,
    pub search: Option<bool>,
    pub hidden: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Problem {
    pub error: String,
}

pub fn socket_path() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("HOTROD_SOCKET") {
        return Ok(p.into());
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(dir).join("hotrod/api.sock"))
}
