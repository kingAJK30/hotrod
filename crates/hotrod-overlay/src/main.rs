//! The overlay: one bar over everything else, which grows into the chat. Starting it again shows or hides it.

mod app;
mod bookmarks;
mod help;
mod link;
mod log;
mod settings;
mod show;
mod text;
mod turn;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// The overlay, and what keeps the program running while it is hidden.
type Kept = (Rc<app::App>, gio::ApplicationHoldGuard);

const HELP: &str = "The Hotrod overlay. Run it from a keyboard shortcut: it shows Hotrod, or hides it if it is there.

  hotrod-overlay                 show or hide
  hotrod-overlay --background    start hidden, so that it opens at once later";

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let background = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => false,
        ["--background"] => true,
        ["--version"] => {
            println!("hotrod-overlay {}", env!("CARGO_PKG_VERSION"));
            return glib::ExitCode::SUCCESS;
        }
        _ => {
            println!("{HELP}");
            return if args == ["--help"] { glib::ExitCode::SUCCESS } else { glib::ExitCode::FAILURE };
        }
    };
    // Notifications carry it.
    glib::set_application_name("Hotrod");
    let gtk_app = adw::Application::builder().application_id("io.github.kingajk30.Hotrod").build();
    let held: Rc<RefCell<Option<Kept>>> = Rc::default();
    gtk_app.connect_startup(|_| {
        let Some(display) = gdk::Display::default() else { return };
        let (css, colors) = (gtk::CssProvider::new(), gtk::CssProvider::new());
        css.load_from_string(include_str!("style.css"));
        for c in [&css, &colors] {
            gtk::style_context_add_provider_for_display(&display, c, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let color = move |s: &adw::StyleManager| colors.load_from_string(if s.is_dark() { include_str!("dark.css") } else { include_str!("light.css") });
        let style = adw::StyleManager::default();
        color(&style);
        style.connect_dark_notify(color);
    });
    gtk_app.connect_activate(move |a| {
        let mut held = held.borrow_mut();
        match &*held {
            Some((app, _)) => app.toggle(),
            None => match app::App::new(a) {
                Ok(app) => {
                    if !background {
                        app.show();
                    }
                    *held = Some((app, a.hold()));
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    a.quit();
                }
            },
        }
    });
    if background {
        // A second start in the background must not make the first one appear.
        if gtk_app.register(gio::Cancellable::NONE).is_ok() && gtk_app.is_remote() {
            return glib::ExitCode::SUCCESS;
        }
    }
    gtk_app.run_with_args::<&str>(&[])
}
