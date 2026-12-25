//! A running task as clients see it: a list of events, and at most one open question.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::action::{Risk, Scope};
use crate::store::Belongs;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Waiting for another task to finish with the model.
    Queued,
    /// What the task is about. `new` if the chat was about something else before.
    Subject { id: i64, title: String, new: bool },
    /// The model is working and has nothing to show yet.
    Thinking,
    Text { text: String },
    /// The current passage of text is complete.
    TextEnd,
    /// `diff` is set when a file change goes ahead without a question, so that it is still seen.
    ActionStarted {
        action: i64,
        summary: String,
        risk: Risk,
        #[serde(default)]
        diff: Option<String>,
        /// It puts something on the user's screen, so a client that covers the screen should make room.
        #[serde(default)]
        opens: bool,
    },
    ActionFinished { action: i64, ok: bool, result: String, can_undo: bool },
    Question(Question),
    /// The system wants the user's password for this process. A client in a terminal can offer a prompt.
    Password { process: u32 },
    /// How the user's reply was read.
    Answered { question: u64, verdict: String },
    Notice { text: String },
    Finished { stop: Stop, answer: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    /// Replies must name this, so a late reply can never approve a different action.
    pub question: u64,
    pub action: i64,
    pub summary: String,
    /// The diff or command, exactly as it will be carried out.
    pub preview: String,
    pub risk: Risk,
    pub widest: Scope,
    /// What a yes for the subject or for always would allow, in words. Empty if only once is offered.
    #[serde(default)]
    pub covers: String,
    /// Why the question is asked again, or what is special about it.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    Done,
    StepLimit,
    TimeLimit,
    Cancelled,
    Error,
}

impl Stop {
    pub fn name(self) -> &'static str {
        match self {
            Stop::Done => "done",
            Stop::StepLimit => "step_limit",
            Stop::TimeLimit => "time_limit",
            Stop::Cancelled => "cancelled",
            Stop::Error => "error",
        }
    }
}

/// What the user did with a question: words, or a button that needs no interpreting.
#[derive(Debug, Clone, Default)]
pub struct Said {
    pub text: String,
    pub choice: Option<Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Once,
    Subject,
    Always,
    No,
}

pub struct Task {
    pub id: i64,
    pub belongs: Belongs,
    /// Settled once [`Event::Subject`] is out.
    subject: AtomicI64,
    pub cancel: CancellationToken,
    events: Mutex<Vec<Event>>,
    count: watch::Sender<usize>,
    open: Mutex<Option<(u64, oneshot::Sender<Said>)>>,
}

impl Task {
    pub fn new(id: i64, subject: i64, belongs: Belongs) -> Self {
        Self { id, belongs, subject: AtomicI64::new(subject), cancel: CancellationToken::new(), events: Mutex::default(), count: watch::Sender::new(0), open: Mutex::default() }
    }

    pub fn subject(&self) -> i64 {
        self.subject.load(Ordering::Relaxed)
    }

    pub fn set_subject(&self, id: i64) {
        self.subject.store(id, Ordering::Relaxed);
    }

    pub fn emit(&self, event: Event) {
        let mut events = self.events.lock().unwrap();
        events.push(event);
        self.count.send_replace(events.len());
    }

    /// Events from position `from` on.
    pub fn events(&self, from: usize) -> Vec<Event> {
        self.events.lock().unwrap().iter().skip(from).cloned().collect()
    }

    /// Changes whenever there are new events.
    pub fn watch(&self) -> watch::Receiver<usize> {
        self.count.subscribe()
    }

    pub fn finished(&self) -> bool {
        matches!(self.events.lock().unwrap().last(), Some(Event::Finished { .. }))
    }

    /// Ask the user and wait for their words. `question.question` is filled in here.
    pub async fn ask(&self, mut question: Question) -> (u64, Said) {
        let (tx, rx) = oneshot::channel();
        question.question = self.events.lock().unwrap().len() as u64;
        let id = question.question;
        *self.open.lock().unwrap() = Some((id, tx));
        self.emit(Event::Question(question));
        match rx.await {
            Ok(reply) => (id, reply),
            // The question was dropped without an answer, which only happens when the task is ending.
            Err(_) => std::future::pending().await,
        }
    }

    /// Answer the open question. Returns false if `question` is no longer the open one.
    pub fn reply(&self, question: u64, said: Said) -> bool {
        let mut open = self.open.lock().unwrap();
        match open.take() {
            Some((id, tx)) if id == question => tx.send(said).is_ok(),
            other => {
                *open = other;
                false
            }
        }
    }
}
