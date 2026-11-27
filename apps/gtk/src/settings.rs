//! settings.json (see `paths::config_dir`): every option is a key there, applied live whenever the file is saved.
//! Keys are Oblyn's (and VS Code's, where VS Code has the option). Unknown keys and values of the wrong type are
//! ignored; a file with a syntax error leaves the last good settings in effect.

use gtk::{gio, prelude::*};
use oblyn_frame::theme::strip_jsonc;
use oblyn_frame::Font;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

pub const COLOR_THEME: &str = "workbench.colorTheme";
pub const WINDOW_ZOOM: &str = "window.zoom";
pub const TERMINAL_FONT_FAMILY: &str = "terminal.fontFamily";
pub const TERMINAL_FONT_SIZE: &str = "terminal.fontSize";
pub const TERMINAL_LINE_HEIGHT: &str = "terminal.lineHeight";
/// The completion menu (Tab) and the grey suggestion from history, with the keys that take them: "Tab or →", "Tab"
/// or "→" for the menu; "→" or "→ or Tab" for a suggestion.
pub const TERMINAL_COMPLETIONS: &str = "terminal.completions";
pub const TERMINAL_AUTOSUGGESTIONS: &str = "terminal.autosuggestions";
pub const TERMINAL_COMPLETION_ACCEPT_KEY: &str = "terminal.completionAcceptKey";
pub const TERMINAL_SUGGESTION_ACCEPT_KEY: &str = "terminal.suggestionAcceptKey";
/// "oblyn" (an arrow, the folder and the git branch) or "shell" (the prompt your startup files set).
pub const TERMINAL_PROMPT: &str = "terminal.prompt";
/// The program new terminals run; empty for the login shell (on Windows, pwsh when installed, else PowerShell).
pub const TERMINAL_SHELL: &str = "terminal.shell";
/// Off, terminals are plain: no prompt marks, so no completions and no Oblyn prompt.
pub const TERMINAL_SHELL_INTEGRATION: &str = "terminal.shellIntegration";
pub const TERMINAL_SCROLLBACK: &str = "terminal.scrollback";

/// The bundled font (fonts/), which every machine then has.
pub const DEFAULT_FONT_FAMILY: &str = "JetBrains Mono";

pub const FONT_SIZE_RANGE: (f64, f64) = (6.0, 48.0);
pub const LINE_HEIGHT_RANGE: (f64, f64) = (1.0, 3.0);
pub const ZOOM_RANGE: (f64, f64) = (50.0, 300.0);
pub const SCROLLBACK_RANGE: (f64, f64) = (0.0, 100_000.0);

/// Every setting the app reads, with its default. The file only needs the ones you change.
fn defaults() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(COLOR_THEME.into(), "Solarized Osaka".into());
    m.insert(WINDOW_ZOOM.into(), 100.into());
    m.insert(TERMINAL_FONT_FAMILY.into(), DEFAULT_FONT_FAMILY.into());
    m.insert(TERMINAL_FONT_SIZE.into(), 13.5.into());
    m.insert(TERMINAL_LINE_HEIGHT.into(), 1.6.into());
    m.insert(TERMINAL_COMPLETIONS.into(), true.into());
    m.insert(TERMINAL_AUTOSUGGESTIONS.into(), true.into());
    m.insert(TERMINAL_COMPLETION_ACCEPT_KEY.into(), "Tab or →".into());
    m.insert(TERMINAL_SUGGESTION_ACCEPT_KEY.into(), "→".into());
    m.insert(TERMINAL_PROMPT.into(), "oblyn".into());
    m.insert(TERMINAL_SHELL.into(), "".into());
    m.insert(TERMINAL_SHELL_INTEGRATION.into(), true.into());
    m.insert(TERMINAL_SCROLLBACK.into(), 5000.into());
    m
}

const STARTER: &str = r#"// Oblyn Terminal settings. List only what you change; it applies as soon as you save.
// Keys: workbench.colorTheme ("Solarized Osaka", "Oblyn"), window.zoom, terminal.fontFamily, terminal.fontSize,
// terminal.lineHeight, terminal.completions, terminal.autosuggestions, terminal.completionAcceptKey
// ("Tab or →", "Tab", "→"), terminal.suggestionAcceptKey ("→", "→ or Tab"), terminal.prompt ("oblyn", "shell"),
// terminal.shell, terminal.shellIntegration, terminal.scrollback.
{
}
"#;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    values: Map<String, Value>,
    /// Set when the file couldn't be read as JSON; the last good values stay in effect.
    pub problem: Option<String>,
}

type Listener = Box<dyn Fn(&Settings)>;

thread_local! {
    static CURRENT: RefCell<Option<Settings>> = const { RefCell::new(None) };
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
    static MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
}

pub fn path() -> PathBuf {
    crate::paths::config_dir().join("settings.json")
}

/// The settings in effect, read from the file on first use.
pub fn current() -> Settings {
    CURRENT.with(|c| c.borrow_mut().get_or_insert_with(|| read(&path(), None)).clone())
}

/// Calls `f` whenever the settings change.
pub fn connect_changed(f: impl Fn(&Settings) + 'static) {
    LISTENERS.with(|l| l.borrow_mut().push(Box::new(f)));
}

/// Makes a commented settings.json if there's none, so there's something to open.
pub fn ensure_file() -> PathBuf {
    let file = path();
    if !file.exists() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&file, STARTER);
    }
    file
}

/// Saves `key` as `value` in settings.json (dropping it when it's the default) and applies it at once. A file
/// that doesn't parse is left alone rather than overwritten.
// shortcut: comments inside the braces are lost on save (those before them stay); fine while the settings window
// is how most people change settings.
pub fn set(key: &str, value: Value) -> Result<(), String> {
    let file = ensure_file();
    let text = with_value(&std::fs::read_to_string(&file).unwrap_or_default(), key, value)?;
    // Written beside the file and moved over it, so a crash mid-write can't leave half a file.
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
    reload();
    Ok(())
}

/// settings.json's `text` with `key` set to `value`: the comments before the braces kept, a default dropped.
fn with_value(text: &str, key: &str, value: Value) -> Result<String, String> {
    let mut map = match serde_json::from_str::<Value>(&strip_jsonc(text)) {
        Ok(Value::Object(map)) => map,
        _ if text.trim().is_empty() => Map::new(),
        _ => return Err("settings.json has a syntax error; fix it before changing settings here.".into()),
    };
    if defaults().get(key) == Some(&value) {
        map.remove(key);
    } else {
        map.insert(key.into(), value);
    }
    let header = text.find('{').map_or("", |i| &text[..i]);
    let body = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| e.to_string())?;
    Ok(format!("{header}{body}\n"))
}

/// Starts watching settings.json.
pub fn watch() {
    let file = ensure_file();
    let Ok(monitor) = gio::File::for_path(&file).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) else {
        return;
    };
    // Editors save by writing a new file and moving it over the old one; every way the file can change lands here.
    monitor.connect_changed(|_, _, _, event| {
        use gio::FileMonitorEvent as E;
        if matches!(event, E::ChangesDoneHint | E::Created | E::MovedIn | E::Renamed | E::Deleted) {
            reload();
        }
    });
    MONITOR.with(|m| *m.borrow_mut() = Some(monitor));
}

/// Reads the file again and tells listeners if anything changed.
fn reload() {
    let previous = current();
    let next = read(&path(), Some(&previous));
    if next == previous {
        return;
    }
    if let Some(problem) = &next.problem {
        eprintln!("oblyn-terminal: {problem}");
    }
    CURRENT.with(|c| *c.borrow_mut() = Some(next.clone()));
    // Listeners may read `current()`; none of them can be borrowing LISTENERS.
    let listeners = LISTENERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    for f in &listeners {
        f(&next);
    }
    LISTENERS.with(|l| {
        let mut l = l.borrow_mut();
        let added = std::mem::take(&mut *l);
        *l = listeners;
        l.extend(added);
    });
}

fn read(file: &Path, previous: Option<&Settings>) -> Settings {
    let mut values = defaults();
    let Ok(text) = std::fs::read_to_string(file) else { return Settings { values, problem: None } };
    let raw: Map<String, Value> = match serde_json::from_str::<Value>(&strip_jsonc(&text)) {
        Ok(Value::Object(map)) => map,
        Ok(_) | Err(_) => {
            let mut last = previous.cloned().unwrap_or(Settings { values, problem: None });
            last.problem = Some("settings.json has a syntax error, so it wasn't applied.".into());
            return last;
        }
    };
    for (key, value) in raw {
        let Some(default) = values.get(&key) else { continue };
        let same_type = (default.is_string() && value.is_string()) || (default.is_number() && value.is_number()) || (default.is_boolean() && value.is_boolean());
        if same_type {
            values.insert(key, value);
        }
    }
    Settings { values, problem: None }
}

impl Settings {
    pub fn string(&self, key: &str) -> String {
        self.values.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
    }

    pub fn bool(&self, key: &str) -> bool {
        self.values.get(key).and_then(Value::as_bool).unwrap_or_default()
    }

    pub fn number(&self, key: &str) -> f64 {
        self.values.get(key).and_then(Value::as_f64).unwrap_or_default()
    }

    /// The first family in a CSS-style list ("'Cascadia Code', Menlo, monospace").
    pub fn terminal_family(&self) -> String {
        let list = self.string(TERMINAL_FONT_FAMILY);
        let first = list.split(',').next().unwrap_or("").trim().trim_matches(|c| c == '\'' || c == '"').to_string();
        if first.is_empty() { "monospace".into() } else { first }
    }

    pub fn terminal_font(&self) -> Font {
        let size = self.number(TERMINAL_FONT_SIZE).clamp(FONT_SIZE_RANGE.0, FONT_SIZE_RANGE.1) as f32;
        // VS Code reads a lineHeight under 8 as a multiple of the font size and anything else as pixels.
        let lh = self.number(TERMINAL_LINE_HEIGHT);
        let line_height = if lh < 8.0 { size * lh.clamp(LINE_HEIGHT_RANGE.0, LINE_HEIGHT_RANGE.1) as f32 } else { lh as f32 };
        Font { family: self.terminal_family(), size, line_height: line_height.round().max(size), ..Font::default() }
    }

    pub fn oblyn_prompt(&self) -> bool {
        self.string(TERMINAL_PROMPT) != "shell"
    }

    pub fn terminal_shell(&self) -> Option<String> {
        let shell = self.string(TERMINAL_SHELL);
        let shell = shell.trim();
        (!shell.is_empty()).then(|| shell.to_string())
    }

    pub fn terminal_scrollback(&self) -> usize {
        self.number(TERMINAL_SCROLLBACK).clamp(SCROLLBACK_RANGE.0, SCROLLBACK_RANGE.1) as usize
    }

    pub fn zoom(&self) -> f64 {
        self.number(WINDOW_ZOOM).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1).round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(text: &str, previous: Option<&Settings>) -> Settings {
        let file = std::env::temp_dir().join(format!("oblyn-terminal-settings-{}-{}.json", std::process::id(), text.len()));
        std::fs::write(&file, text).unwrap();
        let s = read(&file, previous);
        let _ = std::fs::remove_file(file);
        s
    }

    #[test]
    fn comments_are_allowed_and_unknown_or_mistyped_keys_ignored() {
        let s = read_text("// mine\n{\n  \"terminal.fontSize\": 16, // bigger\n  \"nope\": 1,\n  \"terminal.prompt\": 3,\n}\n", None);
        assert_eq!(s.number(TERMINAL_FONT_SIZE), 16.0);
        assert_eq!(s.string(TERMINAL_PROMPT), "oblyn");
        assert!(s.values.get("nope").is_none());
        assert!(s.problem.is_none());
    }

    #[test]
    fn a_syntax_error_keeps_the_last_good_settings() {
        let good = read_text("{\"terminal.fontSize\": 20}", None);
        let bad = read_text("{\"terminal.fontSize\": ", Some(&good));
        assert_eq!(bad.number(TERMINAL_FONT_SIZE), 20.0);
        assert!(bad.problem.is_some());
    }

    #[test]
    fn setting_a_value_keeps_the_header_drops_defaults_and_refuses_a_broken_file() {
        let text = with_value("// mine\n{\"terminal.fontSize\": 16}\n", TERMINAL_PROMPT, "shell".into()).unwrap();
        assert!(text.starts_with("// mine\n{"));
        let s = read_text(&text, None);
        assert_eq!((s.number(TERMINAL_FONT_SIZE), s.string(TERMINAL_PROMPT).as_str()), (16.0, "shell"));
        let text = with_value(&text, TERMINAL_FONT_SIZE, 13.5.into()).unwrap();
        assert!(!text.contains("fontSize"));
        assert!(with_value("{\"terminal.fontSize\": ", TERMINAL_FONT_SIZE, 12.into()).is_err());
        assert!(read_text(&with_value("", TERMINAL_FONT_SIZE, 12.into()).unwrap(), None).number(TERMINAL_FONT_SIZE) == 12.0);
    }

    #[test]
    fn line_height_is_a_multiple_below_8_and_pixels_above() {
        let s = read_text("{\"terminal.fontSize\": 10, \"terminal.lineHeight\": 2}", None);
        assert_eq!(s.terminal_font().line_height, 20.0);
        let s = read_text("{\"terminal.fontSize\": 10, \"terminal.lineHeight\": 18}", None);
        assert_eq!(s.terminal_font().line_height, 18.0);
    }
}
