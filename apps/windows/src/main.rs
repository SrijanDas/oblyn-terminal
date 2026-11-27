//! Oblyn Terminal for Windows: the GTK 4 shell in `apps/gtk`, built as a windowed program (no console of its own).

#![windows_subsystem = "windows"]

fn main() -> oblyn_terminal_gtk::glib::ExitCode {
    oblyn_terminal_gtk::run()
}
