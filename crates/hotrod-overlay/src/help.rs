//! What Hotrod is for and how to use it. Shown by itself as long as nothing was ever said.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::glib;
use gtk::prelude::*;
use hotrod_core::api::Status;
use hotrod_core::guard::printable;

use crate::app::App;
use crate::show::{clear, label, long_page, section};

const EXAMPLES: &[&str] = &[
    "What is using so much memory?",
    "There is no sound from my headset.",
    "Where is the essay about bees?",
    "The tests in ~/shop fail. Fix them.",
    "What is the latest PipeWire version?",
];

const KEYS: &[(&str, &str)] = &[
    ("Enter", "send. Shift+Enter starts a new line"),
    ("Esc", "back, or hide Hotrod. What it is doing goes on"),
    ("Tab", "to the buttons of a question"),
    ("Page Up", "read what was said before"),
    ("Ctrl+B", "bookmarks and search"),
    ("Ctrl+L", "everything Hotrod did"),
    ("Ctrl+,", "settings"),
    ("F1", "this page"),
];

pub struct Help {
    pub scroll: gtk::ScrolledWindow,
    problems: gtk::Box,
    asked: Cell<u32>,
    app: RefCell<Weak<App>>,
}

impl Help {
    pub fn new() -> Rc<Self> {
        let (scroll, inside) = long_page();
        inside.append(&label("Hotrod does things on your computer. Say what you want in your own words.", &["heading"]));
        let problems = gtk::Box::new(gtk::Orientation::Vertical, 8);
        problems.set_visible(false);
        inside.append(&problems);
        let this = Rc::new(Self { scroll, problems, asked: Cell::new(0), app: RefCell::default() });

        let examples = section(&inside, "Try");
        for text in EXAMPLES {
            let b = gtk::Button::builder().child(&label(text, &[])).halign(gtk::Align::Start).css_classes(["word"]).tooltip_text("Put this into the bar").build();
            let weak = Rc::downgrade(&this);
            b.connect_clicked(move |_| if let Some(app) = weak.upgrade().and_then(|t| t.app.borrow().upgrade()) { app.write(text) });
            examples.append(&b);
        }

        let asks = section(&inside, "When it asks");
        asks.append(&label("Looking around needs no permission. Before anything risky, Hotrod shows exactly what it wants to do and waits. Press a button, or answer in your own words: \"yes\", \"no\", or \"yes, but use the other folder\".", &[]));
        asks.append(&label("Most changes to files can be undone for 30 days. Root commands cannot, so read those with care.", &[]));

        let keys = section(&inside, "Keys");
        let grid = gtk::Grid::builder().column_spacing(18).row_spacing(5).build();
        for (y, (key, what)) in KEYS.iter().enumerate() {
            let k = label(key, &["accent"]);
            k.set_wrap(false);
            k.set_valign(gtk::Align::Start);
            grid.attach(&k, 0, y as i32, 1, 1);
            grid.attach(&label(what, &[]), 1, y as i32, 1, 1);
        }
        keys.append(&grid);
        this
    }

    pub fn connect(&self, app: &Rc<App>) {
        self.app.replace(Rc::downgrade(app));
    }

    /// Also says what keeps Hotrod from working, which is most likely right after installing it.
    pub fn open(self: &Rc<Self>) {
        self.scroll.vadjustment().set_value(0.0);
        let Some(app) = self.app.borrow().upgrade() else { return };
        self.asked.set(self.asked.get() + 1);
        let (this, asked) = (self.clone(), self.asked.get());
        glib::spawn_future_local(async move {
            let found = match app.link.ask(async |c| c.get::<Status>("status").await).await {
                Ok(s) => problems(&s),
                Err(e) => vec![format!("{e:#}")],
            };
            if this.asked.get() == asked {
                clear(&this.problems);
                found.iter().for_each(|p| this.problems.append(&label(&printable(p), &["notice"])));
                this.problems.set_visible(!found.is_empty());
            }
        });
    }
}

/// What the user should know about before relying on Hotrod.
pub fn problems(s: &Status) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = &s.model_problem {
        let get = if p.contains("does not have") { format!(". Get it with `ollama pull {}`, or choose another one in the settings", s.model) } else { String::new() };
        out.push(format!("Hotrod cannot think yet: {p}{get}."));
    }
    if !s.model_is_local {
        out.push(format!("The model {} is not on this computer, so your requests and the files Hotrod reads are sent there.", s.model));
    }
    if let Some(p) = &s.sandbox_problem {
        out.push(format!("Hotrod cannot run commands: {p}"));
    }
    out
}
