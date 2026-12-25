//! Small widgets for text, code and diffs.

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use hotrod_client::diff::{Row, is_diff, rows};
use hotrod_core::guard::printable;

use crate::text::{Block, blocks};

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).build();
    classes.iter().for_each(|c| l.add_css_class(c));
    l
}

pub fn clear(b: &gtk::Box) {
    while let Some(w) = b.first_child() {
        b.remove(&w);
    }
}

/// A page of its own that scrolls, and the box for what is on it.
pub fn long_page() -> (gtk::ScrolledWindow, gtk::Box) {
    let inside = gtk::Box::new(gtk::Orientation::Vertical, 16);
    inside.add_css_class("page");
    let scroll = gtk::ScrolledWindow::builder().child(&inside).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
    (scroll, inside)
}

/// A part of a page with its name above it.
pub fn section(page: &gtk::Box, name: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.append(&label(name, &["section"]));
    page.append(&b);
    b
}

/// A button at the end of a line, which shows up when the mouse is there.
pub fn small<B: IsA<gtk::Widget>>(b: &B) -> B {
    b.add_css_class("flat");
    b.add_css_class("small");
    b.set_valign(gtk::Align::Center);
    b.clone()
}

/// For what cannot be undone: it takes a second click.
pub fn sure(b: &gtk::Button, question: &'static str, then: impl Fn() + 'static) {
    let name = b.label().unwrap_or_default();
    let calm = {
        let b = b.downgrade();
        move || if let Some(b) = b.upgrade() {
            b.remove_css_class("destructive-action");
            b.set_label(&name);
        }
    };
    b.connect_clicked({
        let calm = calm.clone();
        move |b| {
            if b.has_css_class("destructive-action") {
                calm();
                then();
            } else {
                b.add_css_class("destructive-action");
                b.set_label(question);
            }
        }
    });
    // Coming back to the page later starts over.
    b.connect_unmap(move |_| calm());
}

/// Text the user may want to copy.
fn selectable(l: gtk::Label) -> gtk::Label {
    l.set_selectable(true);
    // Reached with the mouse. Going through every paragraph with Tab would hide the buttons.
    l.set_focusable(false);
    l
}

fn markup(text: &str) -> gtk::Label {
    let l = selectable(label("", &[]));
    l.set_markup(text);
    // The browser would open behind the overlay.
    l.connect_activate_link(|l, _| {
        if let Some(w) = l.root().and_downcast::<gtk::Window>() {
            glib::idle_add_local_once(move || w.close());
        }
        glib::Propagation::Proceed
    });
    l
}

/// An answer, replacing what `into` shows now.
pub fn answer(into: &gtk::Box, markdown: &str) {
    clear(into);
    for b in blocks(markdown) {
        match b {
            Block::Text(t) => into.append(&markup(&t)),
            Block::Code { text, diff } if diff || is_diff(&text) => into.append(&written_diff(&text)),
            Block::Code { text, .. } => into.append(&code(&text, 320)),
            Block::Table(rows) => {
                let grid = gtk::Grid::builder().column_spacing(18).row_spacing(6).build();
                grid.add_css_class("table");
                for (y, row) in rows.iter().enumerate() {
                    for (x, cell) in row.iter().enumerate() {
                        let l = markup(cell);
                        l.set_valign(gtk::Align::Start);
                        if y == 0 {
                            l.add_css_class("heading");
                        }
                        grid.attach(&l, x as i32, y as i32, 1, 1);
                    }
                }
                into.append(&grid);
            }
        }
    }
}

/// `gutter` is how many characters wrapped lines are moved in by.
fn view(tall: i32, gutter: usize) -> (gtk::ScrolledWindow, gtk::TextBuffer) {
    let text = gtk::TextView::builder().editable(false).cursor_visible(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8).bottom_margin(8).left_margin(10).right_margin(10).focusable(false).build();
    let scroll = gtk::ScrolledWindow::builder().child(&text).hscrollbar_policy(gtk::PolicyType::Never).overlay_scrolling(false).build();
    // A text view only knows its height once it has its width, so what is shown of it is settled then. Asking for its
    // natural height instead cuts it off after a few lines, which must not happen to something the user approves.
    let weak = scroll.downgrade();
    // Lines are measured little by little, so the height is looked at again for a few frames.
    let looks = std::cell::Cell::new(0);
    text.add_tick_callback(move |text, _| {
        let Some(scroll) = weak.upgrade() else { return glib::ControlFlow::Break };
        if text.width() <= 0 {
            return glib::ControlFlow::Continue;
        }
        // The first time round, wrapped lines are still about to move.
        let indent = -text.create_pango_layout(Some(&"0".repeat(gutter))).pixel_size().0;
        if gutter > 0 && text.indent() != indent {
            text.set_indent(indent);
            return glib::ControlFlow::Continue;
        }
        let end = text.iter_location(&text.buffer().end_iter());
        let at = scroll.vadjustment();
        // While something is still out of sight, the scrolled height is the better measure.
        let hidden = if at.upper() > at.page_size() { at.upper().ceil() as i32 } else { 0 };
        let height = (end.y() + end.height() + text.top_margin() + text.bottom_margin()).max(hidden).max(scroll.min_content_height()).min(tall);
        if scroll.min_content_height() != height {
            scroll.set_min_content_height(height);
        }
        looks.set(looks.get() + 1);
        if looks.get() < 12 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    });
    scroll.add_css_class("code");
    scroll.set_overflow(gtk::Overflow::Hidden);
    (scroll, text.buffer())
}

pub fn code(text: &str, tall: i32) -> gtk::Widget {
    let (w, buffer) = view(tall, 0);
    buffer.set_text(&printable(text));
    w.upcast()
}

/// A diff, or else the text as it is.
pub fn preview(text: &str, tall: i32) -> gtk::Widget {
    let text = text.trim_end();
    if !is_diff(text) {
        return code(text, tall);
    }
    let (w, buffer) = view(tall, 7);
    let tags = Tags::new(&buffer);
    for r in rows(&printable(text)) {
        match r {
            Row::File { title, added, removed } => {
                tags.put(&title, &[&tags.bold]);
                tags.put(&format!("  +{added} −{removed}\n"), &[&tags.dim]);
            }
            Row::Name(n) => tags.put(&format!("{n}\n"), &[&tags.bold]),
            Row::Note(n) => tags.put(&format!("{n}\n"), &[]),
            Row::Gap => tags.put("     ⋯\n", &[&tags.dim]),
            Row::NoLineBreak => tags.put("       (no line break at the end of the file)\n", &[&tags.dim]),
            Row::Line { number, mark, text, strong } => {
                let line = match mark {
                    '-' => Some((&tags.gone, &tags.gone_strong)),
                    '+' => Some((&tags.come, &tags.come_strong)),
                    _ => None,
                };
                let all: Vec<&gtk::TextTag> = line.iter().map(|(soft, _)| *soft).collect();
                tags.put(&format!("{number:>4} "), &[&all[..], &[&tags.dim]].concat());
                tags.put(&format!("{} ", if mark == '-' { '−' } else { mark }), &all);
                // Tabs are marked, since they matter in some files and look just like spaces.
                let cut = |a: usize, b: usize| text.chars().skip(a).take(b - a).collect::<String>().replace('\t', "→   ");
                let end = text.chars().count();
                let (a, b) = strong.unwrap_or((end, end));
                tags.put(&cut(0, a), &all);
                if let Some((_, bright)) = line {
                    tags.put(&cut(a, b), &[&all[..], &[bright]].concat());
                }
                tags.put(&(cut(b, end) + "\n"), &all);
            }
        }
    }
    trim(&buffer);
    w.upcast()
}

/// A diff the model wrote in its answer, which may not be a proper one.
fn written_diff(text: &str) -> gtk::Widget {
    let (w, buffer) = view(320, 1);
    let tags = Tags::new(&buffer);
    for l in text.lines() {
        let tag = match l.as_bytes().first() {
            _ if l.starts_with("+++ ") || l.starts_with("--- ") => &tags.bold,
            Some(b'+') => &tags.come,
            Some(b'-') => &tags.gone,
            Some(b'@') => &tags.dim,
            _ => &tags.plain,
        };
        tags.put(&format!("{l}\n"), &[tag]);
    }
    trim(&buffer);
    w.upcast()
}

fn trim(buffer: &gtk::TextBuffer) {
    let mut end = buffer.end_iter();
    let mut before = end;
    if before.backward_char() {
        buffer.delete(&mut before, &mut end);
    }
}

struct Tags {
    buffer: gtk::TextBuffer,
    plain: gtk::TextTag,
    bold: gtk::TextTag,
    dim: gtk::TextTag,
    gone: gtk::TextTag,
    gone_strong: gtk::TextTag,
    come: gtk::TextTag,
    come_strong: gtk::TextTag,
}

impl Tags {
    /// Red and green are fixed, because themes use their own for other things, or have none.
    fn new(buffer: &gtk::TextBuffer) -> Self {
        let dark = adw::StyleManager::default().is_dark();
        let tag = || {
            let t = gtk::TextTag::new(None);
            buffer.tag_table().add(&t);
            t
        };
        let rgba = |c: (f32, f32, f32), a: f32| gdk::RGBA::new(c.0, c.1, c.2, a);
        let line = |c, a| {
            let t = tag();
            t.set_paragraph_background_rgba(Some(&rgba(c, a)));
            t
        };
        let part = |c, a| {
            let t = tag();
            t.set_background_rgba(Some(&rgba(c, a)));
            t
        };
        let (red, green) = ((0.85, 0.15, 0.15), (0.1, 0.65, 0.25));
        let (soft, bright) = if dark { (0.24, 0.45) } else { (0.16, 0.3) };
        let (gone, come) = (line(red, soft), line(green, soft));
        let (gone_strong, come_strong) = (part(red, bright), part(green, bright));
        let (plain, bold, dim) = (tag(), tag(), tag());
        bold.set_weight(700);
        dim.set_foreground_rgba(Some(&rgba(if dark { (1.0, 1.0, 1.0) } else { (0.0, 0.0, 0.0) }, 0.5)));
        Self { buffer: buffer.clone(), plain, bold, dim, gone, gone_strong, come, come_strong }
    }

    fn put(&self, text: &str, tags: &[&gtk::TextTag]) {
        self.buffer.insert_with_tags(&mut self.buffer.end_iter(), text, tags);
    }
}
