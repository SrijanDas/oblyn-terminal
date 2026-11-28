//! A terminal as a GTK widget: oblyn-terminal runs the shell and keeps its screen, gpu_frame draws it. The widget
//! also highlights Find in Terminal's matches and opens the file, folder or URL under a Ctrl+click.

use crate::gpu_frame::{scale_of, shared, Surface};
use gtk::subclass::prelude::*;
use gtk::glib::translate::IntoGlib;
use gtk::{gdk, gio, glib, prelude::*};
use crate::completion::Completions;
use oblyn_terminal::{CommandLine, Key, Link, Mods, ShellEvent, SpawnOptions, TermEvent, Terminal};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

thread_local! {
    /// Every terminal widget, to restyle when Settings change.
    /// Ctrl+scroll over any terminal.
    static FONT_ZOOM: crate::zoom::FontZoom = const { crate::zoom::FontZoom::new() };
    static ALL: RefCell<Vec<glib::WeakRef<TerminalArea>>> = const { RefCell::new(Vec::new()) };
}

/// Applies the terminal font from `settings` to every open terminal and redraws them (for a new theme too).
pub fn apply_settings(settings: &crate::settings::Settings) {
    let font = settings.terminal_font();
    ALL.with(|all| {
        all.borrow_mut().retain(|weak| {
            let Some(area) = weak.upgrade() else { return false };
            area.with_term(|t| t.set_font(font.clone()));
            true
        })
    });
}

/// Told the terminal's title as programs set it, and None when its shell exits.
type TitleHandler = Rc<dyn Fn(Option<&str>)>;
type LinkHandler = Box<dyn Fn(&Link)>;

pub struct State {
    term: Terminal,
    surface: Surface,
    on_title: Vec<TitleHandler>,
    /// The folder the shell started in, for links before the shell has said where it is.
    start_dir: PathBuf,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TerminalArea {
        pub state: RefCell<Option<State>>,
        /// The completion menu and history suggestion, fed by the shell integration's reports.
        pub completions: RefCell<Option<Rc<Completions>>>,
        /// Told every time the screen changed (for a find bar to search again).
        pub on_changed: RefCell<Vec<Box<dyn Fn()>>>,
        /// Opens what a Ctrl+click landed on.
        pub on_link: RefCell<Option<LinkHandler>>,
        /// The adjustment GTK's scrollbar shows the scrollback position on (the terminal is in a ScrolledWindow),
        /// in lines.
        pub scroll: crate::scrollable::Scroll,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TerminalArea {
        const NAME: &'static str = "OblynTerminalArea";
        type Type = super::TerminalArea;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);
    }

    impl ObjectImpl for TerminalArea {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: std::sync::OnceLock<Vec<glib::ParamSpec>> = std::sync::OnceLock::new();
            PROPERTIES.get_or_init(crate::scrollable::properties)
        }

        // The scrollbar moved: the view goes that far through the scrollback.
        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            let area = self.obj().downgrade();
            self.scroll.set_property(value, pspec, move |top| {
                if let Some(area) = area.upgrade() {
                    area.with_term(|t| {
                        let (history, _, _) = t.scrollback();
                        t.scroll_to_offset(history.saturating_sub(top.round().max(0.0) as usize));
                    });
                }
            });
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            self.scroll.property(pspec)
        }

        fn dispose(&self) {
            self.completions.borrow_mut().take();
            // The completion menu is a popover parented here.
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl ScrollableImpl for TerminalArea {}

    impl WidgetImpl for TerminalArea {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            let mut child = self.obj().first_child();
            while let Some(c) = child {
                if let Some(popover) = c.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = c.next_sibling();
            }
        }
    }
}

/// A terminal tab's name: the folder the shell is in, "~" at home.
pub fn tab_title(cwd: &Path, home: &Path) -> String {
    if cwd == home {
        return "~".into();
    }
    cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| cwd.to_string_lossy().into_owned())
}

glib::wrapper! {
    pub struct TerminalArea(ObjectSubclass<imp::TerminalArea>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl TerminalArea {
    /// Starts the shell from settings (or the user's own) in `cwd`.
    pub fn spawn(cwd: &Path) -> std::io::Result<TerminalArea> {
        let (tx, rx) = async_channel::unbounded();
        let settings = crate::settings::current();
        // Oblyn's prompt, with an arrow the terminal's font can draw, when Settings asks for it.
        let mut env = Vec::new();
        // Started from a terminal that already shows Oblyn's prompt, the app inherits its OBLYN_PROMPT; "shell"
        // has to take it away again.
        let unset = if settings.oblyn_prompt() { Vec::new() } else { vec!["OBLYN_PROMPT".to_string(), "OBLYN_PROMPT_ARROW".to_string()] };
        if settings.oblyn_prompt() {
            let family = settings.terminal_family();
            let arrow = shared().map(|s| oblyn_terminal::prompt_arrow(&mut s.fonts.borrow_mut(), &family)).unwrap_or("->");
            env.push(("OBLYN_PROMPT".to_string(), "1".to_string()));
            env.push(("OBLYN_PROMPT_ARROW".to_string(), arrow.to_string()));
        }
        let options = SpawnOptions { env, integration: settings.bool(crate::settings::TERMINAL_SHELL_INTEGRATION), scrollback: settings.terminal_scrollback(), args: None, unset };
        let mut term = Terminal::spawn_opts(cwd, settings.terminal_shell(), options, move |event| {
            let _ = tx.send_blocking(event);
        })?;
        term.set_font(settings.terminal_font());
        let area: TerminalArea = glib::Object::builder().build();
        ALL.with(|all| all.borrow_mut().push(area.downgrade()));
        area.set_focusable(true);
        area.set_can_focus(true);
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_cursor_from_name(Some("text"));
        area.set_accessible_role(gtk::AccessibleRole::Terminal);
        *area.imp().state.borrow_mut() = Some(State {
            term,
            surface: Surface::default(),
            on_title: Vec::new(),
            start_dir: cwd.to_path_buf(),
        });

        // The pty's thread reports changes; the main loop redraws and passes the rest on.
        let weak = area.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                let Some(area) = weak.upgrade() else { break };
                let completions = area.imp().completions.borrow().clone();
                match event {
                    TermEvent::Wakeup => {
                        area.queue_draw();
                        for f in area.imp().on_changed.borrow().iter() {
                            f();
                        }
                        if let Some(c) = completions {
                            c.screen_changed();
                        }
                    }
                    TermEvent::Shell(e) => {
                        match &e {
                            // The tab is named after the folder the shell is in, known at each prompt (OSC 7).
                            ShellEvent::Prompt => {
                                let cwd = area.imp().state.borrow().as_ref().and_then(|s| s.term.cwd());
                                if let Some(cwd) = cwd {
                                    area.tell_title(Some(&tab_title(&cwd, &crate::paths::home_dir())));
                                }
                            }
                            _ => {}
                        }
                        if let Some(c) = completions {
                            c.shell_event(e);
                        }
                    }
                    // A program's own title (OSC 0/2: ssh, vim) names the tab until the next prompt; an empty one means
                    // the folder again.
                    TermEvent::Title(title) => {
                        let title = if title.trim().is_empty() { tab_title(&area.folder(), &crate::paths::home_dir()) } else { title };
                        area.tell_title(Some(&title));
                    }
                    TermEvent::Copy(text) => area.clipboard().set_text(&text),
                    // The desktop turns the error bell into a sound, a flash, or nothing.
                    TermEvent::Bell => WidgetExt::error_bell(&area),
                    TermEvent::Exited(_) => {
                        if let Some(state) = area.imp().state.borrow_mut().as_mut() {
                            state.term.set_exited();
                        }
                        if let Some(c) = completions {
                            c.hide();
                        }
                        area.tell_title(None);
                        break;
                    }
                }
            }
        });
        area.wire_input();
        *area.imp().completions.borrow_mut() = Some(Completions::new(&area));
        Ok(area)
    }

    /// The command line being typed at a prompt, if the shell is at one.
    pub fn command_line(&self) -> Option<CommandLine> {
        self.imp().state.borrow().as_ref().and_then(|s| s.term.command_line())
    }

    /// The shell's working directory, as its integration reported it.
    pub fn cwd(&self) -> Option<PathBuf> {
        self.imp().state.borrow().as_ref().and_then(|s| s.term.cwd())
    }

    /// The folder the shell is in, or started in when it hasn't said.
    pub fn folder(&self) -> PathBuf {
        self.imp().state.borrow().as_ref().map(|s| s.term.cwd().unwrap_or_else(|| s.start_dir.clone())).unwrap_or_default()
    }

    /// The cursor cell's top-left, in logical pixels; None while scrolled back.
    pub fn caret(&self) -> Option<(f32, f32)> {
        self.imp().state.borrow().as_ref().and_then(|s| s.term.caret())
    }

    pub fn cell_width(&self) -> f32 {
        self.imp().state.borrow().as_ref().map_or(8.0, |s| s.term.cell_width())
    }

    pub fn line_height(&self) -> f32 {
        self.imp().state.borrow().as_ref().map_or(20.0, |s| s.term.line_height())
    }

    pub fn scrolled_back(&self) -> bool {
        self.imp().state.borrow().as_ref().is_some_and(|s| s.term.scrolled_back())
    }

    pub fn alternate_screen(&self) -> bool {
        self.imp().state.borrow().as_ref().is_some_and(|s| s.term.alternate_screen())
    }

    /// The history suggestion to show in grey after the cursor.
    pub fn set_suggestion(&self, text: Option<&str>) {
        self.with_term(|t| t.set_suggestion(text));
    }

    /// Calls `f` with the title programs set (an empty one means "the default"), and with None when the shell exits.
    pub fn connect_title(&self, f: impl Fn(Option<&str>) + 'static) {
        if let Some(state) = self.imp().state.borrow_mut().as_mut() {
            state.on_title.push(Rc::new(f));
        }
    }

    fn tell_title(&self, title: Option<&str>) {
        // The handlers can remove this terminal (the shell exited), which touches its state again, so the state
        // isn't borrowed while they run.
        let handlers = self.imp().state.borrow().as_ref().map(|s| s.on_title.clone()).unwrap_or_default();
        for f in handlers {
            f(title);
        }
    }

    /// Sends text as if typed.
    pub fn type_text(&self, text: &str) {
        self.with_term(|t| t.text(text, false));
    }

    /// Copies the selection to the clipboard.
    pub fn copy(&self) {
        if let Some(text) = self.imp().state.borrow().as_ref().and_then(|s| s.term.selection_text()) {
            self.clipboard().set_text(&text);
        }
    }

    pub fn paste(&self) {
        self.paste_from(self.clipboard());
    }

    /// Clears the screen and scrollback, then asks the shell to redraw its prompt.
    pub fn clear(&self) {
        self.with_term(|t| t.clear_all());
    }

    fn with_term<T>(&self, f: impl FnOnce(&mut Terminal) -> T) -> Option<T> {
        let result = self.imp().state.borrow_mut().as_mut().map(|s| f(&mut s.term));
        self.queue_draw();
        result
    }

    /// Calls `f` whenever the screen changes.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.imp().on_changed.borrow_mut().push(Box::new(f));
    }

    /// Sets what a Ctrl+click on a link does.
    pub fn connect_link(&self, f: impl Fn(&Link) + 'static) {
        *self.imp().on_link.borrow_mut() = Some(Box::new(f));
    }

    // ------------------------------------------------------------ find

    /// Searches the screen and scrollback, highlighting the matches with the one nearest the bottom current (where
    /// the latest output is). Returns how many, or the regex's complaint.
    pub fn search(&self, query: &str, case_sensitive: bool, regex: bool) -> Result<usize, String> {
        let found = self.imp().state.borrow().as_ref().map(|s| s.term.search(query, case_sensitive, regex)).unwrap_or(Ok(Vec::new()))?;
        let n = found.len();
        let current = n.checked_sub(1);
        self.with_term(|t| t.set_find(found, current));
        if current.is_some() {
            self.show_match(n - 1);
        }
        Ok(n)
    }

    /// Reveals and selects match `index` of the last search.
    pub fn show_match(&self, index: usize) {
        self.with_term(|t| {
            if let Some(&(row, start, end)) = t.find_matches().get(index) {
                t.set_find_current(Some(index));
                t.reveal_row(row);
                t.select_cells(row, start, end);
            }
        });
    }

    pub fn clear_find(&self) {
        self.with_term(|t| {
            t.clear_find();
            t.clear_selection();
        });
    }

    // ------------------------------------------------------------ links

    /// The link under a point in the widget, as (row, first column, column after the last) and what it opens.
    fn link_at(&self, x: f64, y: f64) -> Option<((usize, usize, usize), Link)> {
        let guard = self.imp().state.borrow();
        let s = guard.as_ref()?;
        let (row, col) = s.term.cell_at(x as f32, y as f32);
        let (text, cols) = s.term.row_text(row);
        let at = cols.iter().position(|&c| c == col)?;
        let cwd = s.term.cwd().unwrap_or_else(|| s.start_dir.clone());
        let exists = |p: &Path| std::fs::metadata(p).ok().map(|m| m.is_dir());
        let (range, link) = oblyn_terminal::links::link_at(&text, at, &cwd, &crate::paths::home_dir(), &exists)?;
        let start = cols[range.start];
        let end = cols.get(range.end).copied().unwrap_or(cols[range.end - 1] + 1);
        Some(((row, start, end), link))
    }

    /// Underlines the link under the pointer while Ctrl is held, with a pointing hand.
    fn hover(&self, x: f64, y: f64, ctrl: bool) {
        let link = if ctrl { self.link_at(x, y).map(|(cells, _)| cells) } else { None };
        let current = self.imp().state.borrow().as_ref().and_then(|s| s.term.hover_link());
        if link != current {
            self.with_term(|t| t.set_hover_link(link));
            self.set_cursor_from_name(Some(if link.is_some() { "pointer" } else { "text" }));
        }
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let Some(shared) = shared() else { return };
        let (w, h) = (self.width() as f32, self.height() as f32);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let scale = scale_of(self);
        let focused = self.has_focus();
        let mut state = self.imp().state.borrow_mut();
        let Some(State { term, surface, .. }) = state.as_mut() else { return };
        let mut fonts = shared.fonts.borrow_mut();
        term.resize(&mut fonts, w, h, scale);
        let theme = shared.theme();
        let frame = term.frame(&mut fonts, &theme.terminal, focused);
        surface.present(self, &shared, &mut fonts, &frame, scale, snapshot);
        drop((fonts, state));
        // GTK's scrollbar follows, in lines: the top of the screen within scrollback plus screen.
        self.imp().scroll.sync_later(
            self,
            |area: &TerminalArea| Some(&area.imp().scroll),
            |area: &TerminalArea| {
                let (history, offset, rows) = area.imp().state.borrow().as_ref()?.term.scrollback();
                Some(((history - offset.min(history)) as f64, (history + rows) as f64, rows as f64, 1.0))
            },
        );
    }

    fn wire_input(&self) {
        let im = gtk::IMMulticontext::new();
        im.set_client_widget(Some(self));
        let keys = gtk::EventControllerKey::new();
        keys.set_im_context(Some(&im));
        let area = self.downgrade();
        im.connect_commit(move |_, text| {
            if let Some(area) = area.upgrade() {
                area.with_term(|t| t.text(text, false));
            }
        });
        let area = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(area) = area.upgrade() else { return glib::Propagation::Proceed };
            if area.key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        // Ctrl let go: the link under the pointer isn't one any more.
        let area = self.downgrade();
        keys.connect_key_released(move |_, key, _, _| {
            if matches!(key, gdk::Key::Control_L | gdk::Key::Control_R) {
                if let Some(area) = area.upgrade() {
                    area.hover(0.0, 0.0, false);
                }
            }
        });
        self.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let (im_in, area) = (im.clone(), self.downgrade());
        focus.connect_enter(move |_| {
            im_in.focus_in();
            if let Some(a) = area.upgrade() {
                a.queue_draw();
                if let Some(c) = a.imp().completions.borrow().clone() {
                    c.render();
                }
            }
        });
        let area = self.downgrade();
        focus.connect_leave(move |_| {
            im.focus_out();
            if let Some(a) = area.upgrade() {
                a.queue_draw();
                if let Some(c) = a.imp().completions.borrow().clone() {
                    c.hide();
                }
            }
        });
        self.add_controller(focus);
        self.connect_unmap(|area| {
            if let Some(c) = area.imp().completions.borrow().clone() {
                c.hide();
            }
        });
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        let area = self.downgrade();
        click.connect_pressed(move |gesture, count, x, y| {
            let Some(area) = area.upgrade() else { return };
            area.grab_focus();
            // Ctrl+click opens the link under the pointer.
            if gesture.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                if let Some((_, link)) = area.link_at(x, y) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    if let Some(f) = area.imp().on_link.borrow().as_ref() {
                        f(&link);
                    }
                    return;
                }
            }
            area.with_term(|t| {
                if count == 1 {
                    t.clear_selection();
                }
                t.select_start(x as f32, y as f32, count as u32);
            });
        });
        self.add_controller(click);

        let drag = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
        let area = self.downgrade();
        drag.connect_drag_update(move |gesture, dx, dy| {
            let (Some(area), Some((x, y))) = (area.upgrade(), gesture.start_point()) else { return };
            if gesture.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return;
            }
            area.with_term(|t| t.select_to((x + dx) as f32, (y + dy) as f32));
        });
        self.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        let area = self.downgrade();
        motion.connect_motion(move |controller, x, y| {
            if let Some(area) = area.upgrade() {
                area.hover(x, y, controller.current_event_state().contains(gdk::ModifierType::CONTROL_MASK));
            }
        });
        let area = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(area) = area.upgrade() {
                area.hover(0.0, 0.0, false);
            }
        });
        self.add_controller(motion);

        // Middle click pastes the primary selection, as on every Linux terminal.
        let middle = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
        let area = self.downgrade();
        middle.connect_pressed(move |_, _, _, _| {
            if let Some(area) = area.upgrade() {
                area.paste_from(area.primary_clipboard());
            }
        });
        self.add_controller(middle);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::KINETIC);
        let area = self.downgrade();
        let carry = Cell::new(0.0f64);
        scroll.connect_scroll(move |controller, _, dy| {
            let Some(area) = area.upgrade() else { return glib::Propagation::Proceed };
            if controller.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                let size = crate::settings::current().terminal_font().size;
                if let Some(size) = FONT_ZOOM.with(|z| z.scroll(size, controller.unit(), dy)) {
                    // Saving applies it to every terminal.
                    if let Err(e) = crate::settings::set(crate::settings::TERMINAL_FONT_SIZE, (size as f64).into()) {
                        eprintln!("oblyn-terminal: {e}");
                    }
                }
                return glib::Propagation::Stop;
            }
            // Wheels report notches (3 lines each); touchpads report pixels, gathered into whole lines.
            let lines = if controller.unit() == gdk::ScrollUnit::Wheel {
                dy * 3.0
            } else {
                let lh = area.imp().state.borrow().as_ref().map(|s| s.term.line_height() as f64).unwrap_or(20.0);
                carry.set(carry.get() + dy / lh);
                let whole = carry.get().trunc();
                carry.set(carry.get() - whole);
                whole
            };
            if lines != 0.0 {
                area.with_term(|t| t.scroll(-(lines as i32)));
            }
            glib::Propagation::Stop
        });
        self.add_controller(scroll);
    }

    fn paste_from(&self, clipboard: gdk::Clipboard) {
        let area = self.downgrade();
        clipboard.read_text_async(None::<&gio::Cancellable>, move |text| {
            if let (Some(area), Ok(Some(text))) = (area.upgrade(), text) {
                area.with_term(|t| t.text(&text, true));
            }
        });
    }

    /// A key with no modifiers, as if pressed (for the screenshot hook).
    pub fn press_key(&self, key: gdk::Key) {
        self.key(key, gdk::ModifierType::empty());
    }

    /// Handles a key the input method didn't take. Returns whether it was used.
    fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        // The completion menu and suggestion get the keys they use first (↑ ↓ Tab → Escape while showing).
        let completions = self.imp().completions.borrow().clone();
        if completions.is_some_and(|c| c.key(key, state)) {
            return true;
        }
        let mods = Mods {
            shift: state.contains(gdk::ModifierType::SHIFT_MASK),
            alt: state.contains(gdk::ModifierType::ALT_MASK),
            ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        };
        // Ctrl+Shift+C and V copy and paste, as Linux terminals do (Ctrl+C belongs to the program).
        if mods.ctrl && mods.shift {
            match key.to_lower() {
                gdk::Key::c => {
                    self.copy();
                    return true;
                }
                gdk::Key::v => {
                    self.paste();
                    return true;
                }
                _ => {}
            }
        }
        let k = match key {
            gdk::Key::Return | gdk::Key::KP_Enter => Key::Enter,
            gdk::Key::BackSpace => Key::Backspace,
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => Key::Tab,
            gdk::Key::Escape => Key::Escape,
            gdk::Key::Up | gdk::Key::KP_Up => Key::Up,
            gdk::Key::Down | gdk::Key::KP_Down => Key::Down,
            gdk::Key::Left | gdk::Key::KP_Left => Key::Left,
            gdk::Key::Right | gdk::Key::KP_Right => Key::Right,
            gdk::Key::Home | gdk::Key::KP_Home => Key::Home,
            gdk::Key::End | gdk::Key::KP_End => Key::End,
            gdk::Key::Page_Up => Key::PageUp,
            gdk::Key::Page_Down => Key::PageDown,
            gdk::Key::Insert => Key::Insert,
            gdk::Key::Delete | gdk::Key::KP_Delete => Key::Delete,
            k if (gdk::Key::F1..=gdk::Key::F12).contains(&k) => Key::F((k.into_glib() - gdk::Key::F1.into_glib() + 1) as u8),
            // With Ctrl or Alt, letters are control codes or escaped; plain text comes through the input method.
            k if mods.ctrl || mods.alt => match k.to_unicode() {
                Some(c) => Key::Char(c),
                None => return false,
            },
            _ => return false,
        };
        self.with_term(|t| t.key(&k, mods)).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_is_named_after_the_folder_the_shell_is_in() {
        let home = Path::new("/home/me");
        assert_eq!(tab_title(Path::new("/home/me/Code/oblyn"), home), "oblyn");
        assert_eq!(tab_title(home, home), "~");
        assert_eq!(tab_title(Path::new("/"), home), "/");
    }
}
