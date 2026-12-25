mod render;

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use hotrod_core::action::{Risk, Scope};
use hotrod_core::api::{Answer, History, NewFact, NewSubject, NewTask, NewTitle, Recording, Started, Status, UndoRequest, Undone};
use hotrod_core::guard::printable;
use hotrod_core::store::{LoggedAction, Memory, Rule, Setup, Subject, Turn};
use hotrod_core::task::{Event, Question, Stop};
use hotrod_client::diff::is_diff;
use hotrod_client::{Client, Method, encoded, short, understood, when};
use render::{Look, Markdown, diff};
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;

const HELP: &str = "Hotrod does things on your computer, asking first when an action is risky.

  hotrod \"why is my build failing?\"   one request
  hotrod                              keep talking

It is all one chat. Hotrod sets a bookmark when you turn to something else.

  hotrod bookmarks             what you talked about
  hotrod bookmarks <number>    read that part again
  hotrod bookmarks continue <number>     go on with it
  hotrod bookmarks rename <number> <name>
  hotrod bookmarks add [name]            your latest message started something new
  hotrod bookmarks remove <number>       remove the bookmark, but not what was said
  hotrod bookmarks delete <number>       delete what was said too
  hotrod chat search <words>
  hotrod chat clear            delete the whole chat, and the log with it

  hotrod log [number]    what was done, or one action in full
  hotrod log clear       clear the log, which also ends the chance to undo
  hotrod undo [number]   undo the latest change, or a numbered one
  hotrod memory          what Hotrod remembers
  hotrod memory edit <number> <new text>
  hotrod memory remove <number>
  hotrod projects        how your projects are opened
  hotrod projects remove <number>
  hotrod history         which apps and projects you used in the last 14 days
  hotrod history pause | resume | clear
  hotrod rules           list standing rules
  hotrod rules remove <number>
  hotrod status          check the service, model and sandbox

When Hotrod asks, answer in your own words. Ctrl-C stops the current task.";

fn color(code: &str, text: &str) -> String {
    Look::now().paint(code, text)
}
fn dim(text: &str) -> String {
    color("2", text)
}
fn bookmark(title: &str) -> String {
    color("1;36", &format!("── {} ──", printable(title)))
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<bool> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let client = Client::new()?;
    match args[..] {
        ["-h" | "--help" | "help"] => println!("{HELP}"),
        ["-V" | "--version"] => println!("hotrod {}", env!("CARGO_PKG_VERSION")),
        [] => return chat(&client, None).await,
        ["status"] => return status(&client).await,
        ["undo"] => undo(&client, None).await?,
        ["undo", n] if number(n).is_some() => undo(&client, number(n)).await?,
        ["log"] => log(&client).await?,
        ["log", "clear"] => {
            client.send(Method::DELETE, "actions", None::<&()>).await?;
            println!("Log cleared. The chat stays; `hotrod chat clear` deletes it.");
        }
        ["log", n] if number(n).is_some() => {
            let text = printable(&client.send(Method::GET, &format!("actions/{n}"), None::<&()>).await?.text().await?);
            if is_diff(&text) { diff(text.trim_end(), Look::now(), None).iter().for_each(|l| println!("{l}")) } else { println!("{text}") }
        }
        ["bookmarks"] => {
            let all: Vec<Subject> = client.get("subjects").await?;
            if all.is_empty() {
                println!("No bookmarks yet.");
            }
            for b in all {
                println!("{:>4}  {}  {}", b.id, printable(&b.title), dim(&when(b.used)));
            }
        }
        ["bookmarks", n] if number(n).is_some() => {
            let turns = whole_subject(&client, number(n).expect("just checked")).await?;
            turns.iter().for_each(show_turn);
        }
        ["bookmarks", "continue", n] if number(n).is_some() => return chat(&client, number(n)).await,
        ["bookmarks", "rename", n, ref words @ ..] if number(n).is_some() && !words.is_empty() => {
            client.send(Method::PUT, &format!("subjects/{n}"), Some(&NewTitle { title: words.join(" ") })).await?;
            println!("Bookmark renamed.");
        }
        ["bookmarks", "add", ref words @ ..] => {
            let latest: Vec<Turn> = client.get("chat?limit=1").await?;
            let task = latest.first().context("there is nothing in the chat yet")?.task;
            let title = Some(words.join(" ")).filter(|t| !t.is_empty());
            client.send(Method::POST, "subjects", Some(&NewSubject { task, title })).await?;
            println!("Bookmark added.");
        }
        ["bookmarks", "remove", n] if number(n).is_some() => {
            client.send(Method::POST, &format!("subjects/{n}/join"), None::<&()>).await?;
            println!("Bookmark removed. What was said now belongs to the subject before it.");
        }
        ["bookmarks", "delete", n] if number(n).is_some() => {
            client.send(Method::DELETE, &format!("subjects/{n}"), None::<&()>).await?;
            println!("Deleted, with everything said and logged there.");
        }
        ["chat", "search", ref words @ ..] if !words.is_empty() => {
            let found: Vec<Turn> = client.get(&format!("chat/search?q={}", encoded(&words.join(" ")))).await?;
            if found.is_empty() {
                println!("Nothing found.");
            }
            // The best comes last, where the eye is.
            found.iter().take(10).rev().for_each(show_turn);
        }
        ["chat", "clear"] => {
            client.send(Method::DELETE, "chat", None::<&()>).await?;
            println!("Chat cleared.");
        }
        ["memory"] => {
            let known: Vec<Memory> = client.get("memory").await?;
            if known.is_empty() {
                println!("Nothing is remembered yet.");
            }
            for m in known {
                println!("{:>4}  {}  {}", m.id, printable(&m.fact), dim(&format!("from \"{}\"", printable(&m.origin).replace('\n', " "))));
            }
        }
        ["memory", "edit", n, ref words @ ..] if number(n).is_some() && !words.is_empty() => {
            client.send(Method::PUT, &format!("memory/{n}"), Some(&NewFact { fact: words.join(" ") })).await?;
            println!("Memory changed.");
        }
        ["memory", "remove", n] if number(n).is_some() => {
            client.send(Method::DELETE, &format!("memory/{n}"), None::<&()>).await?;
            println!("Memory removed.");
        }
        ["projects"] => {
            let all: Vec<Setup> = client.get("setups").await?;
            if all.is_empty() {
                println!("No projects yet. Ask Hotrod to open one.");
            }
            for s in all {
                let apps: Vec<&str> = s.places.iter().map(|p| p.app.as_str()).collect();
                println!("{:>4}  {}  {}", s.id, printable(&s.project.display().to_string()), dim(&printable(&apps.join(", "))));
            }
        }
        ["projects", "remove", n] if number(n).is_some() => {
            client.send(Method::DELETE, &format!("setups/{n}"), None::<&()>).await?;
            println!("Project forgotten.");
        }
        ["history"] => {
            let h: History = client.get("activity").await?;
            let mut totals: Vec<(String, String, i64)> = Vec::new();
            for a in h.activity {
                match totals.iter_mut().find(|(p, n, _)| *p == a.project && *n == a.app) {
                    Some((.., s)) => *s += a.seconds,
                    None => totals.push((a.project, a.app, a.seconds)),
                }
            }
            totals.sort_by_key(|(.., s)| std::cmp::Reverse(*s));
            for (project, app, seconds) in &totals {
                println!("{:>4}h {:02}m  {}  {}", seconds / 3600, seconds % 3600 / 60, printable(app), dim(&printable(project)));
            }
            println!("{}", dim(if h.recording { "Recording app names, project folders and times, kept for 14 days. `hotrod history pause` stops it." } else { "Paused. `hotrod history resume` starts it again." }));
        }
        ["history", what @ ("pause" | "resume")] => {
            client.send(Method::PUT, "activity", Some(&Recording { recording: what == "resume" })).await?;
            println!("{}", if what == "resume" { "Recording again." } else { "Paused. What is already there stays until you clear it." });
        }
        ["history", "clear"] => {
            client.send(Method::DELETE, "activity", None::<&()>).await?;
            println!("History cleared.");
        }
        ["rules"] => {
            let rules: Vec<Rule> = client.get("rules").await?;
            if rules.is_empty() {
                println!("There are no standing rules.");
            }
            for r in rules {
                println!("{:>4}  always allowed: {}", r.id, printable(&r.summary));
            }
        }
        ["rules", "remove", n] if number(n).is_some() => {
            client.send(Method::DELETE, &format!("rules/{n}"), None::<&()>).await?;
            println!("Rule removed.");
        }
        [flag, ..] if flag.starts_with('-') => bail!("unknown option {flag}\n\n{HELP}"),
        // Anything else is a request in plain language.
        _ => {
            return Ok(task(&client, &args.join(" "), None).await? == Stop::Done);
        }
    }
    Ok(true)
}

fn number(s: &str) -> Option<i64> {
    s.parse().ok()
}

/// Everything said about one thing, oldest first.
async fn whole_subject(client: &Client, id: i64) -> Result<Vec<Turn>> {
    let subjects: Vec<Subject> = client.get("subjects").await?;
    let s = subjects.into_iter().find(|s| s.id == id).context("there is no such bookmark")?;
    let (mut all, mut before) = (Vec::new(), s.last + 1);
    while before > s.first {
        let page: Vec<Turn> = client.get(&format!("chat?limit=200&before={before}")).await?;
        let Some(first) = page.first() else { break };
        before = first.task;
        all.splice(..0, page.into_iter().filter(|t| t.subject == id));
    }
    Ok(all)
}

fn show_turn(t: &Turn) {
    println!("{}", color("1", &format!("> {}", printable(&t.prompt))));
    println!("{}", dim(&when(t.created)));
    let mut m = Markdown::default();
    let mut lines = m.push(&printable(t.answer.as_deref().unwrap_or_default()), Look::now());
    lines.extend(m.end(Look::now()));
    lines.iter().for_each(|l| println!("{l}"));
    println!();
}

async fn status(client: &Client) -> Result<bool> {
    let s: Status = client.get("status").await?;
    println!("Hotrod {}", s.version);
    println!("Model    {}{}", s.model, s.model_problem.as_ref().map_or(", ready".into(), |p| format!(": {}", printable(p))));
    if !s.model_is_local {
        println!("         This model is not on this computer, so your requests and file contents are sent there.");
    }
    println!("Sandbox  {}", s.sandbox_problem.as_ref().map_or("working".into(), |p| printable(p)));
    println!("Files    found by name and text{}", s.meaning_problem.as_ref().map_or(", and by meaning".into(), |p| format!(". Not by meaning: {}", printable(p))));
    println!("Windows  {}", s.desktop.as_ref().map_or("apps can be opened, but windows not seen on this desktop".into(), |d| format!("seen and placed through {}", printable(d))));
    println!("History  {}", if s.records_activity { "apps and project folders, for 14 days" } else { "paused" });
    if s.model_problem.as_ref().is_some_and(|p| p.contains("does not have")) {
        println!("\nGet the model with: ollama pull {}", printable(&s.model));
    }
    Ok(s.model_problem.is_none() && s.sandbox_problem.is_none())
}

async fn undo(client: &Client, action: Option<i64>) -> Result<()> {
    let u: Undone = client.send(Method::POST, "undo", Some(&UndoRequest { action })).await?.json().await?;
    println!("Undone: {} {}", printable(&u.summary), dim(&format!("(action {})", u.action)));
    Ok(())
}

async fn log(client: &Client) -> Result<()> {
    let actions: Vec<LoggedAction> = client.get("actions").await?;
    if actions.is_empty() {
        println!("The log is empty.");
    }
    for a in actions {
        println!("{:>4}  {}  {}", a.id, short(&printable(&a.summary)), dim(&format!("{}, {}{}", a.risk.label(), a.status, if a.can_undo { ", undo with `hotrod undo ".to_owned() + &a.id.to_string() + "`" } else { String::new() })));
        for (reply, verdict) in a.approvals {
            println!("      {}", dim(&if reply.is_empty() { format!("allowed by {verdict}") } else { format!("you said \"{}\", read as {verdict}", printable(&reply)) }));
        }
    }
    Ok(())
}

/// Talk until the user leaves, at first about an old subject if one is given.
async fn chat(client: &Client, mut subject: Option<i64>) -> Result<bool> {
    let s: Status = client.get("status").await?;
    for p in [s.model_problem, s.sandbox_problem].into_iter().flatten() {
        println!("{}", color("33", &printable(&p)));
    }
    println!("{}", dim("Ask for anything. `undo` reverses the latest change; Ctrl-D leaves."));
    let subjects: Vec<Subject> = client.get("subjects").await?;
    match subject {
        Some(id) => {
            let s = subjects.iter().find(|s| s.id == id).context("there is no such bookmark")?;
            println!("{}", bookmark(&s.title));
        }
        None => {
            if let Some(s) = subjects.first() {
                println!("{}", dim(&format!("Last time: {}, {}.", printable(&s.title), when(s.used))));
            }
        }
    }
    loop {
        let Some(text) = read_line("> ").await? else { return Ok(true) };
        match text.trim() {
            "" => continue,
            "exit" | "quit" => return Ok(true),
            "undo" => {
                if let Err(e) = undo(client, None).await {
                    println!("{}", printable(&format!("{e:#}")));
                }
            }
            text => {
                if let Err(e) = task(client, text, subject.take()).await {
                    println!("{}", color("31", &printable(&format!("{e:#}"))));
                }
            }
        }
    }
}

/// One line from the user. `None` means they are done.
async fn read_line(prompt: &'static str) -> Result<Option<String>> {
    tokio::task::spawn_blocking(move || {
        thread_local!(static EDITOR: std::cell::RefCell<Option<DefaultEditor>> = const { std::cell::RefCell::new(None) });
        EDITOR.with_borrow_mut(|e| {
            if e.is_none() {
                *e = Some(DefaultEditor::new()?);
            }
            let editor = e.as_mut().expect("just set");
            match editor.readline(prompt) {
                Ok(l) => {
                    let _ = editor.add_history_entry(&l);
                    Ok(Some(l))
                }
                Err(ReadlineError::Eof | ReadlineError::Interrupted) => Ok(None),
                Err(e) => Err(e.into()),
            }
        })
    }).await?
}

/// Run one task to its end, showing events and answering questions.
async fn task(client: &Client, text: &str, subject: Option<i64>) -> Result<Stop> {
    let new = NewTask { text: text.into(), subject, new_subject: false };
    let started: Started = client.send(Method::POST, "tasks", Some(&new)).await?.json().await?;
    let id = started.task;
    let mut stream = client.events(id).await?;
    let mut screen = Screen::default();
    let mut stopping = false;
    let mut prompt: Option<PasswordPrompt> = None;
    loop {
        let event = tokio::select! {
            e = stream.next() => e.context("the task ended without a word")??,
            _ = tokio::signal::ctrl_c() => {
                if stopping {
                    bail!("stopped waiting; the task may still be ending");
                }
                stopping = true;
                client.tell(Method::POST, &format!("tasks/{id}/cancel"), None::<&()>).await?;
                continue;
            }
        };
        match event {
            Event::Question(q) => {
                screen.question(&q);
                let reply = if std::io::stdin().is_terminal() { read_line("Your answer: ").await? } else { None };
                match reply {
                    Some(text) => {
                        let answer = Answer { question: q.question, text, choice: None };
                        if let Err(e) = client.send(Method::POST, &format!("tasks/{id}/reply"), Some(&answer)).await {
                            screen.line(&color("33", &printable(&format!("{e:#}"))));
                        }
                    }
                    // Leaving without an answer is never a yes.
                    None => {
                        client.send(Method::POST, &format!("tasks/{id}/cancel"), None::<&()>).await?;
                    }
                }
            }
            Event::Password { process } => {
                screen.line(&dim("The system will now ask for your password. Hotrod never sees it."));
                prompt = PasswordPrompt::start(process);
            }
            Event::Finished { stop, answer } => {
                drop(prompt.take());
                screen.finish(stop, &answer);
                return Ok(stop);
            }
            e => {
                if matches!(e, Event::ActionFinished { .. }) {
                    drop(prompt.take());
                }
                screen.event(e);
            }
        }
    }
}

/// The system's own password prompt in this terminal, used when the desktop has none.
struct PasswordPrompt(tokio::process::Child);

impl PasswordPrompt {
    fn start(process: u32) -> Option<Self> {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        tokio::process::Command::new("pkttyagent").args(["--fallback", "--process", &process.to_string()]).spawn().ok().map(Self)
    }
}

impl Drop for PasswordPrompt {
    fn drop(&mut self) {
        // Ask it to stop, so that it puts the terminal back in order.
        if let Some(pid) = self.0.id().and_then(|p| rustix::process::Pid::from_raw(p as i32)) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
    }
}

#[derive(Default)]
struct Screen {
    /// Such as "working...", while it is showing and must be wiped before anything else.
    waiting: Option<String>,
    last_text: String,
    current: String,
    markdown: Markdown,
}

impl Screen {
    fn wipe(&mut self) {
        if self.waiting.take().is_some() {
            print!("\r\x1b[K");
        }
    }
    fn wait(&mut self, text: &str) {
        if self.waiting.as_deref() == Some(text) {
            return;
        }
        self.wipe();
        if std::io::stdout().is_terminal() {
            print!("{}", dim(text));
            self.waiting = Some(text.to_owned());
            let _ = std::io::stdout().flush();
        }
    }
    fn line(&mut self, text: &str) {
        self.wipe();
        println!("{text}");
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Queued => self.wait("waiting for another task..."),
            Event::Subject { title, new: true, .. } => self.line(&bookmark(&title)),
            Event::Subject { .. } => {}
            Event::Thinking => self.wait("working..."),
            Event::Text { text } => {
                self.current.push_str(&text);
                for l in self.markdown.push(&printable(&text), Look::now()) {
                    self.line(&l);
                }
                // Lines appear one at a time, since bold and the like can only be drawn once they are complete.
                self.wait("writing...");
            }
            Event::TextEnd => {
                self.last_text = std::mem::take(&mut self.current);
                for l in self.markdown.end(Look::now()) {
                    self.line(&l);
                }
            }
            Event::ActionStarted { action, summary, diff: change, .. } => {
                self.line(&dim(&format!("· {}", short(&printable(&summary)))));
                if let Some(d) = change.map(|d| printable(&d)).filter(|d| is_diff(d)) {
                    let lines = diff(&d, Look::now(), Some(30));
                    let cut = lines.last().is_some_and(|l| l.contains(" more lines"));
                    lines.iter().for_each(|l| self.line(l));
                    if cut {
                        self.line(&dim(&format!("     `hotrod log {action}` shows all of it")));
                    }
                }
                self.wait("running...");
            }
            Event::ActionFinished { action, ok, result, can_undo } => {
                self.wipe();
                if !ok {
                    self.line(&dim(&format!("  {}", printable(&result))));
                } else if can_undo {
                    self.line(&dim(&format!("  done, `hotrod undo {action}` reverses it")));
                }
            }
            Event::Notice { text } => self.line(&color("33", &printable(&text))),
            Event::Answered { verdict, .. } => {
                if let Some(text) = understood(&verdict) {
                    self.line(&dim(&format!("Understood: {text}.")));
                }
            }
            Event::Question(_) | Event::Password { .. } | Event::Finished { .. } => {}
        }
    }

    fn question(&mut self, q: &Question) {
        let style = if q.risk >= Risk::Irreversible { "1;31" } else { "1;33" };
        self.line("");
        if let Some(n) = &q.note {
            println!("{}", printable(n));
        }
        println!("{} {}", color(style, &format!("[{}]", q.risk.label())), color("1", &short(&printable(&q.summary))));
        let preview = printable(&q.preview);
        if is_diff(&preview) {
            diff(&preview, Look::now(), None).iter().for_each(|l| println!("{l}"));
        } else {
            // The whole command, since the line above may have shortened it.
            preview.lines().for_each(|l| println!("  {l}"));
        }
        println!("Go ahead?");
        if !q.covers.is_empty() {
            let always = if q.widest == Scope::Always { ", or \"always\"" } else { "" };
            println!("{}", dim(&format!("Say \"yes for this subject\"{always} to stop being asked about: {}", printable(&q.covers))));
        }
    }

    fn finish(&mut self, stop: Stop, answer: &str) {
        // The answer has normally been streamed already.
        if !answer.is_empty() && answer.trim() != self.last_text.trim() {
            let mut m = Markdown::default();
            let mut lines = m.push(&printable(answer), Look::now());
            lines.extend(m.end(Look::now()));
            lines.iter().for_each(|l| self.line(l));
        }
        self.wipe();
        match stop {
            Stop::Done => {}
            Stop::Cancelled => self.line(&dim("Stopped.")),
            Stop::StepLimit | Stop::TimeLimit => self.line(&dim("I reached my limit for one task.")),
            Stop::Error => {}
        }
    }
}
