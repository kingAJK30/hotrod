//! One message of the user and everything that comes of it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use hotrod_client::diff::is_diff;
use hotrod_client::{short, understood};
use hotrod_core::action::{Risk, Scope};
use hotrod_core::guard::printable;
use hotrod_core::store;
use hotrod_core::task::{Choice, Event, Question, Stop};

use crate::app::App;
use crate::show::{answer, label, preview, small};

pub struct Turn {
    pub task: i64,
    pub prompt: String,
    pub subject: Cell<i64>,
    pub widget: gtk::Box,
    app: Weak<App>,
    divider: gtk::Box,
    divider_name: gtk::Label,
    body: gtk::Box,
    status: gtk::Box,
    status_text: gtk::Label,
    /// The passage being written, and whether it changed since it was drawn.
    writing: RefCell<Option<(gtk::Box, String)>>,
    stale: Cell<bool>,
    last_text: RefCell<String>,
    actions: RefCell<HashMap<i64, Action>>,
    question: RefCell<Option<Asked>>,
}

/// A question that waits for its answer.
struct Asked {
    id: u64,
    card: gtk::Box,
    summary: String,
    /// With the key that presses each while one of them is selected.
    buttons: Vec<(char, gtk::Button)>,
}

/// The line that shows an action.
struct Action {
    mark: gtk::Label,
    undo: gtk::Button,
    details: gtk::ToggleButton,
    row: gtk::Box,
}

fn vertical(space: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, space)
}
fn horizontal(space: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, space)
}

/// The sign for how an action ended. Text, because icons depend on the theme.
pub fn mark(status: &str) -> &'static str {
    match status {
        "done" => "✓",
        "undone" => "↶",
        "waiting" | "running" => "·",
        _ => "✗",
    }
}

/// Three characters that swell one after the other.
fn ramp() -> gtk::Label {
    let l = label("...", &["ramp"]);
    l.set_wrap(false);
    // It only runs while it can be seen, and not for people who turned animations off.
    l.connect_map(|l| {
        if !l.settings().is_gtk_enable_animations() {
            return;
        }
        const RAMP: &[u8] = b" .:-=+*#%@%#*+=-:. ";
        let (weak, mut step) = (l.downgrade(), RAMP.len());
        glib::timeout_add_local(Duration::from_millis(90), move || {
            let Some(l) = weak.upgrade().filter(|l| l.is_mapped()) else { return glib::ControlFlow::Break };
            step += 1;
            l.set_label(&(0..3).map(|i| char::from(RAMP[(step - i * 3) % RAMP.len()])).collect::<String>());
            glib::ControlFlow::Continue
        });
    });
    l
}

impl Turn {
    pub fn new(app: &Rc<App>, task: i64, subject: i64, prompt: &str) -> Rc<Self> {
        let widget = vertical(10);
        let divider = horizontal(12);
        divider.add_css_class("subject");
        let divider_name = label("", &["caption-heading"]);
        let line = || gtk::Separator::builder().hexpand(true).valign(gtk::Align::Center).build();
        divider_name.set_wrap(false);
        divider.append(&divider_name);
        divider.append(&line());
        divider.set_visible(false);
        widget.append(&divider);

        let said = horizontal(4);
        said.add_css_class("mine");
        let mark = gtk::Button::builder().icon_name("user-bookmarks-symbolic").tooltip_text("Something new starts here").valign(gtk::Align::Center).css_classes(["flat", "circular", "quiet"]).focusable(false).build();
        let bubble = label(&printable(prompt), &["said"]);
        bubble.set_selectable(true);
        bubble.set_focusable(false);
        bubble.set_hexpand(true);
        let marker = label(">", &["marker"]);
        marker.set_valign(gtk::Align::Start);
        said.append(&marker);
        said.append(&bubble);
        said.append(&mark);
        widget.append(&said);

        let body = vertical(8);
        body.add_css_class("body");
        widget.append(&body);
        let status = horizontal(8);
        status.append(&ramp());
        let status_text = label("", &["dim-label"]);
        status.append(&status_text);
        status.set_visible(false);
        widget.append(&status);

        let this = Rc::new(Self {
            task, prompt: printable(prompt), subject: Cell::new(subject), widget, app: Rc::downgrade(app), divider, divider_name, body, status, status_text, writing: RefCell::default(), stale: Cell::new(false),
            last_text: RefCell::default(), actions: RefCell::default(), question: RefCell::default(),
        });
        let turn = Rc::downgrade(&this);
        mark.connect_clicked(move |_| {
            if let Some(t) = turn.upgrade() && let Some(app) = t.app.upgrade() {
                app.add_bookmark(t.task);
            }
        });
        this
    }

    /// A message from before.
    pub fn old(app: &Rc<App>, t: &store::Turn) -> Rc<Self> {
        let this = Self::new(app, t.task, t.subject, &t.prompt);
        for a in &t.actions {
            this.add_action(a.id, &a.summary, None);
            this.finish_action(a.id, mark(&a.status), a.can_undo);
        }
        if let Some(text) = t.answer.as_deref().filter(|a| !a.is_empty()) {
            answer(&this.passage(), text);
        }
        this.ended(t.stop.as_deref().unwrap_or_default());
        this
    }

    fn ended(&self, stop: &str) {
        let text = match stop {
            "cancelled" => "Stopped.",
            "interrupted" => "Hotrod was restarted before this was finished.",
            "step_limit" | "time_limit" => "I reached my limit for one task.",
            _ => return,
        };
        self.body.append(&label(text, &["dim-label", "aside"]));
    }

    pub fn show_subject(&self, title: Option<&str>) {
        self.divider.set_visible(title.is_some());
        self.divider_name.set_label(&printable(title.unwrap_or_default()));
    }

    fn passage(&self) -> gtk::Box {
        let b = vertical(10);
        b.add_css_class("answer");
        self.body.append(&b);
        b
    }

    fn wait(&self, text: &str) {
        self.status.set_visible(!text.is_empty());
        self.status_text.set_label(text);
    }

    /// Draw what was written since the last time.
    pub fn draw(&self) {
        if self.stale.replace(false) && let Some((into, text)) = &*self.writing.borrow() {
            answer(into, text);
        }
    }

    pub fn event(self: &Rc<Self>, e: Event) {
        match e {
            Event::Queued => self.wait("Waiting for another task"),
            Event::Subject { .. } => {}
            Event::Thinking => self.wait("Working"),
            Event::Text { text } => {
                let mut writing = self.writing.borrow_mut();
                writing.get_or_insert_with(|| (self.passage(), String::new())).1.push_str(&text);
                self.stale.set(true);
                self.wait("Writing");
            }
            Event::TextEnd => {
                self.draw();
                if let Some((_, text)) = self.writing.take() {
                    self.last_text.replace(text);
                }
            }
            Event::ActionStarted { action, summary, diff, .. } => {
                self.add_action(action, &summary, diff.as_deref().map(printable).filter(|d| is_diff(d)));
                self.wait("Running");
            }
            Event::ActionFinished { action, ok, result, can_undo } => {
                self.finish_action(action, mark(if ok { "done" } else { "failed" }), can_undo);
                if !ok {
                    self.body.append(&label(&printable(&result), &["dim-label", "aside"]));
                }
            }
            Event::Notice { text } => self.body.append(&label(&printable(&text), &["notice"])),
            Event::Question(q) => {
                self.wait("");
                self.ask(q);
            }
            Event::Answered { verdict, .. } => {
                if let Some(q) = self.question.take() {
                    self.body.remove(&q.card);
                    // After a plain yes, the step that follows says enough.
                    if let Some(text) = understood(&verdict).filter(|_| verdict != "once") {
                        self.body.append(&label(&format!("{}. You said: {text}", q.summary), &["dim-label", "aside"]));
                    }
                }
                self.wait("Working");
            }
            Event::Password { .. } => self.wait("Waiting for your password. Hotrod never sees it."),
            Event::Finished { stop, answer: text } => {
                self.draw();
                self.writing.take();
                if let Some(q) = self.question.take() {
                    self.body.remove(&q.card);
                }
                // Normally it has been streamed already.
                if !text.trim().is_empty() && text.trim() != self.last_text.borrow().trim() {
                    answer(&self.passage(), &text);
                }
                self.wait("");
                self.ended(if stop == Stop::Error { "" } else { stop.name() });
            }
        }
    }

    pub fn fail(&self, text: &str) {
        self.wait("");
        self.body.append(&label(&printable(text), &["notice"]));
    }

    pub fn open_question(&self) -> Option<u64> {
        self.question.borrow().as_ref().map(|q| q.id)
    }

    /// Move to the buttons of the open question.
    pub fn focus_question(&self) -> bool {
        self.question.borrow().as_ref().is_some_and(|q| q.buttons.first().is_some_and(|(_, b)| b.grab_focus()))
    }

    /// Press a button by its key. Only counts while the buttons are selected, so that typing never approves anything.
    pub fn press(&self, key: char) -> bool {
        let button = self.question.borrow().as_ref().filter(|q| q.buttons.iter().any(|(_, b)| b.has_focus())).and_then(|q| q.buttons.iter().find(|(k, _)| *k == key).map(|(_, b)| b.clone()));
        button.inspect(|b| b.emit_clicked()).is_some()
    }

    fn add_action(self: &Rc<Self>, id: i64, summary: &str, diff: Option<String>) {
        let row = vertical(6);
        row.add_css_class("done");
        let line = horizontal(8);
        line.add_css_class("step");
        let mark = label(mark("running"), &["dim-label", "mark"]);
        mark.set_wrap(false);
        mark.set_valign(gtk::Align::Start);
        let text = label(&printable(&short(summary)), &["dim-label"]);
        text.set_hexpand(true);
        let undo = small(&gtk::Button::with_label("Undo"));
        undo.set_visible(false);
        let details = small(&gtk::ToggleButton::with_label("Details"));
        details.set_visible(false);
        for w in [mark.upcast_ref::<gtk::Widget>(), text.upcast_ref(), undo.upcast_ref(), details.upcast_ref()] {
            line.append(w);
        }
        row.append(&line);
        if let Some(d) = diff {
            row.append(&preview(&d, 220));
        }
        self.body.append(&row);

        let turn = Rc::downgrade(self);
        undo.connect_clicked(move |b| {
            if let Some(t) = turn.upgrade() && let Some(app) = t.app.upgrade() {
                b.set_sensitive(false);
                let b = b.clone();
                app.undo(id, move |done| match done {
                    // The app has marked it.
                    Ok(()) => {}
                    Err(e) => {
                        b.set_sensitive(true);
                        t.fail(&e);
                    }
                });
            }
        });
        let turn = Rc::downgrade(self);
        let shown: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();
        details.connect_toggled(move |b| {
            let Some(t) = turn.upgrade() else { return };
            let Some(app) = t.app.upgrade() else { return };
            // The line that was clicked stays where it is.
            app.stay();
            if let Some(w) = &*shown.borrow() {
                w.set_visible(b.is_active());
                return;
            }
            let (shown, t) = (shown.clone(), t.clone());
            app.output(id, move |text| {
                let w = preview(if text.trim().is_empty() { "(no output)" } else { &text }, 260);
                if let Some(a) = t.actions.borrow().get(&id).filter(|_| shown.borrow().is_none()) {
                    a.row.append(&w);
                    shown.replace(Some(w));
                }
            });
        });
        self.actions.borrow_mut().insert(id, Action { mark, undo, details, row });
    }

    /// It was undone, here or from the log.
    pub fn undone(&self, id: i64) {
        self.set_mark(id, mark("undone"));
        if let Some(a) = self.actions.borrow().get(&id) {
            a.undo.set_visible(false);
        }
    }

    fn set_mark(&self, id: i64, mark: &str) {
        if let Some(a) = self.actions.borrow().get(&id) {
            a.mark.set_label(mark);
        }
    }

    fn finish_action(&self, id: i64, mark: &str, can_undo: bool) {
        self.set_mark(id, mark);
        if let Some(a) = self.actions.borrow().get(&id) {
            a.undo.set_visible(can_undo);
            a.details.set_visible(true);
        }
    }

    fn ask(self: &Rc<Self>, q: Question) {
        let card = vertical(10);
        card.add_css_class("question");
        if q.risk >= Risk::Irreversible {
            card.add_css_class("grave");
        }
        if let Some(n) = &q.note {
            card.append(&label(&printable(n), &["notice"]));
        }
        card.append(&label(&printable(&short(&q.summary)), &["heading"]));
        card.append(&label(q.risk.label(), &["caption", "risk"]));
        if !q.preview.trim().is_empty() {
            card.append(&preview(&q.preview, 300));
        }
        let mut offers = vec![("Yes", 'y', Choice::Once)];
        if q.widest >= Scope::Task {
            offers.push(("Yes, for this subject", 's', Choice::Subject));
        }
        if q.widest == Scope::Always {
            offers.push(("Always", 'a', Choice::Always));
        }
        offers.push(("No", 'n', Choice::No));
        let row = horizontal(0);
        row.add_css_class("choices");
        row.set_halign(gtk::Align::Start);
        let mut buttons = Vec::new();
        for (name, key, choice) in offers {
            let content = horizontal(8);
            content.append(&label(name, &[]));
            content.append(&label(&key.to_string(), &["key"]));
            let b = gtk::Button::builder().child(&content).build();
            b.update_property(&[gtk::accessible::Property::Label(name)]);
            let (turn, id) = (Rc::downgrade(self), q.question);
            b.connect_clicked(move |b| {
                if let Some(t) = turn.upgrade() && let Some(app) = t.app.upgrade() {
                    if let Some(row) = b.parent() {
                        row.set_sensitive(false);
                    }
                    app.answer(t.task, id, String::new(), Some(choice));
                }
            });
            row.append(&b);
            buttons.push((key, b));
        }
        card.append(&row);
        if !q.covers.is_empty() {
            card.append(&label(&format!("A wider yes covers {}.", printable(&q.covers)), &["caption", "dim-label"]));
        }
        self.body.append(&card);
        self.question.replace(Some(Asked { id: q.question, card, summary: printable(&short(&q.summary)), buttons }));
    }
}
