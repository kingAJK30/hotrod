//! The HTTP API. See [`hotrod_core::api`] for the requests.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use hotrod_core::agent::Agent;
use hotrod_core::api::{Answer, History, NewFact, NewSettings, NewSubject, NewTask, NewTitle, Problem, Recording, Settings, Started, Status, UndoRequest, Undone};
use hotrod_core::store::{Belongs, LoggedAction, Memory, Rule, Setup, Subject, Turn};
use hotrod_core::task::{Said, Task};

use crate::meaning::Meaning;
use crate::model::Server;
use crate::settings::SettingsFile;

pub struct Service {
    pub agent: Agent,
    pub server: Option<Arc<Server>>,
    pub model_name: String,
    pub sandbox_problem: Option<String>,
    pub meaning: Option<Arc<dyn Meaning>>,
    pub settings: Option<SettingsFile>,
    /// Rung when the service should start again, to work with new settings.
    pub restart: tokio::sync::Notify,
    tasks: Mutex<BTreeMap<i64, Arc<Task>>>,
}

/// Finished tasks whose events can still be read.
const KEEP_TASKS: usize = 50;

type S = State<Arc<Service>>;

struct Error(StatusCode, String);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(Problem { error: self.1 })).into_response()
    }
}

impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

fn missing(what: &str) -> Error {
    Error(StatusCode::NOT_FOUND, format!("there is no such {what}"))
}

impl Service {
    pub fn new(agent: Agent, server: Option<Arc<Server>>, model_name: String, sandbox_problem: Option<String>, meaning: Option<Arc<dyn Meaning>>) -> Self {
        Self { agent, server, model_name, sandbox_problem, meaning, settings: None, restart: Default::default(), tasks: Mutex::default() }
    }

    fn task(&self, id: i64) -> Result<Arc<Task>, Error> {
        self.tasks.lock().unwrap().get(&id).cloned().ok_or_else(|| missing("task"))
    }

    pub fn cancel_all(&self) {
        self.tasks.lock().unwrap().values().for_each(|t| t.cancel.cancel());
    }
}

pub fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/tasks", post(start))
        .route("/v1/tasks/{id}/events", get(events))
        .route("/v1/tasks/{id}/reply", post(reply))
        .route("/v1/tasks/{id}/cancel", post(cancel))
        .route("/v1/chat", get(chat).delete(clear_chat))
        .route("/v1/chat/search", get(search_chat))
        .route("/v1/subjects", get(subjects).post(add_subject))
        .route("/v1/subjects/{id}", put(rename_subject).delete(delete_subject))
        .route("/v1/subjects/{id}/join", post(join_subject))
        .route("/v1/actions", get(actions).delete(clear))
        .route("/v1/actions/{id}", get(output))
        .route("/v1/undo", post(undo))
        .route("/v1/memory", get(memories))
        .route("/v1/memory/{id}", put(edit_memory).delete(forget))
        .route("/v1/activity", get(activity).put(record_activity).delete(clear_activity))
        .route("/v1/setups", get(setups))
        .route("/v1/setups/{id}", delete(remove_setup))
        .route("/v1/rules", get(rules))
        .route("/v1/rules/{id}", delete(remove_rule))
        .route("/v1/settings", get(settings).put(change_settings))
        .with_state(service)
}

async fn status(State(s): S) -> Json<Status> {
    let model_problem = match &s.server {
        Some(m) => m.check().await.err().map(|e| format!("{e:#}")),
        None => None,
    };
    Json(Status {
        version: env!("CARGO_PKG_VERSION").into(),
        model: s.model_name.clone(),
        model_is_local: s.server.as_ref().is_none_or(|m| m.is_local()),
        model_problem,
        sandbox_problem: s.sandbox_problem.clone(),
        meaning_problem: match &s.meaning {
            Some(m) => m.numbers(&["test".into()], true).await.err().map(|e| format!("{e:#}")),
            None => Some("turned off, or the model server is on another computer".into()),
        },
        desktop: s.agent.system.windows().await.ok().flatten().map(|_| "sway".into()),
        records_activity: s.agent.store.records_activity().unwrap_or(false),
    })
}

async fn start(State(s): S, Json(new): Json<NewTask>) -> Result<Json<Started>, Error> {
    if new.text.trim().is_empty() {
        return Err(Error(StatusCode::BAD_REQUEST, "the task is empty".into()));
    }
    let belongs = match (new.subject, new.new_subject) {
        (Some(id), _) if s.agent.store.subject_title(id)?.is_none() => return Err(missing("subject")),
        (Some(id), _) => Belongs::To(id),
        (None, true) => Belongs::New,
        (None, false) => Belongs::Unknown,
    };
    let (id, subject) = s.agent.store.add_task(belongs, &new.text)?;
    let task = Arc::new(Task::new(id, subject, belongs));
    {
        let mut tasks = s.tasks.lock().unwrap();
        tasks.insert(id, task.clone());
        let excess = tasks.len().saturating_sub(KEEP_TASKS);
        let old: Vec<i64> = tasks.iter().filter(|(_, t)| t.finished()).map(|(id, _)| *id).take(excess).collect();
        old.iter().for_each(|id| drop(tasks.remove(id)));
    }
    tokio::spawn(async move { s.agent.run(&task, &new.text).await });
    Ok(Json(Started { task: id }))
}

async fn events(State(s): S, Path(id): Path<i64>) -> Result<Sse<impl Stream<Item = Result<axum::response::sse::Event, Infallible>>>, Error> {
    let task = s.task(id)?;
    let watch = task.watch();
    let stream = futures_util::stream::unfold((task, watch, 0usize), |(task, mut watch, at)| async move {
        loop {
            watch.borrow_and_update();
            if let Some(e) = task.events(at).into_iter().next() {
                let event = axum::response::sse::Event::default().json_data(&e).expect("events are plain data");
                return Some((Ok(event), (task, watch, at + 1)));
            }
            if task.finished() || watch.changed().await.is_err() {
                return None;
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn reply(State(s): S, Path(id): Path<i64>, Json(a): Json<Answer>) -> Result<StatusCode, Error> {
    match s.task(id)?.reply(a.question, Said { text: a.text, choice: a.choice }) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(Error(StatusCode::CONFLICT, "that question is no longer open".into())),
    }
}

async fn cancel(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    s.task(id)?.cancel.cancel();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct Page {
    before: Option<i64>,
    limit: Option<usize>,
}

async fn chat(State(s): S, Query(p): Query<Page>) -> Result<Json<Vec<Turn>>, Error> {
    Ok(Json(s.agent.store.chat(p.before, p.limit.unwrap_or(50).clamp(1, 200))?))
}

async fn clear_chat(State(s): S) -> Result<StatusCode, Error> {
    let subjects: Vec<i64> = s.agent.store.subjects()?.iter().map(|b| b.id).collect();
    s.agent.files.forget(&s.agent.store.delete_chat(None)?);
    s.agent.end_sessions(&subjects);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct Search {
    q: String,
}

async fn search_chat(State(s): S, Query(q): Query<Search>) -> Result<Json<Vec<Turn>>, Error> {
    let words: Vec<String> = q.q.split_whitespace().map(str::to_owned).collect();
    Ok(Json(s.agent.store.search_chat(&words, None, 50)?))
}

async fn subjects(State(s): S) -> Result<Json<Vec<Subject>>, Error> {
    Ok(Json(s.agent.store.subjects()?))
}

/// A running task counts on its subject staying as it is.
fn idle(s: &Service, subject: i64) -> Result<(), Error> {
    if s.agent.store.subject_title(subject)?.is_none() {
        return Err(missing("subject"));
    }
    if s.agent.store.is_busy(subject)? {
        return Err(Error(StatusCode::CONFLICT, "a task about this is still running".into()));
    }
    Ok(())
}

async fn add_subject(State(s): S, Json(new): Json<NewSubject>) -> Result<Json<i64>, Error> {
    let old = s.agent.store.subject_of(new.task)?.ok_or_else(|| missing("message"))?;
    idle(&s, old)?;
    let id = s.agent.store.split_subject(new.task, new.title.as_deref())?;
    s.agent.end_sessions(&[old]);
    Ok(Json(id.ok_or_else(|| Error(StatusCode::CONFLICT, "there is a bookmark at that message already".into()))?))
}

async fn rename_subject(State(s): S, Path(id): Path<i64>, Json(new): Json<NewTitle>) -> Result<StatusCode, Error> {
    if new.title.trim().is_empty() {
        return Err(Error(StatusCode::BAD_REQUEST, "the name is empty".into()));
    }
    if s.agent.store.rename_subject(id, &new.title)? { Ok(StatusCode::NO_CONTENT) } else { Err(missing("subject")) }
}

async fn join_subject(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    idle(&s, id)?;
    let into = s.agent.store.join_subject(id)?.ok_or_else(|| Error(StatusCode::CONFLICT, "this is where the chat starts, so there is nothing to join it with".into()))?;
    // Neither's permissions were given for both.
    s.agent.end_sessions(&[id, into]);
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_subject(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    idle(&s, id)?;
    s.agent.files.forget(&s.agent.store.delete_chat(Some(id))?);
    s.agent.end_sessions(&[id]);
    Ok(StatusCode::NO_CONTENT)
}

async fn actions(State(s): S, Query(p): Query<Page>) -> Result<Json<Vec<LoggedAction>>, Error> {
    Ok(Json(s.agent.store.actions(p.before, p.limit.unwrap_or(100).clamp(1, 200))?))
}

async fn output(State(s): S, Path(id): Path<i64>) -> Result<String, Error> {
    s.agent.store.output(id)?.ok_or_else(|| missing("action"))
}

async fn clear(State(s): S) -> Result<StatusCode, Error> {
    s.agent.files.forget(&s.agent.store.clear_log()?);
    Ok(StatusCode::NO_CONTENT)
}

async fn undo(State(s): S, Json(r): Json<UndoRequest>) -> Result<Json<Undone>, Error> {
    let done = s.agent.undo(r.action).await.map_err(|e| Error(StatusCode::CONFLICT, format!("{e:#}")))?;
    let (action, summary) = done.ok_or_else(|| Error(StatusCode::NOT_FOUND, "there is nothing to undo".into()))?;
    Ok(Json(Undone { action, summary }))
}

async fn memories(State(s): S) -> Result<Json<Vec<Memory>>, Error> {
    Ok(Json(s.agent.store.memories()?))
}

async fn edit_memory(State(s): S, Path(id): Path<i64>, Json(new): Json<NewFact>) -> Result<StatusCode, Error> {
    if new.fact.trim().is_empty() {
        return Err(Error(StatusCode::BAD_REQUEST, "the memory is empty".into()));
    }
    if s.agent.store.edit_memory(id, new.fact.trim())? { Ok(StatusCode::NO_CONTENT) } else { Err(missing("memory")) }
}

async fn forget(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    if s.agent.store.forget(id)? { Ok(StatusCode::NO_CONTENT) } else { Err(missing("memory")) }
}

async fn activity(State(s): S) -> Result<Json<History>, Error> {
    Ok(Json(History { recording: s.agent.store.records_activity()?, activity: s.agent.store.activity(14)? }))
}

async fn record_activity(State(s): S, Json(r): Json<Recording>) -> Result<StatusCode, Error> {
    s.agent.store.record_activity(r.recording)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn clear_activity(State(s): S) -> Result<StatusCode, Error> {
    s.agent.store.clear_activity()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn setups(State(s): S) -> Result<Json<Vec<Setup>>, Error> {
    Ok(Json(s.agent.store.setups()?))
}

async fn remove_setup(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    if s.agent.store.remove_setup(id)? { Ok(StatusCode::NO_CONTENT) } else { Err(missing("project")) }
}

async fn rules(State(s): S) -> Result<Json<Vec<Rule>>, Error> {
    Ok(Json(s.agent.store.rules()?))
}

async fn remove_rule(State(s): S, Path(id): Path<i64>) -> Result<StatusCode, Error> {
    if s.agent.store.remove_rule(id)? { Ok(StatusCode::NO_CONTENT) } else { Err(missing("rule")) }
}

async fn settings(State(s): S) -> Result<Json<Settings>, Error> {
    let file = s.settings.as_ref().ok_or_else(|| missing("settings file"))?;
    let models = match &s.server {
        Some(m) => m.models().await.unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(Json(file.show(models)?))
}

async fn change_settings(State(s): S, Json(new): Json<NewSettings>) -> Result<StatusCode, Error> {
    let file = s.settings.as_ref().ok_or_else(|| missing("settings file"))?;
    // Starting again would end it.
    if s.tasks.lock().unwrap().values().any(|t| !t.finished()) {
        return Err(Error(StatusCode::CONFLICT, "Hotrod is still working on something. Change this when it is done, or stop it first".into()));
    }
    file.change(&new).map_err(|e| Error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    s.restart.notify_one();
    Ok(StatusCode::NO_CONTENT)
}
