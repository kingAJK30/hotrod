//! Settings, and what Hotrod keeps: standing rules, memories, projects and the activity history.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use anyhow::Result;
use gtk::glib;
use gtk::prelude::*;
use hotrod_client::Method;
use hotrod_core::api::{History, NewFact, NewSettings, Recording, Settings, Status};
use hotrod_core::guard::printable;
use hotrod_core::store::{Memory, Rule, Setup};

use crate::app::App;
use crate::help::problems;
use crate::show::{clear, label, long_page, section, small, sure};

pub struct SettingsPage {
    pub widget: gtk::Box,
    scroll: gtk::ScrolledWindow,
    status: gtk::Label,
    /// From the settings file. Changing these restarts the service.
    config: gtk::Box,
    /// From the database. These change at once.
    kept: gtk::Box,
    /// Shows up once there is something to save.
    apply: gtk::Box,
    apply_text: gtk::Label,
    save: gtk::Button,
    new: RefCell<NewSettings>,
    /// Counts openings, so that late answers do not end up in a newer page.
    opened: Cell<u32>,
    app: RefCell<Weak<App>>,
}

/// Everything in the database that is shown here.
struct Kept {
    history: History,
    rules: Vec<Rule>,
    memories: Vec<Memory>,
    projects: Vec<Setup>,
}

fn vertical(space: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, space)
}

fn dim(text: &str) -> gtk::Label {
    label(text, &["dim-label"])
}

/// Text with a button behind it.
fn entry(text: &str, below: &str, button: &gtk::Button) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.add_css_class("step");
    let names = vertical(1);
    names.set_hexpand(true);
    names.append(&label(&printable(text), &[]));
    if !below.is_empty() {
        names.append(&label(&printable(below), &["caption", "dim-label"]));
    }
    line.append(&names);
    line.append(&small(button));
    line
}

fn check(text: &str, on: bool) -> gtk::CheckButton {
    gtk::CheckButton::builder().child(&label(text, &[])).active(on).build()
}

/// The latest state of a list of apps and projects, most used first.
fn totals(h: &History) -> Vec<(i64, String)> {
    let mut all: Vec<(i64, String)> = Vec::new();
    for a in &h.activity {
        let name = if a.project.is_empty() { a.app.clone() } else { format!("{} in {}", a.app, a.project) };
        match all.iter_mut().find(|(_, n)| *n == name) {
            Some((s, _)) => *s += a.seconds,
            None => all.push((a.seconds, name)),
        }
    }
    all.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    all
}

impl SettingsPage {
    pub fn new() -> Rc<Self> {
        let widget = vertical(0);
        let (scroll, inside) = long_page();
        scroll.set_vexpand(true);
        let status = dim("");
        let (config, kept) = (vertical(16), vertical(16));
        [status.upcast_ref::<gtk::Widget>(), config.upcast_ref(), kept.upcast_ref()].into_iter().for_each(|w| inside.append(w));
        widget.append(&scroll);
        let apply = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        apply.add_css_class("apply");
        apply.set_visible(false);
        let apply_text = label("", &[]);
        apply_text.set_hexpand(true);
        // A long message wraps instead of widening the panel.
        apply_text.set_max_width_chars(1);
        let save = gtk::Button::builder().label("Save").valign(gtk::Align::Center).css_classes(["word"]).build();
        apply.append(&apply_text);
        apply.append(&save);
        widget.append(&apply);
        Rc::new(Self { widget, scroll, status, config, kept, apply, apply_text, save, new: RefCell::default(), opened: Cell::new(0), app: RefCell::default() })
    }

    pub fn set_height(&self, most: i32) {
        self.scroll.set_max_content_height(most);
    }

    pub fn connect(self: &Rc<Self>, app: &Rc<App>) {
        self.app.replace(Rc::downgrade(app));
        let this = Rc::downgrade(self);
        self.save.connect_clicked(move |_| if let Some(this) = this.upgrade() { this.save() });
    }

    pub fn open(self: &Rc<Self>) {
        self.scroll.vadjustment().set_value(0.0);
        self.fill();
    }

    fn fill(self: &Rc<Self>) {
        self.new.take();
        self.apply.set_visible(false);
        self.opened.set(self.opened.get() + 1);
        clear(&self.config);
        clear(&self.kept);
        self.fill_status();
        self.fill_config();
        self.fill_kept();
    }

    /// Takes a moment, since it asks the model server.
    fn fill_status(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let (this, opened) = (self.clone(), self.opened.get());
        self.status.set_label("Checking...");
        glib::spawn_future_local(async move {
            let text = match app.link.ask(async |c| c.get::<Status>("status").await).await {
                Ok(s) => {
                    let mut lines = problems(&s);
                    if lines.is_empty() {
                        lines.push(format!("Hotrod {} is ready.", s.version));
                    }
                    if let Some(p) = &s.meaning_problem {
                        lines.push(format!("Files are found by name and text, but not by meaning: {p}."));
                    }
                    if s.desktop.is_none() {
                        lines.push("On this desktop Hotrod can open apps, but not see or place windows.".into());
                    }
                    lines.join("\n")
                }
                Err(e) => format!("{e:#}"),
            };
            if this.opened.get() == opened {
                this.status.set_label(&printable(&text));
            }
        });
    }

    fn fill_config(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let (this, opened) = (self.clone(), self.opened.get());
        glib::spawn_future_local(async move {
            let settings = app.link.ask(async |c| c.get::<Settings>("settings").await).await;
            if this.opened.get() != opened {
                return;
            }
            match settings {
                Ok(s) => this.show_config(&s),
                Err(e) => this.config.append(&label(&printable(&format!("{e:#}")), &["notice"])),
            }
        });
    }

    /// Note a change, to be saved with the others.
    fn note(&self, change: impl FnOnce(&mut NewSettings)) {
        change(&mut self.new.borrow_mut());
        self.apply_text.set_label("Hotrod restarts to use this, which takes a moment.");
        self.apply.set_visible(true);
    }

    fn show_config(self: &Rc<Self>, s: &Settings) {
        clear(&self.config);
        // Said once at the top, and the controls below only show how things are.
        if let Some(why) = &s.fixed {
            self.config.append(&label(&printable(why), &["notice"]));
        }
        let changes = vertical(16);
        changes.set_sensitive(s.fixed.is_none());
        self.config.append(&changes);

        let model = section(&changes, "Model");
        // Those that only compare texts cannot talk.
        let mut names: Vec<&String> = s.models.iter().filter(|m| **m == s.model || !m.contains("embed")).collect();
        if !names.contains(&&s.model) {
            names.insert(0, &s.model);
        }
        let mut group: Option<gtk::CheckButton> = None;
        for name in names {
            let missing = !s.models.contains(name);
            let b = check(&if missing { format!("{} (not on the model server)", printable(name)) } else { printable(name) }, *name == s.model);
            b.set_group(group.as_ref());
            group.get_or_insert_with(|| b.clone());
            let (this, name) = (Rc::downgrade(self), name.clone());
            b.connect_toggled(move |b| if let Some(this) = this.upgrade().filter(|_| b.is_active()) { this.note(|n| n.model = Some(name.clone())) });
            model.append(&b);
        }
        model.append(&label("Hotrod was tested with gemma4:12b. Others may do worse.", &["caption", "dim-label"]));

        let look = section(&changes, "What it may look at");
        let contents = check("Index the text in my documents, to find them by what they say", s.contents);
        let this = Rc::downgrade(self);
        contents.connect_toggled(move |b| if let Some(this) = this.upgrade() { this.note(|n| n.contents = Some(b.is_active())) });
        look.append(&contents);
        let search = check("Search its list of websites, after asking", s.search);
        let this = Rc::downgrade(self);
        search.connect_toggled(move |b| if let Some(this) = this.upgrade() { this.note(|n| n.search = Some(b.is_active())) });
        look.append(&search);

        let hidden = section(&changes, "Hidden places");
        hidden.append(&dim("Hotrod never sees keys, passwords or browser data. Add more it should not see:"));
        let list = vertical(4);
        hidden.append(&list);
        let all = Rc::new(RefCell::new(s.hidden.clone()));
        self.show_hidden(&list, &all);
        let add = gtk::Entry::builder().placeholder_text("A folder or file, such as Documents/private. Enter adds it").build();
        let this = Rc::downgrade(self);
        add.connect_activate(move |e| {
            let place = e.text().trim().to_owned();
            let Some(this) = this.upgrade().filter(|_| !place.is_empty()) else { return };
            e.set_text("");
            if !all.borrow().contains(&place) {
                all.borrow_mut().push(place);
            }
            this.show_hidden(&list, &all);
            this.note(|n| n.hidden = Some(all.borrow().clone()));
        });
        hidden.append(&add);
        self.config.append(&label(&format!("More settings are in {}.", printable(&s.file)), &["caption", "dim-label"]));
    }

    fn show_hidden(self: &Rc<Self>, list: &gtk::Box, all: &Rc<RefCell<Vec<String>>>) {
        clear(list);
        for place in all.borrow().iter() {
            let b = gtk::Button::with_label("Remove");
            let (this, weak, all, gone) = (Rc::downgrade(self), list.downgrade(), all.clone(), place.clone());
            b.connect_clicked(move |_| {
                let (Some(this), Some(list)) = (this.upgrade(), weak.upgrade()) else { return };
                all.borrow_mut().retain(|p| *p != gone);
                this.note(|n| n.hidden = Some(all.borrow().clone()));
                // The button is part of the list, so it goes once its click is over.
                let all = all.clone();
                glib::idle_add_local_once(move || this.show_hidden(&list, &all));
            });
            list.append(&entry(place, "", &b));
        }
    }

    fn save(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let (this, opened) = (self.clone(), self.opened.get());
        let new = self.new.borrow().clone();
        self.widget.set_sensitive(false);
        self.apply_text.set_label("Saving...");
        glib::spawn_future_local(async move {
            let saved = app.link.ask(async move |c| c.tell(Method::PUT, "settings", Some(&new)).await).await;
            let back = match saved {
                Ok(()) => returned(&app).await,
                Err(e) => Err(e),
            };
            this.widget.set_sensitive(true);
            if this.opened.get() != opened {
                return;
            }
            match back {
                Ok(()) => {
                    this.fill();
                    app.focus_tab("settings");
                }
                // What was changed is still there, to be corrected.
                Err(e) => {
                    this.apply_text.set_label(&printable(&format!("{e:#}")));
                    this.save.grab_focus();
                }
            }
        });
    }

    fn fill_kept(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let (this, opened) = (self.clone(), self.opened.get());
        glib::spawn_future_local(async move {
            let kept = app.link.ask(async |c| {
                Ok(Kept { history: c.get("activity").await?, rules: c.get("rules").await?, memories: c.get("memory").await?, projects: c.get("setups").await? })
            }).await;
            if this.opened.get() != opened {
                return;
            }
            match kept {
                Ok(k) => this.show_kept(&k),
                // The part above says so already.
                Err(_) => clear(&this.kept),
            }
        });
    }

    fn show_kept(self: &Rc<Self>, k: &Kept) {
        clear(&self.kept);
        let rules = section(&self.kept, "Always allowed");
        if k.rules.is_empty() {
            rules.append(&dim("Nothing. What you answer with \"always\" is listed here."));
        }
        for r in &k.rules {
            rules.append(&entry(&r.summary, "", &self.remover("Remove", format!("rules/{}", r.id))));
        }

        let memory = section(&self.kept, "Remembered");
        if k.memories.is_empty() {
            memory.append(&dim("Nothing. Say \"remember that...\" to change that."));
        }
        for m in &k.memories {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.add_css_class("step");
            let fact = gtk::Entry::builder().text(printable(&m.fact)).hexpand(true).tooltip_text(format!("Enter changes it. It comes from \"{}\"", printable(&m.origin))).build();
            let (this, id) = (Rc::downgrade(self), m.id);
            fact.connect_activate(move |e| {
                let fact = e.text().trim().to_owned();
                if let Some(this) = this.upgrade().filter(|_| !fact.is_empty()) {
                    this.change(Method::PUT, format!("memory/{id}"), Some(NewFact { fact }));
                }
            });
            line.append(&fact);
            line.append(&small(&self.remover("Forget", format!("memory/{id}"))));
            memory.append(&line);
        }

        if !k.projects.is_empty() {
            let projects = section(&self.kept, "How projects open");
            for p in &k.projects {
                let apps: Vec<&str> = p.places.iter().map(|p| p.app.as_str()).collect();
                projects.append(&entry(&p.project.display().to_string(), &apps.join(", "), &self.remover("Forget", format!("setups/{}", p.id))));
            }
        }

        let history = section(&self.kept, "Apps and projects you use");
        let on = check("Note which are in front and for how long, to guess how to open a project. Never titles or contents, and only for 14 days", k.history.recording);
        let this = Rc::downgrade(self);
        on.connect_toggled(move |b| if let Some(this) = this.upgrade() { this.change(Method::PUT, "activity".into(), Some(Recording { recording: b.is_active() })) });
        history.append(&on);
        let used = totals(&k.history);
        if !used.is_empty() {
            let lines: Vec<String> = used.iter().take(8).map(|(s, name)| format!("{:>3}h {:02}m  {name}", s / 3600, s % 3600 / 60)).collect();
            history.append(&dim(&printable(&lines.join("\n"))));
            let clear = gtk::Button::builder().label("Clear this history").halign(gtk::Align::Start).css_classes(["word"]).build();
            self.on_sure(&clear, "Really clear it?", "activity");
            history.append(&clear);
        }

        let chat = section(&self.kept, "The chat");
        let delete = gtk::Button::builder().label("Delete the whole chat").halign(gtk::Align::Start).css_classes(["word"]).build();
        self.on_sure(&delete, "Really delete it? The log and undo go too", "chat");
        chat.append(&delete);
    }

    fn on_sure(self: &Rc<Self>, b: &gtk::Button, question: &'static str, path: &'static str) {
        let this = Rc::downgrade(self);
        sure(b, question, move || if let Some(this) = this.upgrade() { this.change(Method::DELETE, path.into(), None::<()>) });
    }

    fn remover(self: &Rc<Self>, name: &str, path: String) -> gtk::Button {
        let b = gtk::Button::with_label(name);
        let this = Rc::downgrade(self);
        b.connect_clicked(move |_| if let Some(this) = this.upgrade() { this.change(Method::DELETE, path.clone(), None::<()>) });
        b
    }

    /// Change something in the database, which leaves unsaved settings alone.
    fn change(self: &Rc<Self>, method: Method, path: String, body: Option<impl serde::Serialize + Send + Sync + 'static>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let this = self.clone();
        let chat = path == "chat";
        glib::spawn_future_local(async move {
            match app.link.ask(async move |c| c.tell(method, &path, body.as_ref()).await).await {
                Ok(()) => {
                    this.fill_kept();
                    if chat {
                        app.reload().await;
                    }
                }
                Err(e) => this.kept.prepend(&label(&printable(&format!("{e:#}")), &["notice"])),
            }
        });
    }
}

/// Wait until the service has started again.
async fn returned(app: &Rc<App>) -> Result<()> {
    // The old one still answers for a moment.
    glib::timeout_future(Duration::from_millis(500)).await;
    let mut tries = 0;
    loop {
        match app.link.ask(async |c| c.get::<Settings>("settings").await).await {
            Ok(_) => return Ok(()),
            Err(e) if tries >= 40 => return Err(e),
            Err(_) => tries += 1,
        }
        glib::timeout_future(Duration::from_millis(250)).await;
    }
}
