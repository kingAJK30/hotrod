//! Everything Hotrod did, latest first.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::glib;
use gtk::prelude::*;
use hotrod_client::{Method, short, understood, when};
use hotrod_core::guard::printable;
use hotrod_core::store::LoggedAction;

use crate::app::App;
use crate::show::{clear, label, long_page, preview, small, sure};
use crate::turn::mark;

/// How much is fetched at a time.
const PAGE: usize = 50;

pub struct Log {
    pub scroll: gtk::ScrolledWindow,
    list: gtk::Box,
    earlier: gtk::Button,
    clear: gtk::Button,
    /// The earliest action shown.
    first: Cell<Option<i64>>,
    /// Counts openings, so that a late page does not end up in a newer list.
    opened: Cell<u32>,
    app: RefCell<Weak<App>>,
}

impl Log {
    pub fn new() -> Rc<Self> {
        let (scroll, inside) = long_page();
        let list = gtk::Box::new(gtk::Orientation::Vertical, 14);
        let earlier = gtk::Button::builder().label("Show earlier").halign(gtk::Align::Start).css_classes(["word"]).visible(false).build();
        let clear = gtk::Button::builder().label("Clear the log").halign(gtk::Align::Start).css_classes(["word"]).visible(false)
            .tooltip_text("Nothing done so far can be undone after this. The chat stays").build();
        [list.upcast_ref::<gtk::Widget>(), earlier.upcast_ref(), clear.upcast_ref()].into_iter().for_each(|w| inside.append(w));
        Rc::new(Self { scroll, list, earlier, clear, first: Cell::new(None), opened: Cell::new(0), app: RefCell::default() })
    }

    pub fn connect(self: &Rc<Self>, app: &Rc<App>) {
        self.app.replace(Rc::downgrade(app));
        let this = Rc::downgrade(self);
        self.earlier.connect_clicked(move |_| if let Some(this) = this.upgrade() { this.load() });
        let this = Rc::downgrade(self);
        sure(&self.clear, "Really clear it? This also ends undo", move || {
            let Some(this) = this.upgrade() else { return };
            let Some(app) = this.app.borrow().upgrade() else { return };
            glib::spawn_future_local(async move {
                match app.link.ask(async |c| c.tell(Method::DELETE, "actions", None::<&()>).await).await {
                    Ok(()) => {
                        this.open();
                        app.reload().await;
                    }
                    Err(e) => this.fail(&format!("{e:#}")),
                }
            });
        });
    }

    pub fn open(self: &Rc<Self>) {
        clear(&self.list);
        self.first.set(None);
        self.opened.set(self.opened.get() + 1);
        self.earlier.set_visible(false);
        self.scroll.vadjustment().set_value(0.0);
        self.load();
    }

    fn fail(&self, text: &str) {
        self.list.append(&label(&printable(text), &["notice"]));
    }

    fn load(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let (this, opened, first) = (self.clone(), self.opened.get(), self.first.get());
        self.earlier.set_sensitive(false);
        glib::spawn_future_local(async move {
            let before = first.map_or(String::new(), |id| format!("&before={id}"));
            let page = app.link.ask(async move |c| c.get::<Vec<LoggedAction>>(&format!("actions?limit={PAGE}{before}")).await).await;
            if this.opened.get() != opened {
                return;
            }
            this.earlier.set_sensitive(true);
            match page {
                Ok(page) => {
                    this.earlier.set_visible(page.len() == PAGE);
                    if let Some(a) = page.first() {
                        this.first.set(Some(a.id));
                    }
                    this.clear.set_visible(this.first.get().is_some());
                    if this.first.get().is_none() {
                        this.list.append(&label("Nothing yet. Everything Hotrod does is listed here, with your answers.", &["dim-label"]));
                    }
                    page.iter().rev().for_each(|a| this.list.append(&row(&app, a)));
                }
                Err(e) => this.fail(&format!("{e:#}")),
            }
        });
    }
}

fn row(app: &Rc<App>, a: &LoggedAction) -> gtk::Box {
    let all = gtk::Box::new(gtk::Orientation::Vertical, 3);
    all.add_css_class("done");
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.add_css_class("step");
    let sign = label(mark(&a.status), &["dim-label", "mark"]);
    sign.set_wrap(false);
    sign.set_valign(gtk::Align::Start);
    let text = label(&printable(&short(&a.summary)), &[]);
    text.set_hexpand(true);
    let undo = small(&gtk::Button::with_label("Undo"));
    undo.set_visible(a.can_undo);
    let chat = small(&gtk::Button::with_label("In the chat"));
    let details = small(&gtk::ToggleButton::with_label("Details"));
    for w in [sign.upcast_ref::<gtk::Widget>(), text.upcast_ref(), undo.upcast_ref(), chat.upcast_ref(), details.upcast_ref()] {
        line.append(w);
    }
    all.append(&line);

    let mut about = vec![when(a.created), if a.status == "undone" { "undone" } else { a.risk.label() }.to_owned()];
    if !["done", "undone"].contains(&a.status.as_str()) {
        about.push(a.status.clone());
    }
    about.extend(a.approvals.iter().map(|(reply, verdict)| match (reply.is_empty() || reply == "(button)", understood(verdict)) {
        (true, Some(v)) => format!("you chose: {v}"),
        (true, None) => format!("allowed by {verdict}"),
        (false, v) => format!("you said \"{reply}\", read as: {}", v.unwrap_or("unclear")),
    }));
    let about = label(&printable(&about.join(", ")), &["caption", "dim-label", "aside"]);
    all.append(&about);

    let (id, task, risk) = (a.id, a.task, a.risk.label());
    let weak = Rc::downgrade(app);
    chat.connect_clicked(move |_| if let Some(app) = weak.upgrade() { app.jump(task) });
    let (weak, below) = (Rc::downgrade(app), all.clone());
    undo.connect_clicked(move |b| {
        let Some(app) = weak.upgrade() else { return };
        b.set_sensitive(false);
        let (b, sign, about, below) = (b.clone(), sign.clone(), about.clone(), below.clone());
        app.undo(id, move |done| match done {
            Ok(()) => {
                b.set_visible(false);
                sign.set_label(mark("undone"));
                about.set_label(&about.label().replacen(risk, "undone", 1));
            }
            Err(e) => {
                b.set_sensitive(true);
                below.append(&label(&printable(&e), &["notice"]));
            }
        });
    });
    let (weak, below) = (Rc::downgrade(app), all.downgrade());
    let shown: Rc<RefCell<Option<gtk::Widget>>> = Rc::default();
    details.connect_toggled(move |b| {
        if let Some(w) = &*shown.borrow() {
            return w.set_visible(b.is_active());
        }
        let Some(app) = weak.upgrade() else { return };
        let (shown, below) = (shown.clone(), below.clone());
        app.output(id, move |text| {
            if let Some(below) = below.upgrade().filter(|_| shown.borrow().is_none()) {
                let w = preview(if text.trim().is_empty() { "(no output)" } else { &text }, 260);
                below.append(&w);
                shown.replace(Some(w));
            }
        });
    });
    all
}
