//! The list of subjects, and searching everything that was said.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use hotrod_client::{Method, encoded, when};
use hotrod_core::api::NewTitle;
use hotrod_core::guard::printable;
use hotrod_core::store::{Subject, Turn};

use crate::app::App;
use crate::show::label;

pub struct Bookmarks {
    pub widget: gtk::Box,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    scroll: gtk::ScrolledWindow,
    /// The task each row leads to.
    places: RefCell<Vec<Option<i64>>>,
    /// Counts searches, so that a late result does not replace a newer one.
    asked: Cell<u32>,
    app: RefCell<Weak<App>>,
}

impl Bookmarks {
    pub fn new() -> Rc<Self> {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 10);
        widget.set_margin_top(14);
        widget.set_margin_bottom(14);
        widget.set_margin_start(14);
        widget.set_margin_end(14);
        let search = gtk::SearchEntry::builder().placeholder_text("Search everything you talked about").search_delay(200).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["bookmarks"]).build();
        let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
        widget.append(&search);
        widget.append(&scroll);
        Rc::new(Self { widget, search, list, scroll, places: RefCell::default(), asked: Cell::new(0), app: RefCell::default() })
    }

    pub fn set_height(&self, most: i32) {
        self.scroll.set_max_content_height(most);
    }

    pub fn connect(self: &Rc<Self>, app: &Rc<App>) {
        self.app.replace(Rc::downgrade(app));
        let this = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| if let Some(this) = this.upgrade() { this.fill() });
        // Enter takes the first result, and Down goes into the list.
        let this = Rc::downgrade(self);
        self.search.connect_activate(move |_| if let Some(this) = this.upgrade() { this.choose(0) });
        // Escape is handled by the window.
        self.search.connect_stop_search(|_| {});
        let this = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| if let Some(this) = this.upgrade() { this.choose(row.index() as usize) });
    }

    fn choose(&self, row: usize) {
        let place = self.places.borrow().get(row).copied().flatten();
        if let (Some(task), Some(app)) = (place, self.app.borrow().upgrade()) {
            app.jump(task);
        }
    }

    pub fn open(self: &Rc<Self>, _: &Rc<App>) {
        self.search.set_text("");
        self.search.grab_focus();
        self.fill();
    }

    fn row(&self, widget: &impl IsA<gtk::Widget>, place: Option<i64>) {
        let row = gtk::ListBoxRow::builder().child(widget).activatable(place.is_some()).build();
        self.list.append(&row);
        self.places.borrow_mut().push(place);
    }

    fn fill(self: &Rc<Self>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        self.asked.set(self.asked.get() + 1);
        let (asked, words) = (self.asked.get(), self.search.text().trim().to_lowercase());
        let this = self.clone();
        glib::spawn_future_local(async move {
            let subjects = app.link.ask(async |c| c.get::<Vec<Subject>>("subjects").await).await;
            let query = encoded(&words);
            let found = if words.is_empty() { Ok(Vec::new()) } else { app.link.ask(async move |c| c.get::<Vec<Turn>>(&format!("chat/search?q={query}")).await).await };
            if this.asked.get() != asked {
                return;
            }
            this.list.remove_all();
            this.places.borrow_mut().clear();
            match (subjects, found) {
                (Ok(subjects), Ok(found)) => {
                    let fits = |s: &&Subject| words.split_whitespace().all(|w| s.title.to_lowercase().contains(w));
                    subjects.iter().filter(fits).for_each(|s| this.row(&this.bookmark(&app, s), Some(s.first)));
                    for t in found.iter().take(20) {
                        this.row(&message(t, &subjects), Some(t.task));
                    }
                    if this.places.borrow().is_empty() {
                        this.row(&label(if words.is_empty() { "No bookmarks yet. Hotrod sets one for each thing you talk about." } else { "Nothing found." }, &["dim-label"]), None);
                    }
                }
                (Err(e), _) | (_, Err(e)) => this.row(&label(&printable(&format!("{e:#}")), &["notice"]), None),
            }
        });
    }

    fn bookmark(self: &Rc<Self>, app: &Rc<App>, s: &Subject) -> gtk::Widget {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.set_hexpand(true);
        names.append(&label(&printable(&s.title), &["heading"]));
        names.append(&label(&when(s.used), &["caption", "dim-label"]));
        line.append(&names);

        let go_on = gtk::Button::builder().label("Continue").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let (a, id, title) = (Rc::downgrade(app), s.id, s.title.clone());
        go_on.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.go_on_with(Some((id, &title)));
                app.show_chat();
            }
        });
        line.append(&go_on);

        // A second row of controls instead of a menu, since a menu could end up outside the overlay.
        let more = gtk::ToggleButton::builder().icon_name("view-more-symbolic").tooltip_text("Rename or remove").valign(gtk::Align::Center).css_classes(["flat", "circular"]).build();
        line.append(&more);
        let all = gtk::Box::new(gtk::Orientation::Vertical, 8);
        all.append(&line);
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tools.add_css_class("tools");
        let name = gtk::Entry::builder().text(&s.title).hexpand(true).tooltip_text("Enter renames it").build();
        let remove = gtk::Button::builder().label("Remove bookmark").tooltip_text("What was said joins the subject before it").css_classes(["flat"]).build();
        let delete = gtk::Button::builder().label("Delete").tooltip_text("Also delete what was said and done").css_classes(["flat"]).build();
        [name.upcast_ref::<gtk::Widget>(), remove.upcast_ref(), delete.upcast_ref()].into_iter().for_each(|w| tools.append(w));
        let tools = gtk::Revealer::builder().child(&tools).build();
        all.append(&tools);
        more.connect_toggled(move |m| tools.set_reveal_child(m.is_active()));

        let this = Rc::downgrade(self);
        name.connect_activate(move |n| {
            let title = n.text().trim().to_owned();
            if let Some(this) = this.upgrade().filter(|_| !title.is_empty()) {
                this.change(Method::PUT, format!("subjects/{id}"), Some(NewTitle { title }));
            }
        });
        let this = Rc::downgrade(self);
        remove.connect_clicked(move |_| if let Some(this) = this.upgrade() { this.change(Method::POST, format!("subjects/{id}/join"), None) });
        let this = Rc::downgrade(self);
        delete.connect_clicked(move |b| {
            // It cannot be undone, so it takes a second click.
            if b.has_css_class("destructive-action") {
                if let Some(this) = this.upgrade() {
                    this.change(Method::DELETE, format!("subjects/{id}"), None);
                }
            } else {
                b.remove_css_class("flat");
                b.add_css_class("destructive-action");
                b.set_label("Really delete?");
            }
        });
        all.upcast()
    }

    fn change(self: &Rc<Self>, method: Method, path: String, body: Option<NewTitle>) {
        let Some(app) = self.app.borrow().upgrade() else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            match app.link.ask(async move |c| c.tell(method, &path, body.as_ref()).await).await {
                Ok(()) => {
                    this.fill();
                    app.reload().await;
                }
                Err(e) => this.row(&label(&printable(&format!("{e:#}")), &["notice"]), None),
            }
        });
    }
}

fn message(t: &Turn, subjects: &[Subject]) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let line = |text: &str, classes: &[&str]| {
        let l = label(&printable(text).split_whitespace().collect::<Vec<_>>().join(" "), classes);
        l.set_wrap(false);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l
    };
    b.append(&line(&t.prompt, &[]));
    if let Some(a) = t.answer.as_deref().filter(|a| !a.is_empty()) {
        b.append(&line(a, &["dim-label"]));
    }
    let subject = subjects.iter().find(|s| s.id == t.subject).map_or("", |s| s.title.as_str());
    b.append(&line(&format!("{subject}, {}", when(t.created)), &["caption", "dim-label"]));
    b.upcast()
}
