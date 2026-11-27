//! Completions for one terminal, while its shell is at a prompt (the Mac app's CompletionController, on GTK): a
//! menu under the word being typed, and the rest of a matching command from history in grey after the cursor.
//! The menu opens only on Tab, as in Warp: one match is typed straight away, several open the menu, which then
//! narrows as the word is typed and closes when the word ends. ↑ ↓ move through it; Tab or → (Settings →
//! Terminal) or Enter picks the highlighted item; → takes the suggestion when the menu is closed; Escape closes
//! it. Picking types into the shell, so the shell's line and history stay exactly as they would be.

use crate::settings;
use crate::terminal_area::TerminalArea;
use gtk::{gdk, glib, prelude::*};
use oblyn_complete::{Completion, Index, Item, Kind, Shell};
use oblyn_terminal::{CommandLine, ShellEvent};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

thread_local! {
    /// The programs on PATH and the history, shared by every terminal.
    static INDEX: Arc<Index> = Index::new(crate::paths::data_dir().join("terminal-history.json"));
}

fn index() -> Arc<Index> {
    INDEX.with(|i| i.clone())
}

/// Rows the menu shows at most; more scroll.
const ROWS: usize = 7;

pub struct Completions {
    area: glib::WeakRef<TerminalArea>,
    shell: RefCell<Shell>,
    line: RefCell<Option<CommandLine>>,
    result: RefCell<Option<Completion>>,
    selected: Cell<usize>,
    /// Where the word starts that Tab opened the menu for; None while the menu is closed.
    open: Cell<Option<usize>>,
    menu: Menu,
}

impl Completions {
    pub fn new(area: &TerminalArea) -> Rc<Completions> {
        let menu = Menu::new(area);
        let c = Rc::new(Completions {
            area: area.downgrade(),
            shell: RefCell::default(),
            line: RefCell::default(),
            result: RefCell::default(),
            selected: Cell::new(0),
            open: Cell::new(None),
            menu,
        });
        let weak = Rc::downgrade(&c);
        c.menu.list.connect_row_activated(move |_, row| {
            if let Some(c) = weak.upgrade() {
                c.pick(row.index().max(0) as usize);
            }
        });
        let weak = Rc::downgrade(&c);
        settings::connect_changed(move |_| {
            if let Some(c) = weak.upgrade() {
                c.render();
            }
        });
        c
    }

    // ------------------------------------------------------------ from the shell

    pub fn shell_event(&self, event: ShellEvent) {
        match event {
            ShellEvent::Prompt | ShellEvent::Line => self.screen_changed(),
            ShellEvent::Ran(command) => index().ran(&command, self.cwd().to_str()),
            ShellEvent::Started | ShellEvent::Finished(_) => {}
            ShellEvent::Knowledge { files, history_file, path } => {
                let mut shell = self.shell.borrow_mut();
                shell.path = path.clone();
                shell.history_file = Some(history_file.clone());
                index().load_history(&history_file);
                let _ = index().commands(&path);
                shell.load_files(&files);
                for suffix in [".aliases", ".functions"] {
                    let _ = std::fs::remove_file(format!("{files}{suffix}"));
                }
            }
        }
    }

    /// The screen was redrawn: the line may have changed, or just the caret's place.
    pub fn screen_changed(&self) {
        let Some(area) = self.area.upgrade() else { return };
        let line = area.command_line();
        if line != *self.line.borrow() {
            if line.as_ref().map(|l| &l.text) != self.line.borrow().as_ref().map(|l| &l.text) {
                self.selected.set(0);
            }
            *self.line.borrow_mut() = line;
            self.update();
        } else {
            self.render();
        }
    }

    fn cwd(&self) -> PathBuf {
        self.area.upgrade().and_then(|a| a.cwd()).or_else(|| std::env::var("HOME").ok().map(PathBuf::from)).unwrap_or_default()
    }

    fn update(&self) {
        let line = self.line.borrow().clone();
        let force = self.open.get().is_some();
        let result = line.map(|l| oblyn_complete::complete(&l.text, l.cursor, &self.cwd(), &self.shell.borrow(), &index(), force));
        // The menu stays open while the same word is typed and something still matches.
        if let Some(start) = self.open.get() {
            if !result.as_ref().is_some_and(|r| r.word_start == start && !r.items.is_empty()) {
                self.open.set(None);
            }
        }
        if let Some(r) = &result {
            if self.selected.get() >= r.items.len() {
                self.selected.set(0);
            }
        }
        *self.result.borrow_mut() = result;
        self.render();
    }

    // ------------------------------------------------------------ showing

    fn active(&self) -> bool {
        let Some(area) = self.area.upgrade() else { return false };
        self.line.borrow().is_some() && area.is_mapped() && area.has_focus() && !area.scrolled_back() && !area.alternate_screen()
    }

    fn menu_items(&self) -> Vec<Item> {
        if !self.active() || !settings::current().bool(settings::TERMINAL_COMPLETIONS) {
            return Vec::new();
        }
        if self.open.get().is_none() {
            return Vec::new();
        }
        self.result.borrow().as_ref().map(|r| r.items.clone()).unwrap_or_default()
    }

    fn suggestion(&self) -> Option<String> {
        if !self.active() || !settings::current().bool(settings::TERMINAL_AUTOSUGGESTIONS) {
            return None;
        }
        self.result.borrow().as_ref().and_then(|r| r.suggestion.clone())
    }

    pub fn render(&self) {
        let Some(area) = self.area.upgrade() else { return };
        // OBLYN_TERMINAL_TEST_COMPLETIONS=1: says what would show, for tests that can't see a popover.
        if std::env::var_os("OBLYN_TERMINAL_TEST_COMPLETIONS").is_some() {
            let items: Vec<String> = self.menu_items().iter().map(|i| i.name.clone()).collect();
            eprintln!("oblyn-terminal: completions line={:?} items={:?} suggestion={:?} active={} focus={} mapped={}", self.line.borrow(), items, self.suggestion(), self.active(), area.has_focus(), area.is_mapped());
        }
        area.set_suggestion(self.suggestion().as_deref());
        let items = self.menu_items();
        let word_start = self.result.borrow().as_ref().map(|r| r.word_start);
        let (Some(line), Some(word_start), false) = (self.line.borrow().clone(), word_start, items.is_empty()) else {
            self.menu.hide();
            return;
        };
        let Some((cx, cy)) = area.caret() else {
            self.menu.hide();
            return;
        };
        let typed = oblyn_complete::context(&line.text, line.cursor).word;
        let matched = typed.rsplit('/').next().unwrap_or(&typed).chars().count();
        let back = line.cursor.saturating_sub(word_start);
        let x = cx - back as f32 * area.cell_width();
        self.menu.show(&items, self.selected.get(), matched, x, cy, area.cell_width() * back.max(1) as f32, area.line_height());
        if std::env::var_os("OBLYN_TERMINAL_TEST_COMPLETIONS").is_some() {
            let p = &self.menu.popover;
            eprintln!("oblyn-terminal: completion menu at ({x}, {cy}) visible={} mapped={} rows={}", p.is_visible(), p.is_mapped(), self.menu.shown.borrow().len());
        }
    }

    pub fn hide(&self) {
        self.open.set(None);
        self.menu.hide();
        if let Some(area) = self.area.upgrade() {
            area.set_suggestion(None);
        }
    }

    // ------------------------------------------------------------ keys

    /// Keys for the menu and the suggestion; false lets the key go to the shell as usual.
    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        if !self.active() {
            return false;
        }
        let mods = state.intersection(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::SUPER_MASK);
        let plain = mods.is_empty();
        let items = self.menu_items();
        let s = settings::current();
        let accepts_with_tab = s.string(settings::TERMINAL_COMPLETION_ACCEPT_KEY) != "→";
        let accepts_with_right = s.string(settings::TERMINAL_COMPLETION_ACCEPT_KEY) != "Tab";
        let suggestion_with_tab = s.string(settings::TERMINAL_SUGGESTION_ACCEPT_KEY) == "→ or Tab";
        match key {
            gdk::Key::Down | gdk::Key::KP_Down if plain && !items.is_empty() => {
                self.selected.set((self.selected.get() + 1) % items.len());
                self.render();
                true
            }
            gdk::Key::Up | gdk::Key::KP_Up if plain && !items.is_empty() => {
                self.selected.set((self.selected.get() + items.len() - 1) % items.len());
                self.render();
                true
            }
            gdk::Key::Escape if !items.is_empty() => {
                self.close();
                true
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter if plain && !items.is_empty() => {
                self.pick(self.selected.get());
                true
            }
            gdk::Key::Tab if plain => {
                if !items.is_empty() {
                    if accepts_with_tab {
                        self.pick(self.selected.get());
                        return true;
                    }
                    return false;
                }
                if suggestion_with_tab {
                    if let Some(s) = self.suggestion() {
                        self.accept(&s);
                        return true;
                    }
                }
                self.open_menu()
            }
            gdk::Key::Right | gdk::Key::KP_Right if plain => {
                if !items.is_empty() && accepts_with_right {
                    self.pick(self.selected.get());
                    return true;
                }
                if let Some(s) = self.suggestion() {
                    self.accept(&s);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Tab with the menu closed: one match is typed straight away, several open the menu. Nothing to offer lets
    /// the shell have Tab.
    fn open_menu(&self) -> bool {
        if !settings::current().bool(settings::TERMINAL_COMPLETIONS) {
            return false;
        }
        let Some(line) = self.line.borrow().clone() else { return false };
        let result = oblyn_complete::complete(&line.text, line.cursor, &self.cwd(), &self.shell.borrow(), &index(), true);
        let count = result.items.len();
        let start = result.word_start;
        *self.result.borrow_mut() = Some(result);
        self.selected.set(0);
        match count {
            0 => {
                self.render();
                false
            }
            1 => {
                self.pick(0);
                true
            }
            _ => {
                self.open.set(Some(start));
                self.render();
                true
            }
        }
    }

    fn close(&self) {
        self.open.set(None);
        self.render();
    }

    /// Replaces the word being typed with the item: deletes back to where the word starts, then types the item.
    fn pick(&self, i: usize) {
        let Some(area) = self.area.upgrade() else { return };
        let (insert, back) = {
            let (result, line) = (self.result.borrow(), self.line.borrow());
            let (Some(r), Some(line)) = (result.as_ref(), line.as_ref()) else { return };
            let Some(item) = r.items.get(i) else { return };
            (item.insert.clone(), line.cursor.saturating_sub(r.word_start))
        };
        let mut text = "\x7f".repeat(back);
        text.push_str(&insert);
        self.open.set(None);
        self.menu.hide();
        area.type_text(&text);
        self.selected.set(0);
    }

    fn accept(&self, suggestion: &str) {
        if let Some(area) = self.area.upgrade() {
            area.type_text(suggestion);
        }
    }
}

/// The menu under the word being typed: an icon for each kind, the name with the typed part in bold, and what it is.
struct Menu {
    popover: gtk::Popover,
    scroller: gtk::ScrolledWindow,
    list: gtk::ListBox,
    /// What's shown, to rebuild rows only when the items change.
    shown: RefCell<Vec<Item>>,
}

impl Menu {
    fn new(area: &TerminalArea) -> Menu {
        let list = gtk::ListBox::new();
        list.add_css_class("completion-list");
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_activate_on_single_click(true);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .build();
        let popover = gtk::Popover::builder()
            .autohide(false)
            .has_arrow(false)
            .position(gtk::PositionType::Bottom)
            .child(&crate::zoom::ZoomBin::new(&scroller))
            .build();
        popover.add_css_class("completions");
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(area);
        popover.set_can_focus(false);
        Menu { popover, scroller, list, shown: RefCell::default() }
    }

    #[allow(clippy::too_many_arguments)]
    fn show(&self, items: &[Item], selected: usize, matched: usize, x: f32, y: f32, w: f32, h: f32) {
        if *self.shown.borrow() != items {
            while let Some(row) = self.list.row_at_index(0) {
                self.list.remove(&row);
            }
            for item in items {
                self.list.append(&row_for(item, matched));
            }
            *self.shown.borrow_mut() = items.to_vec();
            let rows = items.len().min(ROWS) as i32;
            self.scroller.set_max_content_height(rows * ROW_HEIGHT + 8);
        }
        if let Some(row) = self.list.row_at_index(selected as i32) {
            self.list.select_row(Some(&row));
            // Keep the highlighted row in view without taking focus from the terminal.
            let adj = self.scroller.vadjustment();
            let top = selected as f64 * ROW_HEIGHT as f64;
            let bottom = top + ROW_HEIGHT as f64;
            if top < adj.value() {
                adj.set_value(top);
            } else if bottom > adj.value() + adj.page_size() && adj.page_size() > 0.0 {
                adj.set_value(bottom - adj.page_size());
            }
        }
        self.popover.set_pointing_to(Some(&gdk::Rectangle::new(x.round() as i32, y.round() as i32, w.ceil().max(1.0) as i32, h.ceil() as i32)));
        if !self.popover.is_visible() {
            self.popover.popup();
        }
    }

    fn hide(&self) {
        if self.popover.is_visible() {
            self.popover.popdown();
        }
    }
}

/// Each row's height, as the CSS sets it.
const ROW_HEIGHT: i32 = 28;

fn row_for(item: &Item, matched: usize) -> gtk::ListBoxRow {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.add_css_class("completion-row");
    let icon = gtk::Image::from_icon_name(&icon_for(item));
    icon.add_css_class("completion-icon");
    icon.set_pixel_size(14);
    line.append(&icon);
    let name = gtk::Label::new(None);
    name.add_css_class("completion-name");
    name.set_use_markup(true);
    let shown: String = item.name.chars().collect();
    let bold = shown.chars().take(matched.min(item.matched)).collect::<String>();
    let rest = shown.chars().skip(bold.chars().count()).collect::<String>();
    name.set_markup(&format!("<b>{}</b>{}", glib::markup_escape_text(&bold), glib::markup_escape_text(&rest)));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    name.set_max_width_chars(40);
    line.append(&name);
    if !item.detail.is_empty() {
        let detail = gtk::Label::new(Some(&item.detail));
        detail.add_css_class("completion-detail");
        detail.set_xalign(0.0);
        detail.set_hexpand(true);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        detail.set_max_width_chars(48);
        line.append(&detail);
    }
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&line));
    row.set_focusable(false);
    row.set_can_focus(false);
    row
}

fn icon_for(item: &Item) -> String {
    match item.kind {
        Kind::Folder => "folder-symbolic".into(),
        Kind::File => "text-x-generic-symbolic".into(),
        Kind::Command => "utilities-terminal-symbolic".into(),
        Kind::Alias => "insert-link-symbolic".into(),
        Kind::Function => "system-run-symbolic".into(),
        Kind::Builtin => "application-x-executable-symbolic".into(),
        Kind::Subcommand => "go-next-symbolic".into(),
        Kind::Option => "preferences-other-symbolic".into(),
        Kind::Value => "edit-paste-symbolic".into(),
        Kind::Branch => "emblem-shared-symbolic".into(),
    }
}
