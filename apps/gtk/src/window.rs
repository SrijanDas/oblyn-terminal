//! A window: tabs of terminals, each tab split into panes, a find bar over them, and the keys and right-click menu
//! that drive them. Everything acts on the terminal that last had the keyboard.
//!
//! A tab's page is a `gtk::Box` holding one pane: a terminal (in its ScrolledWindow) or a `gtk::Paned` of two
//! panes. Splitting puts a Paned where a terminal was; closing one puts its sibling where the Paned was.

use crate::scrollable::scrolled;
use crate::terminal_area::TerminalArea;
use crate::terminal_find::TerminalFindBar;
use gtk::{gdk, gio, glib, prelude::*};
use oblyn_terminal::Link;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The keys, shown in the menus. Ctrl+Shift for everything a shell might want plain Ctrl for.
const KEYS: &[(&str, &str)] = &[
    ("win.new-tab", "<Ctrl><Shift>t"),
    ("win.new-window", "<Ctrl><Shift>n"),
    ("win.close", "<Ctrl><Shift>w"),
    ("win.split-right", "<Ctrl><Shift>d"),
    ("win.split-down", "<Ctrl><Shift>e"),
    ("win.find", "<Ctrl><Shift>f"),
    ("win.clear", "<Ctrl><Shift>k"),
    ("win.copy", "<Ctrl><Shift>c"),
    ("win.paste", "<Ctrl><Shift>v"),
    ("win.settings", "<Ctrl>comma"),
    ("win.zoom-in", "<Ctrl>equal"),
    ("win.zoom-out", "<Ctrl>minus"),
    ("win.zoom-reset", "<Ctrl>0"),
];

thread_local! {
    /// Every open window's state; each leaves when its window is destroyed.
    static OPEN: RefCell<Vec<Rc<Win>>> = const { RefCell::new(Vec::new()) };
}

struct Win {
    window: gtk::ApplicationWindow,
    notebook: gtk::Notebook,
    find: Rc<TerminalFindBar>,
    /// The terminal that last had the keyboard.
    current: RefCell<glib::WeakRef<TerminalArea>>,
}

/// Opens a window with one terminal in `cwd`.
pub fn open(app: &gtk::Application, cwd: &Path) {
    build(app, cwd, (960, 600, false));
}

fn session_file() -> PathBuf {
    crate::paths::data_dir().join("session.json")
}

/// Reopens the window last closed, with its size, maximized state and tabs; false when there was none.
// shortcut: a tab comes back as one terminal in its first pane's folder, without its splits; save the pane tree when
// people ask for splits back.
pub fn restore(app: &gtk::Application) -> bool {
    let saved: Vec<serde_json::Value> = std::fs::read_to_string(session_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    // Older saves list every window that was open; only the last one comes back.
    let Some(w) = saved.last() else { return false };
    // Older saves are a bare list of tab folders per window.
    let tabs = w.get("tabs").unwrap_or(w).as_array().cloned().unwrap_or_default();
    let int = |key: &str, default: i32| w.get(key).and_then(|v| v.as_i64()).and_then(|v| i32::try_from(v).ok()).filter(|v| *v > 0).unwrap_or(default);
    let size = (int("width", 960), int("height", 600), w.get("maximized").and_then(|v| v.as_bool()).unwrap_or(false));
    let mut folders = tabs.iter().filter_map(|t| t.as_str()).map(PathBuf::from).filter(|p| p.is_dir());
    let Some(first) = folders.next() else { return false };
    let win = build(app, &first, size);
    for folder in folders {
        win.new_tab(&folder);
    }
    true
}

/// Saves `w`'s size, maximized state and tab folders for `restore`: the last window closed is the one that reopens.
// shortcut: saved when a window closes, so a crash or logout keeps the last save; also save on a timer if that bites.
fn save_session(w: &Win) {
    let tabs: Vec<String> = (0..w.notebook.n_pages()).filter_map(|n| w.notebook.nth_page(Some(n))).filter_map(|p| first_terminal(&p)).map(|a| a.folder().to_string_lossy().into_owned()).collect();
    // The default size follows the window's size while it isn't maximized, so it is the size to unmaximize to.
    let (width, height) = w.window.default_size();
    // A window closed by exiting its last shell saves nothing, so the next launch starts fresh.
    let windows: Vec<serde_json::Value> = if tabs.is_empty() { vec![] } else { vec![serde_json::json!({ "tabs": tabs, "width": width, "height": height, "maximized": w.window.is_maximized() })] };
    let file = session_file();
    let written = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&file, serde_json::to_string(&windows).unwrap_or_default()));
    if let Err(e) = written {
        eprintln!("oblyn-terminal: couldn't save the open tabs: {e}");
    }
}

/// `size` is the window's width, height and whether it opens maximized.
fn build(app: &gtk::Application, cwd: &Path, (width, height, maximized): (i32, i32, bool)) -> Rc<Win> {
    let window = gtk::ApplicationWindow::builder().application(app).title("Oblyn Terminal").default_width(width).default_height(height).maximized(maximized).build();
    window.add_css_class("oblyn");

    // The tab row is the title bar: +, the menu and the window buttons at its end.
    window.set_titlebar(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
    let notebook = gtk::Notebook::builder().scrollable(true).show_border(false).build();
    notebook.add_css_class("tabs");
    let new_tab = gtk::Button::from_icon_name("list-add-symbolic");
    new_tab.add_css_class("bar-button");
    new_tab.set_tooltip_text(Some("New Tab (Ctrl+Shift+T)"));
    new_tab.set_action_name(Some("win.new-tab"));
    let menu = gio::Menu::new();
    menu.append_item(&item("New Window", "win.new-window"));
    menu.append_item(&item("Split Right", "win.split-right"));
    menu.append_item(&item("Split Down", "win.split-down"));
    menu.append_item(&item("Find", "win.find"));
    menu.append_item(&item("Settings", "win.settings"));
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    end.append(&new_tab);
    let menu_button = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Menu").build();
    menu_button.add_css_class("bar-button");
    end.append(&menu_button);
    end.append(&gtk::WindowControls::new(gtk::PackType::End));
    notebook.set_action_widget(&end, gtk::PackType::End);
    drag_window_by_tabs(&notebook, &window);
    let find = TerminalFindBar::new();
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&notebook));
    overlay.add_overlay(&find.widget);
    window.set_child(Some(&crate::zoom::ZoomBin::new(&overlay)));

    let win = Rc::new(Win { window: window.clone(), notebook: notebook.clone(), find, current: RefCell::default() });
    OPEN.with(|open| open.borrow_mut().push(win.clone()));
    window.connect_destroy(|window| OPEN.with(|open| open.borrow_mut().retain(|w| &w.window != window)));
    let weak = Rc::downgrade(&win);
    window.connect_close_request(move |_| {
        if let Some(win) = weak.upgrade() {
            save_session(&win);
        }
        glib::Propagation::Proceed
    });
    add_actions(&win);
    add_keys(&win);
    // Switching tabs gives the keyboard to the tab's terminal and the window its title.
    let weak = Rc::downgrade(&win);
    notebook.connect_switch_page(move |nb, page, _| {
        let (Some(win), page) = (weak.upgrade(), page.clone()) else { return };
        if let Some(title) = nb.tab_label(&page).and_then(|l| l.first_child()).and_downcast::<crate::fade_label::FadeLabel>().map(|l| l.label().clone()) {
            win.window.set_title(Some(&title.text()));
        }
        glib::idle_add_local_once(move || {
            if let Some(area) = first_terminal(&page) {
                area.grab_focus();
            }
        });
    });
    win.new_tab(cwd);
    window.present();
    win
}

impl Win {
    fn current(&self) -> Option<TerminalArea> {
        self.current.borrow().upgrade().filter(|a| a.root().is_some())
    }

    /// Gives `area` the keyboard, and makes it current now: a terminal that isn't on screen yet gets focus only
    /// once it is.
    fn focus(&self, area: &TerminalArea) {
        *self.current.borrow_mut() = area.downgrade();
        if area.is_mapped() {
            area.grab_focus();
            return;
        }
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let h = handler.clone();
        *handler.borrow_mut() = Some(area.connect_map(move |area| {
            area.grab_focus();
            if let Some(id) = h.borrow_mut().take() {
                area.disconnect(id);
            }
        }));
    }

    /// The folder new terminals start in: the current terminal's.
    fn folder(&self) -> PathBuf {
        self.current().map(|a| a.folder()).unwrap_or_else(crate::paths::home_dir)
    }

    fn new_tab(self: &Rc<Self>, cwd: &Path) {
        let Some(area) = self.spawn(cwd) else { return };
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&scrolled(&area));
        let label = crate::fade_label::FadeLabel::new(&crate::terminal_area::tab_title(cwd, &crate::paths::home_dir()));
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("tab-close");
        close.set_tooltip_text(Some("Close Tab"));
        let tab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tab.append(&label);
        tab.append(&close);
        let weak = Rc::downgrade(self);
        let page_weak = page.downgrade();
        close.connect_clicked(move |_| {
            if let (Some(win), Some(page)) = (weak.upgrade(), page_weak.upgrade()) {
                win.close_page(&page);
            }
        });
        let n = self.notebook.append_page(&page, Some(&tab));
        self.notebook.set_tab_reorderable(&page, true);
        self.notebook.set_current_page(Some(n));
        self.focus(&area);
    }

    /// A terminal in `cwd`, wired to this window; None (said in a dialog) when the shell won't start.
    fn spawn(self: &Rc<Self>, cwd: &Path) -> Option<TerminalArea> {
        let area = match TerminalArea::spawn(cwd) {
            Ok(area) => area,
            Err(e) => {
                gtk::AlertDialog::builder().message("Couldn't start a shell").detail(e.to_string()).build().show(Some(&self.window));
                return None;
            }
        };
        let focus = gtk::EventControllerFocus::new();
        let (weak, area_weak) = (Rc::downgrade(self), area.downgrade());
        focus.connect_enter(move |_| {
            if let Some(win) = weak.upgrade() {
                *win.current.borrow_mut() = area_weak.clone();
            }
        });
        area.add_controller(focus);
        // The title names the tab (and the window, for the tab in front); None means the shell exited.
        let (weak, area_weak) = (Rc::downgrade(self), area.downgrade());
        area.connect_title(move |title| {
            let (Some(win), Some(area)) = (weak.upgrade(), area_weak.upgrade()) else { return };
            match title {
                Some(title) => win.set_title(&area, title),
                None => win.close_terminal(&area),
            }
        });
        let (find, area_weak) = (Rc::downgrade(&self.find), area.downgrade());
        area.connect_changed(move || {
            if let (Some(find), Some(area)) = (find.upgrade(), area_weak.upgrade()) {
                find.screen_changed(&area);
            }
        });
        let window = self.window.downgrade();
        area.connect_link(move |link| open_link(window.upgrade().as_ref(), link));
        self.add_context_menu(&area);
        Some(area)
    }

    fn page_of(&self, widget: &impl IsA<gtk::Widget>) -> Option<gtk::Widget> {
        let mut w = Some(widget.clone().upcast::<gtk::Widget>());
        while let Some(x) = w {
            if x.parent().as_ref() == Some(self.notebook.upcast_ref()) || self.notebook.page_num(&x).is_some() {
                return Some(x);
            }
            w = x.parent();
        }
        None
    }

    // shortcut: the tab shows the title of whichever of its terminals spoke last, not the focused one; fine until
    // splits are used heavily.
    fn set_title(&self, area: &TerminalArea, title: &str) {
        let Some(page) = self.page_of(area) else { return };
        if let Some(label) = self.notebook.tab_label(&page).and_then(|l| l.first_child()).and_downcast::<crate::fade_label::FadeLabel>().map(|l| l.label().clone()) {
            label.set_text(title);
        }
        if self.notebook.current_page() == self.notebook.page_num(&page) {
            self.window.set_title(Some(title));
        }
    }

    fn split(self: &Rc<Self>, orientation: gtk::Orientation) {
        let Some(area) = self.current() else { return };
        let Some(pane) = area.parent() else { return };
        let Some(new) = self.spawn(&area.folder()) else { return };
        let paned = gtk::Paned::new(orientation);
        paned.add_css_class("split");
        paned.set_wide_handle(false);
        replace(&pane, &paned);
        paned.set_start_child(Some(&pane));
        paned.set_end_child(Some(&scrolled(&new)));
        // Halves once it has a size: a pane split before it's on screen has none yet.
        paned.add_tick_callback(move |paned, _| {
            let size = if paned.orientation() == gtk::Orientation::Horizontal { paned.width() } else { paned.height() };
            if size == 0 {
                return glib::ControlFlow::Continue;
            }
            paned.set_position(size / 2);
            glib::ControlFlow::Break
        });
        self.focus(&new);
    }

    /// Ctrl+Shift+W: closes the current terminal, which ends its shell.
    fn close_current(&self) {
        if let Some(area) = self.current() {
            self.close_terminal(&area);
        }
    }

    /// Takes `area`'s pane out: its sibling takes the split's place, or the tab closes when it was the only one.
    fn close_terminal(&self, area: &TerminalArea) {
        let Some(pane) = area.parent() else { return };
        let Some(parent) = pane.parent() else { return };
        if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
            let sibling = if paned.start_child().as_ref() == Some(&pane) { paned.end_child() } else { paned.start_child() };
            // Focus off the closing pane first: GTK complains when a Paned loses the child that has it.
            if let Some(next) = sibling.as_ref().and_then(first_terminal) {
                next.grab_focus();
            }
            paned.set_start_child(None::<&gtk::Widget>);
            paned.set_end_child(None::<&gtk::Widget>);
            if let Some(sibling) = sibling {
                replace(paned.upcast_ref(), &sibling);
                if let Some(next) = first_terminal(&sibling) {
                    self.focus(&next);
                }
            }
        } else if let Some(page) = self.page_of(&pane) {
            self.close_page(&page);
        }
    }

    fn close_page(&self, page: &impl IsA<gtk::Widget>) {
        if let Some(n) = self.notebook.page_num(page) {
            self.notebook.remove_page(Some(n));
        }
        if self.notebook.n_pages() == 0 {
            self.window.close();
        }
    }

    fn add_context_menu(self: &Rc<Self>, area: &TerminalArea) {
        let model = gio::Menu::new();
        let edit = gio::Menu::new();
        edit.append_item(&item("Copy", "win.copy"));
        edit.append_item(&item("Paste", "win.paste"));
        model.append_section(None, &edit);
        let panes = gio::Menu::new();
        panes.append_item(&item("Split Right", "win.split-right"));
        panes.append_item(&item("Split Down", "win.split-down"));
        panes.append_item(&item("New Tab", "win.new-tab"));
        model.append_section(None, &panes);
        let more = gio::Menu::new();
        more.append_item(&item("Find", "win.find"));
        more.append_item(&item("Clear", "win.clear"));
        more.append_item(&item("Close", "win.close"));
        model.append_section(None, &more);
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let area_weak = area.downgrade();
        click.connect_pressed(move |_, _, x, y| {
            let Some(area) = area_weak.upgrade() else { return };
            area.grab_focus();
            let popover = gtk::PopoverMenu::from_model(Some(&model));
            popover.set_parent(&area);
            popover.set_has_arrow(false);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.connect_closed(|p| {
                let p = p.clone();
                // Unparented after the action runs: the popover's closed signal comes first.
                glib::idle_add_local_once(move || p.unparent());
            });
            popover.popup();
        });
        area.add_controller(click);
    }
}

/// A menu item showing its shortcut (from KEYS); the shortcut itself is handled by `add_keys`.
fn item(label: &str, action: &str) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    if let Some((_, accel)) = KEYS.iter().find(|(a, _)| *a == action) {
        item.set_attribute_value("accel", Some(&accel.to_variant()));
    }
    item
}

/// Puts `new` where `old` is in the pane tree (a page's Box or a split), taking `old` out.
fn replace(old: &gtk::Widget, new: &impl IsA<gtk::Widget>) {
    let Some(parent) = old.parent() else { return };
    if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
        if paned.start_child().as_ref() == Some(old) {
            paned.set_start_child(Some(new));
        } else {
            paned.set_end_child(Some(new));
        }
    } else if let Some(b) = parent.downcast_ref::<gtk::Box>() {
        b.remove(old);
        b.append(new);
    }
}

/// The first terminal under `widget`, depth first.
fn first_terminal(widget: &impl IsA<gtk::Widget>) -> Option<TerminalArea> {
    let widget = widget.as_ref();
    if let Some(area) = widget.downcast_ref::<TerminalArea>() {
        return Some(area.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = first_terminal(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn open_link(window: Option<&gtk::ApplicationWindow>, link: &Link) {
    match link {
        Link::Url(url) => gtk::UriLauncher::new(url).launch(window, None::<&gio::Cancellable>, |_| {}),
        Link::File { path, .. } | Link::Folder(path) => open_file(window, path),
    }
}

/// Opens `path` in the app the system picks for it. Windows often has none for .json, so Notepad stands in there.
fn open_file(window: Option<&gtk::ApplicationWindow>, path: &Path) {
    let file = gio::File::for_path(path);
    #[cfg_attr(not(windows), allow(unused_variables))]
    let path = path.to_path_buf();
    gtk::FileLauncher::new(Some(&file)).launch(window, None::<&gio::Cancellable>, move |result| {
        if let Err(e) = result {
            #[cfg(windows)]
            if std::process::Command::new("notepad.exe").arg(&path).spawn().is_ok() {
                return;
            }
            eprintln!("oblyn-terminal: couldn't open {}: {e}", path.display());
        }
    });
}

fn add_actions(win: &Rc<Win>) {
    let action = |name: &str, f: fn(&Rc<Win>)| {
        let a = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(win);
        a.connect_activate(move |_, _| {
            if let Some(win) = weak.upgrade() {
                f(&win);
            }
        });
        win.window.add_action(&a);
    };
    action("new-tab", |w| w.new_tab(&w.folder()));
    action("new-window", |w| {
        if let Some(app) = w.window.application() {
            open(&app, &w.folder());
        }
    });
    action("close", |w| w.close_current());
    action("split-right", |w| w.split(gtk::Orientation::Horizontal));
    action("split-down", |w| w.split(gtk::Orientation::Vertical));
    action("find", |w| {
        if let Some(area) = w.current() {
            w.find.attach(&area);
        }
    });
    action("clear", |w| {
        if let Some(area) = w.current() {
            area.clear();
        }
    });
    action("copy", |w| {
        if let Some(area) = w.current() {
            area.copy();
        }
    });
    action("paste", |w| {
        if let Some(area) = w.current() {
            area.paste();
        }
    });
    action("settings", |w| crate::settings_window::present(&w.window));
    action("settings-file", |w| open_file(Some(&w.window), &crate::settings::ensure_file()));
    action("zoom-in", |_| crate::zoom::step(1));
    action("zoom-out", |_| crate::zoom::step(-1));
    action("zoom-reset", |_| crate::zoom::step(0));
}

/// The tab row's empty part acts as a title bar: dragging it moves the window, double-clicking it maximizes.
fn drag_window_by_tabs(notebook: &gtk::Notebook, window: &gtk::ApplicationWindow) {
    // Empty bar: inside the notebook's header, but not on a tab or a button.
    fn on_bar(nb: &gtk::Notebook, x: f64, y: f64) -> bool {
        let mut w = nb.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(x) = w {
            if x == *nb.upcast_ref::<gtk::Widget>() || x.css_name() == "tab" || x.is::<gtk::Button>() {
                return false;
            }
            if x.css_name() == "header" {
                return true;
            }
            w = x.parent();
        }
        false
    }
    let drag = gtk::GestureDrag::new();
    let win = window.downgrade();
    drag.connect_drag_update(move |g, dx, dy| {
        let (Some(window), Some((x, y))) = (win.upgrade(), g.start_point()) else { return };
        let Some(nb) = g.widget().and_downcast::<gtk::Notebook>() else { return };
        if dx.hypot(dy) < 8.0 || !on_bar(&nb, x, y) {
            return;
        }
        let (Some(toplevel), Some(device)) = (window.surface().and_downcast::<gdk::Toplevel>(), g.device()) else { return };
        let Some(p) = nb.compute_point(&window, &gtk::graphene::Point::new(x as f32, y as f32)) else { return };
        let (sx, sy) = window.surface_transform();
        g.set_state(gtk::EventSequenceState::Claimed);
        toplevel.begin_move(&device, g.current_button() as i32, p.x() as f64 + sx, p.y() as f64 + sy, g.current_event_time());
        g.reset();
    });
    notebook.add_controller(drag);
    let click = gtk::GestureClick::new();
    let win = window.downgrade();
    click.connect_pressed(move |g, n, x, y| {
        let (Some(window), Some(nb)) = (win.upgrade(), g.widget().and_downcast::<gtk::Notebook>()) else { return };
        if n == 2 && on_bar(&nb, x, y) {
            if window.is_maximized() { window.unmaximize() } else { window.maximize() }
        }
    });
    notebook.add_controller(click);
}

/// Shortcuts, taken before the terminal sees the key (so the shell never gets them), and listed in the menus.
fn add_keys(win: &Rc<Win>) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
    shortcuts.set_scope(gtk::ShortcutScope::Local);
    let add = |trigger: &str, action: &str| {
        if let Some(trigger) = gtk::ShortcutTrigger::parse_string(trigger) {
            shortcuts.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(gtk::NamedAction::new(action))));
        }
    };
    for (action, accel) in KEYS {
        add(accel, action);
    }
    // Ctrl++ on keyboards where + is shifted =.
    add("<Ctrl>plus", "win.zoom-in");
    add("<Ctrl>KP_Add", "win.zoom-in");
    add("<Ctrl>KP_Subtract", "win.zoom-out");
    win.window.add_controller(shortcuts);

    // Tabs and panes: Ctrl+PageUp/PageDown, Alt+1..9, and Ctrl+Alt+arrows to the pane that way.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(win);
    keys.connect_key_pressed(move |_, key, _, state| {
        let Some(win) = weak.upgrade() else { return glib::Propagation::Proceed };
        let mods = state & (gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK);
        let nb = &win.notebook;
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let alt = gdk::ModifierType::ALT_MASK;
        match key {
            gdk::Key::Page_Up if mods == ctrl => nb.prev_page(),
            gdk::Key::Page_Down if mods == ctrl => nb.next_page(),
            k if mods == alt && (gdk::Key::_1..=gdk::Key::_9).contains(&k) => {
                let n = k.to_unicode().and_then(|c| c.to_digit(10)).unwrap_or(1) as u32 - 1;
                if n >= nb.n_pages() {
                    return glib::Propagation::Proceed;
                }
                nb.set_current_page(Some(n));
            }
            gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down if mods == ctrl | alt => {
                let dir = match key {
                    gdk::Key::Left => gtk::DirectionType::Left,
                    gdk::Key::Right => gtk::DirectionType::Right,
                    gdk::Key::Up => gtk::DirectionType::Up,
                    _ => gtk::DirectionType::Down,
                };
                win.window.child_focus(dir);
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    win.window.add_controller(keys);
}

/// For the screenshot hook: types into the window's current terminal.
pub fn type_text(window: &gtk::Window, text: &str) {
    if let Some(area) = gtk::prelude::GtkWindowExt::focus(window).and_downcast::<TerminalArea>() {
        area.type_text(text);
    }
}

/// For the screenshot hook: Tab, as the completion menu sees it.
pub fn press_tab(window: &gtk::Window) {
    if let Some(area) = gtk::prelude::GtkWindowExt::focus(window).and_downcast::<TerminalArea>() {
        area.press_key(gdk::Key::Tab);
    }
}
