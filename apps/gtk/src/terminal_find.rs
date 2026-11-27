//! Find in Terminal (Ctrl+F while a terminal has the keyboard): a bar over the terminal, like the editor's, that
//! searches the screen and the scrollback as you type, highlights every match and steps through them with Enter and
//! Shift+Enter, starting from the match nearest the bottom, where the latest output is.

use crate::terminal_area::TerminalArea;
use gtk::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct TerminalFindBar {
    pub widget: gtk::Revealer,
    entry: gtk::SearchEntry,
    case: gtk::ToggleButton,
    regex: gtk::ToggleButton,
    count: gtk::Label,
    /// The terminal being searched.
    target: RefCell<Option<glib::WeakRef<TerminalArea>>>,
    matches: Cell<usize>,
    index: Cell<Option<usize>>,
    /// A search waiting for output to settle.
    pending: RefCell<Option<glib::SourceId>>,
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.add_css_class("flat-icon");
    b
}

impl TerminalFindBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::SearchEntry::builder().placeholder_text("Find").width_request(200).build();
        let case = gtk::ToggleButton::builder().label("Aa").tooltip_text("Match Case").build();
        case.add_css_class("find-toggle");
        let regex = gtk::ToggleButton::builder().label(".*").tooltip_text("Use Regular Expression").build();
        regex.add_css_class("find-toggle");
        let count = gtk::Label::new(None);
        count.add_css_class("find-count");
        let prev = icon_button("go-up-symbolic", "Previous Match (Shift+Enter)");
        let next = icon_button("go-down-symbolic", "Next Match (Enter)");
        let close = icon_button("window-close-symbolic", "Close (Escape)");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for w in [entry.upcast_ref::<gtk::Widget>(), case.upcast_ref(), regex.upcast_ref(), count.upcast_ref(), prev.upcast_ref(), next.upcast_ref(), close.upcast_ref()] {
            row.append(w);
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("find-bar");
        card.append(&row);
        let widget = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(120)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_end(18)
            .child(&card)
            .build();
        let bar = Rc::new(TerminalFindBar {
            widget,
            entry,
            case,
            regex,
            count,
            target: RefCell::default(),
            matches: Cell::new(0),
            index: Cell::new(None),
            pending: RefCell::default(),
        });

        let weak = Rc::downgrade(&bar);
        bar.entry.connect_search_changed(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.search();
            }
        });
        for toggle in [&bar.case, &bar.regex] {
            let weak = Rc::downgrade(&bar);
            toggle.connect_toggled(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.search();
                }
            });
        }
        for (button, delta) in [(&next, 1), (&prev, -1)] {
            let weak = Rc::downgrade(&bar);
            button.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.step(delta);
                }
            });
        }
        let weak = Rc::downgrade(&bar);
        close.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.dismiss();
            }
        });
        // Enter and Shift+Enter step through matches; Escape closes.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&bar);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(bar) = weak.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    bar.step(if mods.contains(gdk::ModifierType::SHIFT_MASK) { -1 } else { 1 });
                    glib::Propagation::Stop
                }
                gdk::Key::Escape => {
                    bar.dismiss();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        bar.widget.add_controller(keys);
        bar
    }

    fn target(&self) -> Option<TerminalArea> {
        self.target.borrow().as_ref().and_then(|w| w.upgrade())
    }

    /// Opens the bar over `area`, starting from its selected text when that's on one line.
    pub fn attach(&self, area: &TerminalArea) {
        if let Some(old) = self.target().filter(|t| t != area) {
            old.clear_find();
        }
        *self.target.borrow_mut() = Some(area.downgrade());
        self.widget.set_reveal_child(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.search();
    }

    /// Whether the bar is open over `area`.
    pub fn is_open_on(&self, area: &TerminalArea) -> bool {
        self.widget.reveals_child() && self.target().as_ref() == Some(area)
    }

    pub fn dismiss(&self) {
        self.widget.set_reveal_child(false);
        if let Some(area) = self.target() {
            area.clear_find();
            area.grab_focus();
        }
    }

    /// The terminal printed more: search again once it settles, keeping the highlights where the text moved.
    pub fn screen_changed(self: &Rc<Self>, area: &TerminalArea) {
        if !self.is_open_on(area) || self.entry.text().is_empty() || self.pending.borrow().is_some() {
            return;
        }
        let (weak_area, weak) = (area.downgrade(), Rc::downgrade(self));
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            let Some(bar) = weak.upgrade() else { return };
            *bar.pending.borrow_mut() = None;
            if weak_area.upgrade().is_some_and(|a| bar.is_open_on(&a)) {
                bar.search();
            }
        });
        *self.pending.borrow_mut() = Some(id);
    }

    fn search(&self) {
        let Some(area) = self.target() else { return };
        let query = self.entry.text().to_string();
        if query.is_empty() {
            area.clear_find();
            self.matches.set(0);
            self.index.set(None);
            self.count.set_text("");
            return;
        }
        match area.search(&query, self.case.is_active(), self.regex.is_active()) {
            Ok(n) => {
                self.matches.set(n);
                self.index.set(n.checked_sub(1));
                self.show_count();
            }
            Err(_) => {
                area.clear_find();
                self.matches.set(0);
                self.index.set(None);
                self.count.set_text("Invalid");
            }
        }
    }

    fn step(&self, delta: i32) {
        let n = self.matches.get();
        let (Some(area), Some(i)) = (self.target(), self.index.get().filter(|_| n > 0)) else { return };
        let next = (i as i32 + delta).rem_euclid(n as i32) as usize;
        self.index.set(Some(next));
        area.show_match(next);
        self.show_count();
    }

    fn show_count(&self) {
        let n = self.matches.get();
        self.count.set_text(&match self.index.get() {
            _ if n == 0 => "No results".to_string(),
            Some(i) => format!("{} of {n}", i + 1),
            None => format!("{n} found"),
        });
    }
}
