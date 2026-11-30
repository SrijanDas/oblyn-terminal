//! Oblyn Terminal's GTK 4 shell over the shared crates, the app on Linux and Windows: `apps/linux` and
//! `apps/windows` are each a `main` that calls [`run`], plus their platform's packaging.

mod completion;
mod fade_label;
mod gpu_frame;
pub mod paths;
mod scrollable;
mod settings;
mod settings_window;
mod terminal_area;
mod terminal_find;
mod themes;
mod window;
mod zoom;

pub use gtk::glib;
use gtk::{gdk, gio, prelude::*};

const APP_ID: &str = "io.github.srijandas.OblynTerminal";

/// Startup timing: with `OBLYN_TERMINAL_TRACE` set, each phase of a launch prints how long after the start it
/// ended, to measure against the startup budget.
pub mod trace {
    use std::sync::OnceLock;
    use std::time::Instant;

    static START: OnceLock<Option<Instant>> = OnceLock::new();

    pub fn mark(phase: &str) {
        if let Some(start) = START.get_or_init(|| std::env::var_os("OBLYN_TERMINAL_TRACE").map(|_| Instant::now())) {
            eprintln!("oblyn-terminal startup: {:>6} ms  {phase}", start.elapsed().as_millis());
        }
    }
}

/// Runs the app until its last window closes. `oblyn-terminal [folder]` opens a window there; a second launch
/// opens its window in the first one's process, which saves the memory of another GPU device and font set.
pub fn run() -> glib::ExitCode {
    trace::mark("main");
    // GTK on Windows draws with OpenGL but starts Vulkan first just to look, waking every GPU and loading every
    // Vulkan layer installed: hundreds of milliseconds of the first frame. Skipped unless someone chose otherwise.
    #[cfg(windows)]
    if std::env::var_os("GDK_DISABLE").is_none() && std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GDK_DISABLE", "vulkan");
    }
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
    // A screenshot run is its own instance: it mustn't hand its window to one already running.
    if std::env::var_os("OBLYN_TERMINAL_SCREENSHOT").is_some() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = gtk::Application::builder().application_id(APP_ID).flags(flags).build();
    app.connect_startup(|_| {
        load_css();
        settings::watch();
        apply_settings(&settings::current());
        settings::connect_changed(apply_settings);
        trace::mark("settings applied");
    });
    app.connect_activate(|app| {
        // The first window of a launch brings back the last session's tabs; a screenshot run starts clean.
        let restored = app.windows().is_empty() && std::env::var_os("OBLYN_TERMINAL_SCREENSHOT").is_none() && window::restore(app);
        if !restored {
            let cwd = std::env::current_dir().ok().filter(|d| d.is_dir()).unwrap_or_else(paths::home_dir);
            window::open(app, &cwd);
        }
        trace::mark("window presented");
        if let Some(win) = app.active_window() {
            win.add_tick_callback(|_, _| {
                trace::mark("first frame");
                glib::ControlFlow::Break
            });
            screenshot(&win);
        }
    });
    app.connect_open(|app, files, _| {
        for file in files {
            let path = file.path().filter(|p| p.is_dir()).unwrap_or_else(paths::home_dir);
            window::open(app, &path);
        }
    });
    // The GPU and fonts start now on their own threads, alongside GTK's start-up rather than after it.
    gpu_frame::prewarm();
    app.run()
}

fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    let display = gdk::Display::default().expect("a display to run on");
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    // The colour theme's palette goes above style.css, so its @define-colors win.
    THEME_CSS.with(|(theme, _)| gtk::style_context_add_provider_for_display(&display, theme, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1));
}

thread_local! {
    /// The colour theme's palette for the window, above style.css; and the theme it was made from.
    static THEME_CSS: (gtk::CssProvider, std::cell::RefCell<Option<String>>) = (gtk::CssProvider::new(), Default::default());
}

/// Applies `settings`: the zoom, the colour theme (to the window and the terminals) and the terminal font.
fn apply_settings(settings: &settings::Settings) {
    zoom::set_from_settings(settings.zoom());
    let name = settings.string(settings::COLOR_THEME);
    let changed = THEME_CSS.with(|(_, applied)| applied.borrow().as_deref() != Some(name.as_str()));
    if changed {
        let loaded = themes::load(&name);
        THEME_CSS.with(|(provider, applied)| {
            provider.load_from_string(&loaded.ui_css);
            *applied.borrow_mut() = Some(name.clone());
        });
        if let Some(gtk_settings) = gtk::Settings::default() {
            gtk_settings.set_gtk_application_prefer_dark_theme(loaded.theme.dark);
        }
        // At startup the GPU is still being made off the main thread, and takes the theme from settings when done.
        if let Some(shared) = gpu_frame::shared_if_made() {
            shared.set_theme(&name, loaded.theme);
        }
    }
    terminal_area::apply_settings(settings);
}

/// For checking the app without a person at it: with `OBLYN_TERMINAL_SCREENSHOT=out.png`, types
/// `OBLYN_TERMINAL_TYPE` into the terminal after 2 s (a trailing `\t` presses Tab once the shell has echoed it),
/// saves the front window as a PNG 2 s later, and quits. `OBLYN_TERMINAL_ACTIONS` runs window actions before typing.
fn screenshot(win: &gtk::Window) {
    let Some(out) = std::env::var_os("OBLYN_TERMINAL_SCREENSHOT") else { return };
    let weak = win.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
        let Some(win) = weak.upgrade() else { return };
        // `OBLYN_TERMINAL_ACTIONS=split-right,new-tab`: window actions to run first.
        for action in std::env::var("OBLYN_TERMINAL_ACTIONS").unwrap_or_default().split(',').filter(|a| !a.is_empty()) {
            if let Err(e) = win.activate_action(&format!("win.{action}"), None) {
                eprintln!("oblyn-terminal: {action}: {e}");
            }
        }
        let text = std::env::var("OBLYN_TERMINAL_TYPE").unwrap_or_default();
        let (text, tab) = match text.strip_suffix("\\t") {
            Some(t) => (t.to_string(), true),
            None => (text, false),
        };
        window::type_text(&win, &text);
        if tab {
            let weak = win.downgrade();
            glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
                if let Some(win) = weak.upgrade() {
                    window::press_tab(&win);
                }
            });
        }
        glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            // The window in front: one an action opened (Settings), else the terminal's.
            let app = win.application();
            let win = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).find(|w| *w != win && w.is_visible()).unwrap_or(win);
            let paintable = gtk::WidgetPaintable::new(Some(&win));
            let (w, h) = (win.width(), win.height());
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, w as f64, h as f64);
            if let (Some(node), Some(renderer)) = (snapshot.to_node(), win.native().and_then(|n| n.renderer())) {
                let texture = renderer.render_texture(&node, None);
                if let Err(e) = texture.save_to_png(&out) {
                    eprintln!("oblyn-terminal: couldn't save the screenshot: {e}");
                }
            }
            app.inspect(|a| a.quit());
        });
    });
}
