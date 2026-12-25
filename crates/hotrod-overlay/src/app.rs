//! The window, what is typed into it, and the chat.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use adw::prelude::*;
use anyhow::Result;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use hotrod_client::Method;
use hotrod_core::api::{Answer, NewSubject, NewTask, Started, UndoRequest, Undone};
use hotrod_core::guard::printable;
use hotrod_core::store::{self, Subject};
use hotrod_core::task::{Choice, Event};

use crate::bookmarks::Bookmarks;
use crate::help::Help;
use crate::link::Link;
use crate::log::Log;
use crate::settings::SettingsPage;
use crate::show::label;
use crate::turn::Turn;

const WIDTH: i32 = 720;
/// A longer message scrolls.
const INPUT_HEIGHT: i32 = 160;
/// How much of the chat is fetched at a time.
const PAGE: usize = 30;
/// A subject used within this time is shown when the overlay opens. Otherwise it opens as just the bar.
const RECENT: Duration = Duration::from_secs(3600);

/// The pages besides the chat, with their names and keys.
const PAGES: [(&str, &str, &str); 4] = [("bookmarks", "Bookmarks", "Ctrl+B"), ("log", "Done", "Ctrl+L"), ("settings", "Settings", "Ctrl+,"), ("help", "Help", "F1")];

pub struct App {
    pub link: Link,
    app: adw::Application,
    window: gtk::ApplicationWindow,
    /// Whether the desktop lets it lie over everything else.
    layered: bool,
    panel: gtk::Box,
    drawer: gtk::Revealer,
    /// Leads from one page to another.
    tabs: gtk::Box,
    pages: gtk::Stack,
    scroll: gtk::ScrolledWindow,
    chat: gtk::Box,
    input: gtk::TextView,
    hint: gtk::Label,
    chip: gtk::Box,
    chip_text: gtk::Label,
    stop: gtk::Button,
    bookmarks: Rc<Bookmarks>,
    log: Rc<Log>,
    settings: Rc<SettingsPage>,
    help: Rc<Help>,
    /// Whether the help came up by itself already.
    welcomed: Cell<bool>,
    turns: RefCell<Vec<Rc<Turn>>>,
    /// Names of the subjects, for the dividers.
    pub subjects: RefCell<Vec<Subject>>,
    running: RefCell<Vec<i64>>,
    /// The subject the next message goes on with.
    next: RefCell<Option<i64>>,
    /// Whether the view follows what is added at the end.
    follow: Cell<bool>,
    /// The height of the chat and of its view, when it last scrolled.
    size: Cell<(f64, f64)>,
    loading: Cell<bool>,
    /// It made room for something else, so it does not report the end of that task.
    made_room: Cell<bool>,
}

impl App {
    pub fn new(app: &adw::Application) -> Result<Rc<Self>> {
        let link = Link::new()?;
        let window = gtk::ApplicationWindow::builder().application(app).title("Hotrod").css_classes(["overlay"]).decorated(false).build();
        let layered = gtk4_layer_shell::is_supported();
        if layered {
            window.init_layer_shell();
            window.set_namespace(Some("hotrod"));
            window.set_layer(Layer::Overlay);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
            // It covers the screen and is clear outside the panel, so that a click beside it closes it.
            window.set_exclusive_zone(-1);
            [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right].into_iter().for_each(|e| window.set_anchor(e, true));
        } else {
            window.set_resizable(false);
        }

        let vertical = || gtk::Box::new(gtk::Orientation::Vertical, 0);
        let panel = vertical();
        panel.add_css_class("panel");
        panel.set_overflow(gtk::Overflow::Hidden);
        panel.set_size_request(WIDTH, -1);
        panel.set_halign(gtk::Align::Center);
        panel.set_valign(gtk::Align::Start);

        let chat = vertical();
        chat.set_spacing(22);
        chat.add_css_class("chat");
        let scroll = gtk::ScrolledWindow::builder().child(&chat).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
        let (bookmarks, log, settings, help) = (Bookmarks::new(), Log::new(), SettingsPage::new(), Help::new());
        let pages = gtk::Stack::builder().vhomogeneous(false).build();
        pages.add_named(&scroll, Some("chat"));
        pages.add_named(&bookmarks.widget, Some("bookmarks"));
        pages.add_named(&log.scroll, Some("log"));
        pages.add_named(&settings.widget, Some("settings"));
        pages.add_named(&help.scroll, Some("help"));
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tabs.add_css_class("tabs");
        let inside = vertical();
        inside.append(&tabs);
        inside.append(&pages);
        // The bar grows into the chat instead of jumping.
        let drawer = gtk::Revealer::builder().child(&inside).transition_duration(140).build();
        panel.append(&drawer);

        let chip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        chip.add_css_class("chip");
        chip.set_halign(gtk::Align::Start);
        chip.set_visible(false);
        let chip_text = label("", &["caption"]);
        chip_text.set_wrap(false);
        let chip_close = gtk::Button::builder().icon_name("window-close-symbolic").css_classes(["flat", "circular"]).tooltip_text("Do not go on with this").build();
        chip.append(&chip_text);
        chip.append(&chip_close);
        panel.append(&chip);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.add_css_class("input");
        let input = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).hexpand(true).build();
        input.update_property(&[gtk::accessible::Property::Label("Message to Hotrod")]);
        let hint = label("", &["hint"]);
        hint.set_can_target(false);
        hint.set_wrap(false);
        hint.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let field_scroll = gtk::ScrolledWindow::builder().child(&input).hscrollbar_policy(gtk::PolicyType::Never).vscrollbar_policy(gtk::PolicyType::External).valign(gtk::Align::Center).build();
        let field = gtk::Overlay::builder().child(&field_scroll).hexpand(true).valign(gtk::Align::Center).build();
        field.add_overlay(&hint);
        let stop = gtk::Button::builder().icon_name("media-playback-stop-symbolic").css_classes(["flat", "circular"]).tooltip_text("Stop").valign(gtk::Align::End).visible(false).build();
        let menu = gtk::Button::builder().icon_name("open-menu-symbolic").css_classes(["flat", "circular"]).tooltip_text("Bookmarks, everything done, settings and help (Ctrl+B)").valign(gtk::Align::End).build();
        [field.upcast_ref::<gtk::Widget>(), stop.upcast_ref(), menu.upcast_ref()].into_iter().for_each(|w| bar.append(w));
        bar.prepend(&label(">", &["marker"]));
        panel.append(&bar);
        window.set_child(Some(&panel));

        let this = Rc::new(Self {
            link, app: app.clone(), window, layered, panel, drawer, tabs, pages, scroll, chat, input, hint, chip, chip_text, stop, bookmarks, log, settings, help, welcomed: Cell::new(false), turns: RefCell::default(), subjects: RefCell::default(),
            running: RefCell::default(), next: RefCell::default(), follow: Cell::new(true), size: Cell::default(), loading: Cell::new(false), made_room: Cell::new(false),
        });
        this.bookmarks.connect(&this);
        this.log.connect(&this);
        this.settings.connect(&this);
        this.help.connect(&this);
        this.connect(&menu, &chip_close);
        this.update_hint();
        this.refresh();
        Ok(this)
    }

    fn connect(self: &Rc<Self>, menu: &gtk::Button, chip_close: &gtk::Button) {
        /// Run a method on the app from a signal, without keeping the app alive.
        macro_rules! app {
            (|$this:ident $(, $arg:tt)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                move |$($arg),*| { if let Some($this) = weak.upgrade() { $body } }
            }};
        }
        menu.connect_clicked(app!(|this, _| this.toggle_page("bookmarks")));
        for (page, name, key) in PAGES {
            let b = gtk::Button::builder().label(name).name(page).tooltip_text(key).css_classes(["word"]).build();
            b.connect_clicked(app!(|this, _| this.open_page(page)));
            self.tabs.append(&b);
        }
        let back = gtk::Button::builder().label("Back").tooltip_text("Esc").css_classes(["word"]).hexpand(true).halign(gtk::Align::End).build();
        back.connect_clicked(app!(|this, _| this.show_chat()));
        self.tabs.append(&back);
        chip_close.connect_clicked(app!(|this, _| this.go_on_with(None)));
        self.stop.connect_clicked(app!(|this, _| this.stop_tasks()));
        self.input.buffer().connect_changed(app!(|this, _| {
            this.update_hint();
            let weak = Rc::downgrade(&this);
            glib::idle_add_local_once(move || if let Some(this) = weak.upgrade() { this.fit_input() });
        }));
        // It scrolls to the cursor before it has grown, and would stay there.
        if let Some(b) = self.input.parent().and_downcast::<gtk::ScrolledWindow>() {
            b.vadjustment().connect_value_changed(app!(|this, a| {
                let end = this.input.iter_location(&this.input.buffer().end_iter());
                if a.value() > 0.0 && end.y() + end.height() <= INPUT_HEIGHT {
                    a.set_value(0.0);
                }
            }));
        }
        self.window.connect_close_request({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.hide();
                }
                glib::Propagation::Stop
            }
        });
        self.window.connect_realize(app!(|this, w| {
            if let Some(s) = w.surface() {
                let weak = Rc::downgrade(&this);
                s.connect_layout(move |_, _, height| if let Some(this) = weak.upgrade() { this.fit(height) });
            }
        }));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |c, key, _, state| weak.upgrade().map_or(glib::Propagation::Proceed, |this| this.key(c, key, state)));
        self.window.add_controller(keys);

        if self.layered {
            let click = gtk::GestureClick::new();
            click.connect_pressed(app!(|this, _, _, x, y| {
                let inside = this.panel.compute_bounds(&this.window).is_some_and(|b| b.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)));
                if !inside {
                    this.hide();
                }
            }));
            self.window.add_controller(click);
        }

        let at = self.scroll.vadjustment();
        at.connect_changed(app!(|this, _| if this.follow.get() { this.to_end() }));
        at.connect_value_changed(app!(|this, a| {
            // Growing also moves the end away, which is not the user scrolling up.
            let size = (a.upper(), a.page_size());
            if this.size.replace(size) == size {
                this.follow.set(a.value() + a.page_size() >= a.upper() - 40.0);
            }
            if !this.follow.get() && a.value() < 80.0 && a.upper() > a.page_size() + 80.0 {
                this.load_older(None);
            }
        }));
    }

    /// Do not follow what is added at the end for now.
    pub fn stay(&self) {
        self.follow.set(false);
    }

    /// Scroll to the end, once the new sizes are settled.
    fn to_end(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(this) = this.upgrade().filter(|t| t.follow.get()) {
                let a = this.scroll.vadjustment();
                a.set_value(a.upper() - a.page_size());
            }
        });
    }

    fn key(self: &Rc<Self>, c: &gtk::EventControllerKey, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let typing = self.input.has_focus();
        match key {
            gdk::Key::Escape if self.page() != "chat" => self.show_chat(),
            gdk::Key::Escape => self.hide(),
            gdk::Key::b if ctrl => self.toggle_page("bookmarks"),
            gdk::Key::l if ctrl => self.toggle_page("log"),
            gdk::Key::comma if ctrl => self.toggle_page("settings"),
            gdk::Key::F1 => self.toggle_page("help"),
            gdk::Key::f if ctrl => self.open_page("bookmarks"),
            gdk::Key::Return | gdk::Key::KP_Enter if typing && !state.contains(gdk::ModifierType::SHIFT_MASK) => self.enter(),
            // Straight to the buttons, past everything else in the chat. Pressing one is still a step of its own.
            gdk::Key::Tab if typing && self.typed().is_empty() && self.turns.borrow().iter().any(|t| t.open_question().is_some()) => {
                let turns = self.turns.borrow();
                if turns.iter().rev().any(|t| t.focus_question()) {
                    // It must be plain which button Enter would press.
                    self.window.set_focus_visible(true);
                }
            }
            _ if !ctrl && !typing && key.to_unicode().is_some_and(|k| self.press(k)) => {}
            gdk::Key::Up if typing && self.typed().is_empty() && !self.drawer.reveals_child() => self.show_chat(),
            gdk::Key::Page_Up | gdk::Key::Page_Down if typing => {
                let scroll = if self.page() == "help" { &self.help.scroll } else { &self.scroll };
                if self.page() != "help" {
                    self.show_chat();
                }
                let a = scroll.vadjustment();
                let step = a.page_size() * 0.8;
                a.set_value(a.value() + if key == gdk::Key::Page_Up { -step } else { step });
            }
            // Typing always lands in the bar, wherever the last click was.
            _ if !typing && ["chat", "help"].contains(&self.page().as_str()) && !ctrl && key.to_unicode().is_some_and(|c| !c.is_control() && c != ' ') => {
                self.input.grab_focus();
                c.forward(&self.input);
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn press(&self, key: char) -> bool {
        // Pressing answers the question, which changes the chat.
        let turns = self.turns.borrow().clone();
        turns.iter().any(|t| t.press(key))
    }

    /// Place the panel and limit it to the height of the screen.
    fn fit(&self, height: i32) {
        let height = if self.layered { height } else { self.screen_height() };
        let top = if self.layered { height * 14 / 100 } else { 0 };
        if self.panel.margin_top() != top {
            self.panel.set_margin_top(top);
        }
        let most = (height * 66 / 100).max(240);
        if self.scroll.max_content_height() != most {
            self.scroll.set_max_content_height(most);
            self.bookmarks.set_height(most);
            self.settings.set_height(most);
            self.log.scroll.set_max_content_height(most);
            self.help.scroll.set_max_content_height(most);
        }
    }

    /// Make the text box as tall as its text, up to a few lines.
    fn fit_input(&self) {
        let end = self.input.iter_location(&self.input.buffer().end_iter());
        if let Some(b) = self.input.parent().and_downcast::<gtk::ScrolledWindow>() {
            let height = (end.y() + end.height()).clamp(1, INPUT_HEIGHT);
            if b.min_content_height() != height {
                b.set_min_content_height(height);
            }
        }
    }

    fn screen_height(&self) -> i32 {
        let monitor = gdk::Display::default().and_then(|d| d.monitors().item(0)).and_downcast::<gdk::Monitor>();
        monitor.map_or(800, |m| m.geometry().height())
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.window.is_visible() { self.hide() } else { self.show() }
    }

    pub fn show(self: &Rc<Self>) {
        self.made_room.set(false);
        self.app.withdraw_notification("hotrod");
        if !self.layered {
            self.fit(0);
        }
        self.fit_input();
        self.follow.set(true);
        self.show_page("chat");
        self.drawer.set_reveal_child(self.is_recent());
        self.panel.add_css_class("opening");
        self.window.present();
        self.to_end();
        self.input.grab_focus();
        self.refresh();
    }

    pub fn hide(&self) {
        self.panel.remove_css_class("opening");
        self.window.set_visible(false);
    }

    /// Whether there is something to come back to.
    fn is_recent(&self) -> bool {
        let used = self.subjects.borrow().first().map_or(0, |s| s.used);
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        !self.running.borrow().is_empty() || (now - used < RECENT.as_secs() as i64 && !self.turns.borrow().is_empty())
    }

    /// The page that is open. Just the bar counts as the chat.
    fn page(&self) -> String {
        self.pages.visible_child_name().filter(|_| self.drawer.reveals_child()).map_or("chat".into(), Into::into)
    }

    fn show_page(&self, name: &str) {
        self.pages.set_visible_child_name(name);
        // The help is there to be tried out.
        self.input.parent().and_then(|p| p.ancestor(gtk::Box::static_type())).inspect(|bar| bar.set_visible(["chat", "help"].contains(&name)));
        self.tabs.set_visible(name != "chat");
        let mut tab = self.tabs.first_child();
        while let Some(t) = tab {
            if t.widget_name() == name { t.add_css_class("current") } else { t.remove_css_class("current") }
            tab = t.next_sibling();
        }
        self.chip.set_visible(name == "chat" && self.next.borrow().is_some());
    }

    pub fn show_chat(&self) {
        self.show_page("chat");
        self.drawer.set_reveal_child(!self.turns.borrow().is_empty());
        self.input.grab_focus();
    }

    fn toggle_page(self: &Rc<Self>, name: &str) {
        if self.page() == name { self.show_chat() } else { self.open_page(name) }
    }

    fn open_page(self: &Rc<Self>, name: &str) {
        self.show_page(name);
        self.drawer.set_reveal_child(true);
        // Otherwise the first tab would have it, and Enter would go to that page.
        self.focus_tab(name);
        match name {
            "bookmarks" => self.bookmarks.open(),
            "log" => self.log.open(),
            "settings" => self.settings.open(),
            _ => {
                self.help.open();
                self.input.grab_focus();
            }
        }
    }

    pub fn focus_tab(&self, name: &str) {
        let mut tab = self.tabs.first_child();
        while let Some(t) = tab {
            if t.widget_name() == name {
                t.grab_focus();
                return;
            }
            tab = t.next_sibling();
        }
    }

    /// Put text into the bar, for the user to change or send.
    pub fn write(&self, text: &str) {
        self.input.buffer().set_text(text);
        self.input.grab_focus();
    }

    fn typed(&self) -> String {
        let b = self.input.buffer();
        b.text(&b.start_iter(), &b.end_iter(), false).trim().to_owned()
    }

    /// The question that typed words answer. Only the last thing in the chat counts: an older question would swallow
    /// a message that is plainly about something else. Its buttons still work.
    fn question(&self) -> Option<(i64, u64)> {
        if self.next.borrow().is_some() {
            return None;
        }
        self.turns.borrow().last().and_then(|t| Some((t.task, t.open_question()?)))
    }

    pub fn update_hint(&self) {
        let b = self.input.buffer();
        self.hint.set_visible(b.char_count() == 0);
        self.hint.set_label(if self.question().is_some() { "Answer, or say what to change. Tab goes to the buttons" } else { "Ask Hotrod anything" });
        self.stop.set_visible(!self.running.borrow().is_empty());
    }

    fn enter(self: &Rc<Self>) {
        let text = self.typed();
        if text.is_empty() {
            return;
        }
        self.input.buffer().set_text("");
        match self.question() {
            Some((task, question)) => self.answer(task, question, text, None),
            None => self.send(text),
        }
    }

    fn send(self: &Rc<Self>, text: String) {
        let this = self.clone();
        let subject = self.next.borrow().to_owned();
        glib::spawn_future_local(async move {
            let new = NewTask { text: text.clone(), subject, new_subject: false };
            let started = this.link.ask(async move |c| Ok(c.send(Method::POST, "tasks", Some(&new)).await?.json::<Started>().await?)).await;
            this.follow.set(true);
            match started {
                Ok(s) => {
                    this.go_on_with(None);
                    if !this.has(s.task) {
                        this.add_running(s.task, &text);
                    }
                    this.show_chat();
                }
                Err(e) => {
                    // Nothing the user wrote is lost.
                    this.input.buffer().set_text(&text);
                    this.say(&format!("{e:#}"));
                }
            }
        });
    }

    /// Something the overlay itself has to say.
    pub fn say(&self, text: &str) {
        let l = label(&printable(text), &["notice"]);
        self.chat.append(&l);
        self.show_page("chat");
        self.drawer.set_reveal_child(true);
        self.input.grab_focus();
        let chat = self.chat.clone();
        glib::timeout_add_local_once(Duration::from_secs(20), move || {
            if l.parent().as_ref() == Some(chat.upcast_ref()) {
                chat.remove(&l);
            }
        });
    }

    pub fn answer(self: &Rc<Self>, task: i64, question: u64, text: String, choice: Option<Choice>) {
        let this = self.clone();
        self.input.grab_focus();
        glib::spawn_future_local(async move {
            let a = Answer { question, text, choice };
            if let Err(e) = this.link.ask(async move |c| c.tell(Method::POST, &format!("tasks/{task}/reply"), Some(&a)).await).await {
                this.say(&format!("{e:#}"));
            }
        });
    }

    fn stop_tasks(self: &Rc<Self>) {
        for task in self.running.borrow().clone() {
            let this = self.clone();
            glib::spawn_future_local(async move {
                if let Err(e) = this.link.ask(async move |c| c.tell(Method::POST, &format!("tasks/{task}/cancel"), None::<&()>).await).await {
                    this.say(&format!("{e:#}"));
                }
            });
        }
    }

    pub fn undo(self: &Rc<Self>, action: i64, then: impl FnOnce(Result<(), String>) + 'static) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let done = this.link.ask(async move |c| Ok(c.send(Method::POST, "undo", Some(&UndoRequest { action: Some(action) })).await?.json::<Undone>().await?)).await;
            if done.is_ok() {
                this.turns.borrow().iter().for_each(|t| t.undone(action));
            }
            then(done.map(drop).map_err(|e| format!("{e:#}")));
        });
    }

    pub fn output(self: &Rc<Self>, action: i64, then: impl FnOnce(String) + 'static) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let text = this.link.ask(async move |c| Ok(c.send(Method::GET, &format!("actions/{action}"), None::<&()>).await?.text().await?)).await;
            then(text.unwrap_or_else(|e| format!("{e:#}")));
        });
    }

    /// Choose what the next message is about, or leave it open.
    pub fn go_on_with(&self, subject: Option<(i64, &str)>) {
        self.next.replace(subject.map(|(id, _)| id));
        self.chip.set_visible(subject.is_some());
        if let Some((_, title)) = subject {
            self.chip_text.set_label(&format!("Going on with {}", printable(title)));
        }
        self.update_hint();
    }

    pub fn add_bookmark(self: &Rc<Self>, task: i64) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let new = NewSubject { task, title: None };
            match this.link.ask(async move |c| c.tell(Method::POST, "subjects", Some(&new)).await).await {
                Ok(()) => this.reload().await,
                Err(e) => this.say(&format!("{e:#}")),
            }
        });
    }

    fn has(&self, task: i64) -> bool {
        self.turns.borrow().iter().any(|t| t.task == task)
    }

    /// Show a task and everything that happens in it from now on.
    fn add_running(self: &Rc<Self>, task: i64, prompt: &str) {
        let turn = Turn::new(self, task, 0, prompt);
        self.chat.append(&turn.widget);
        self.turns.borrow_mut().push(turn.clone());
        self.running.borrow_mut().push(task);
        self.update_hint();
        let this = self.clone();
        let events = self.link.events(task);
        glib::spawn_future_local(async move {
            let mut ended = false;
            while let Ok(e) = events.recv().await {
                let mut next = Some(e);
                // Draw once for everything that has arrived.
                while let Some(e) = next {
                    match e {
                        Ok(e) => {
                            ended |= matches!(e, Event::Finished { .. });
                            this.react(&turn, &e, prompt_line(&turn));
                            turn.event(e);
                        }
                        Err(e) => turn.fail(&format!("{e:#}")),
                    }
                    next = events.try_recv().ok();
                }
                turn.draw();
                this.update_hint();
                if !ended {
                    glib::timeout_future(Duration::from_millis(40)).await;
                }
            }
            this.running.borrow_mut().retain(|t| *t != task);
            this.update_hint();
            this.load_subjects().await;
        });
    }

    /// What an event means for the overlay as a whole.
    fn react(self: &Rc<Self>, turn: &Rc<Turn>, e: &Event, about: String) {
        match e {
            Event::Subject { id, title, .. } => {
                turn.subject.set(*id);
                let turns = self.turns.borrow();
                let before = turns.iter().take_while(|t| t.task != turn.task).last().map(|t| t.subject.get());
                turn.show_subject((before != Some(*id)).then_some(title.as_str()));
            }
            // These come up behind the overlay, which also holds the keyboard.
            Event::ActionStarted { opens: true, .. } if self.layered && self.window.is_visible() => {
                self.hide();
                self.made_room.set(true);
            }
            Event::Password { .. } if self.layered && self.window.is_visible() => self.hide(),
            Event::Question(q) if !self.window.is_visible() => self.notify("Your answer is needed", &q.summary),
            Event::Finished { answer, .. } if !self.window.is_visible() && !self.made_room.get() => {
                let text = if answer.trim().is_empty() { about } else { answer.clone() };
                self.notify("Done", &text);
            }
            _ => {}
        }
    }

    fn notify(&self, title: &str, text: &str) {
        let n = gio::Notification::new(title);
        let text = printable(text).replace(['*', '`', '#'], "");
        n.set_body(Some(&text.trim().chars().take(200).collect::<String>()));
        self.app.send_notification(Some("hotrod"), &n);
    }

    /// Catch up with what happened elsewhere, such as in a terminal.
    fn refresh(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.load_subjects().await;
            let first = this.turns.borrow().is_empty();
            match this.link.ask(async |c| c.get::<Vec<store::Turn>>(&format!("chat?limit={PAGE}")).await).await {
                Ok(turns) => {
                    // A gap would hide that something is missing.
                    if !first && !turns.is_empty() && !turns.iter().any(|t| this.has(t.task)) {
                        return this.reload().await;
                    }
                    turns.iter().filter(|t| !this.has(t.task)).for_each(|t| this.add(t));
                    this.name_subjects();
                    if first && this.window.is_visible() && this.input.buffer().char_count() == 0 && this.page() == "chat" {
                        // Someone who never said anything may not know what to say.
                        if turns.is_empty() && !this.welcomed.replace(true) {
                            this.open_page("help");
                        } else {
                            this.drawer.set_reveal_child(this.is_recent());
                        }
                    }
                }
                Err(e) if this.window.is_visible() => this.say(&format!("{e:#}")),
                Err(_) => {}
            }
        });
    }

    fn add(self: &Rc<Self>, t: &store::Turn) {
        if t.stop.is_none() {
            return self.add_running(t.task, &t.prompt);
        }
        let turn = Turn::old(self, t);
        self.chat.append(&turn.widget);
        self.turns.borrow_mut().push(turn);
    }

    async fn load_subjects(&self) {
        if let Ok(all) = self.link.ask(async |c| c.get::<Vec<Subject>>("subjects").await).await {
            self.subjects.replace(all);
            self.name_subjects();
        }
    }

    /// Put a divider wherever the subject changes.
    fn name_subjects(&self) {
        let subjects = self.subjects.borrow();
        let mut before = None;
        for t in self.turns.borrow().iter() {
            let id = t.subject.get();
            if let Some(s) = subjects.iter().find(|s| s.id == id) {
                t.show_subject((before != Some(id)).then_some(s.title.as_str()));
            }
            before = Some(id);
        }
    }

    /// Start over with the latest part, after bookmarks were changed or parts deleted.
    pub async fn reload(self: &Rc<Self>) {
        let turns = self.link.ask(async |c| c.get::<Vec<store::Turn>>(&format!("chat?limit={PAGE}")).await).await;
        match turns {
            Ok(turns) => {
                let kept: Vec<Rc<Turn>> = self.turns.borrow_mut().extract_if(.., |t| self.running.borrow().contains(&t.task)).collect();
                while let Some(w) = self.chat.first_child() {
                    self.chat.remove(&w);
                }
                self.turns.borrow_mut().clear();
                for t in &turns {
                    match kept.iter().find(|k| k.task == t.task) {
                        Some(k) => {
                            self.chat.append(&k.widget);
                            self.turns.borrow_mut().push(k.clone());
                        }
                        None => self.add(t),
                    }
                }
                self.load_subjects().await;
            }
            Err(e) => self.say(&format!("{e:#}")),
        }
    }

    /// Fetch earlier parts, at least back to a task if one is given, and then show that.
    pub fn load_older(self: &Rc<Self>, back_to: Option<i64>) {
        if self.loading.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            loop {
                let Some(first) = this.turns.borrow().first().map(|t| t.task) else { break };
                if back_to.is_some_and(|t| t >= first) {
                    break;
                }
                let limit = if back_to.is_some() { 200 } else { PAGE };
                let page = this.link.ask(async move |c| c.get::<Vec<store::Turn>>(&format!("chat?limit={limit}&before={first}")).await).await;
                let Ok(page) = page else { break };
                if page.is_empty() {
                    break;
                }
                // Stay at the same place while the chat grows above it.
                let a = this.scroll.vadjustment();
                let below = a.upper() - a.value();
                this.follow.set(false);
                let older: Vec<Rc<Turn>> = page.iter().map(|t| Turn::old(&this, t)).collect();
                older.iter().rev().for_each(|t| this.chat.prepend(&t.widget));
                this.turns.borrow_mut().splice(..0, older);
                this.name_subjects();
                glib::timeout_future(Duration::from_millis(30)).await;
                a.set_value(a.upper() - below);
                if back_to.is_none() {
                    break;
                }
            }
            if let Some(task) = back_to {
                this.follow.set(false);
                glib::timeout_future(Duration::from_millis(60)).await;
                let place = this.turns.borrow().iter().find(|t| t.task >= task).and_then(|t| t.widget.compute_bounds(&this.chat));
                if let Some(place) = place {
                    this.scroll.vadjustment().set_value(f64::from(place.y()));
                }
            }
            this.loading.set(false);
        });
    }

    /// Show a part of the chat.
    pub fn jump(self: &Rc<Self>, task: i64) {
        self.show_chat();
        self.loading.set(false);
        self.load_older(Some(task));
    }
}

fn prompt_line(turn: &Turn) -> String {
    turn.prompt.lines().next().unwrap_or_default().to_owned()
}
