//! The Settings window: a control for each key in settings.json. Each change is saved to the file at once, and the
//! file's watcher applies it like any other edit.

use crate::settings::{self, Settings};
use gtk::{glib, prelude::*};
use serde_json::Value;
use std::cell::RefCell;

thread_local! {
    static OPEN: RefCell<glib::WeakRef<gtk::Window>> = RefCell::default();
}

/// Shows the Settings window over `parent`, or brings the open one forward.
// shortcut: the controls show the settings as they were when the window opened; an edit to the file meanwhile
// isn't reflected until it's reopened.
pub fn present(parent: &impl IsA<gtk::Window>) {
    if let Some(window) = OPEN.with(|o| o.borrow().upgrade()) {
        window.present();
        return;
    }
    let s = settings::current();
    let window = gtk::Window::builder().title("Settings").transient_for(parent).destroy_with_parent(true).default_width(520).default_height(620).build();
    window.add_css_class("oblyn");
    window.add_css_class("settings");
    let header = gtk::HeaderBar::new();
    let edit = gtk::Button::with_label("Edit settings.json");
    // The action lives on the terminal window; the button reaches it through `parent`.
    let p = parent.clone().upcast::<gtk::Window>();
    edit.connect_clicked(move |_| {
        let _ = p.activate_action("win.settings-file", None);
    });
    header.pack_start(&edit);
    window.set_titlebar(Some(&header));

    let error = gtk::Label::builder().wrap(true).xalign(0.0).visible(false).css_classes(["settings-error"]).build();
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("settings-list");
    list.append(&error);
    let save = {
        let error = error.clone();
        move |key: &'static str, value: Value| {
            let result = settings::set(key, value);
            error.set_visible(result.is_err());
            if let Err(e) = result {
                error.set_text(&e);
            }
        }
    };

    section(&list, "Appearance");
    let themes: Vec<&str> = crate::themes::names().collect();
    row(&list, "Colour theme", None, &choice(&s, settings::COLOR_THEME, &themes, &themes, save.clone()));
    row(&list, "Zoom", Some("Percent, for the whole window."), &number(&s, settings::WINDOW_ZOOM, settings::ZOOM_RANGE, 10.0, 0, save.clone()));
    row(&list, "Font", Some("A monospace font family."), &text(&s, settings::TERMINAL_FONT_FAMILY, settings::DEFAULT_FONT_FAMILY, save.clone()));
    row(&list, "Font size", None, &number(&s, settings::TERMINAL_FONT_SIZE, settings::FONT_SIZE_RANGE, 0.5, 1, save.clone()));
    row(&list, "Line height", Some("A multiple of the font size."), &number(&s, settings::TERMINAL_LINE_HEIGHT, settings::LINE_HEIGHT_RANGE, 0.1, 1, save.clone()));

    section(&list, "Completions");
    row(&list, "Completion menu", Some("Suggestions for commands, options and files."), &switch(&s, settings::TERMINAL_COMPLETIONS, save.clone()));
    let keys = ["Tab or →", "Tab", "→"];
    row(&list, "Accept a completion with", None, &choice(&s, settings::TERMINAL_COMPLETION_ACCEPT_KEY, &keys, &keys, save.clone()));
    row(&list, "Suggestions from history", Some("The grey text after the cursor."), &switch(&s, settings::TERMINAL_AUTOSUGGESTIONS, save.clone()));
    let keys = ["→", "→ or Tab"];
    row(&list, "Accept a suggestion with", None, &choice(&s, settings::TERMINAL_SUGGESTION_ACCEPT_KEY, &keys, &keys, save.clone()));

    section(&list, "Shell");
    row(&list, "Prompt", Some("New terminals."), &choice(&s, settings::TERMINAL_PROMPT, &["oblyn", "shell"], &["Oblyn (robbyrussell)", "The shell's own"], save.clone()));
    row(&list, "Shell", Some("New terminals. Empty for your login shell."), &text(&s, settings::TERMINAL_SHELL, "Login shell", save.clone()));
    row(&list, "Shell integration", Some("New terminals. Off turns off completions and Oblyn's prompt."), &switch(&s, settings::TERMINAL_SHELL_INTEGRATION, save.clone()));
    row(&list, "Scrollback", Some("Lines kept, in new terminals."), &number(&s, settings::TERMINAL_SCROLLBACK, settings::SCROLLBACK_RANGE, 1000.0, 0, save));

    let scroller = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list).build();
    window.set_child(Some(&scroller));
    let close = gtk::ShortcutController::new();
    close.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("Escape"), Some(gtk::NamedAction::new("window.close"))));
    window.add_controller(close);
    OPEN.with(|o| o.replace(window.downgrade()));
    window.present();
}

fn section(list: &gtk::Box, title: &str) {
    list.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["settings-section"]).build());
}

fn row(list: &gtk::Box, title: &str, hint: Option<&str>, control: &impl IsA<gtk::Widget>) {
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let label = gtk::Label::builder().label(title).xalign(0.0).build();
    text.append(&label);
    if let Some(hint) = hint {
        text.append(&gtk::Label::builder().label(hint).xalign(0.0).wrap(true).css_classes(["settings-hint"]).build());
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("settings-row");
    control.set_valign(gtk::Align::Center);
    row.append(&text);
    row.append(control);
    // The control is what a screen reader names after the row's title.
    control.upcast_ref::<gtk::Widget>().update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
    list.append(&row);
}

fn switch(s: &Settings, key: &'static str, save: impl Fn(&'static str, Value) + 'static) -> gtk::Switch {
    let switch = gtk::Switch::builder().active(s.bool(key)).build();
    switch.connect_active_notify(move |sw| save(key, sw.is_active().into()));
    switch
}

/// A drop-down of `values`, shown as `labels`.
fn choice(s: &Settings, key: &'static str, values: &[&'static str], labels: &[&str], save: impl Fn(&'static str, Value) + 'static) -> gtk::DropDown {
    let dropdown = gtk::DropDown::from_strings(labels);
    let now = s.string(key);
    dropdown.set_selected(values.iter().position(|v| *v == now).unwrap_or(0) as u32);
    let values = values.to_vec();
    dropdown.connect_selected_notify(move |d| {
        if let Some(v) = values.get(d.selected() as usize) {
            save(key, (*v).into());
        }
    });
    dropdown
}

fn number(s: &Settings, key: &'static str, (min, max): (f64, f64), step: f64, digits: u32, save: impl Fn(&'static str, Value) + 'static) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(min, max, step);
    spin.set_digits(digits);
    spin.set_value(s.number(key));
    spin.connect_value_changed(move |spin| {
        let v = spin.value();
        save(key, if digits == 0 { (v.round() as i64).into() } else { ((v * 100.0).round() / 100.0).into() });
    });
    spin
}

/// An entry saved on Enter or when it loses the keyboard, not on every letter.
fn text(s: &Settings, key: &'static str, placeholder: &str, save: impl Fn(&'static str, Value) + 'static) -> gtk::Entry {
    let entry = gtk::Entry::builder().text(s.string(key)).placeholder_text(placeholder).width_chars(16).build();
    let save = std::rc::Rc::new(move |e: &gtk::Entry| {
        if e.text() != settings::current().string(key) {
            save(key, e.text().trim().into());
        }
    });
    let on_enter = save.clone();
    entry.connect_activate(move |e| on_enter(e));
    let focus = gtk::EventControllerFocus::new();
    let e = entry.clone();
    focus.connect_leave(move |_| save(&e));
    entry.add_controller(focus);
    entry
}
