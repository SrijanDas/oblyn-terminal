//! Where Oblyn Terminal keeps its files. Linux: settings in `~/.config/oblyn-terminal`, the command history in
//! `~/.local/share/oblyn-terminal` (the XDG folders GLib reports). Windows: settings in `%APPDATA%\oblyn-terminal`,
//! which roams with the profile, and the history in `%LOCALAPPDATA%\oblyn-terminal`.

use gtk::glib;
use std::path::PathBuf;

const DIR: &str = "oblyn-terminal";

/// settings.json. `OBLYN_TERMINAL_CONFIG_DIR` points somewhere else, for tests that mustn't touch the real one.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OBLYN_TERMINAL_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(appdata).join(DIR);
    }
    glib::user_config_dir().join(DIR)
}

/// The terminal history.
pub fn data_dir() -> PathBuf {
    glib::user_data_dir().join(DIR)
}

pub fn home_dir() -> PathBuf {
    glib::home_dir()
}
