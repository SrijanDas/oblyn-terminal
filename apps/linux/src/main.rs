//! Oblyn Terminal for Linux: the GTK 4 shell in `apps/gtk`, packaged as .deb, .rpm and a tarball (scripts/package.sh).

fn main() -> oblyn_terminal_gtk::glib::ExitCode {
    oblyn_terminal_gtk::run()
}
