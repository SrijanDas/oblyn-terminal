//! Memory floor for the performance gate: an empty GTK window, optionally with the GPU renderer (`gpu`) and the
//! font database (`fonts`) made as the app makes them. `cargo run --release --example baseline -p oblyn-terminal-gtk -- gpu fonts`
use gtk::prelude::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let keep: Vec<Box<dyn std::any::Any>> = {
        let mut v: Vec<Box<dyn std::any::Any>> = Vec::new();
        if args.iter().any(|a| a == "gpu") {
            let gpu = oblyn_render::Gpu::new().expect("a GPU");
            let renderer = oblyn_render::Renderer::new(&gpu);
            v.push(Box::new((gpu, renderer)));
        }
        if args.iter().any(|a| a == "fonts") {
            v.push(Box::new(oblyn_frame::cosmic_text::FontSystem::new()));
        }
        v
    };
    let app = gtk::Application::builder().application_id("io.github.srijandas.OblynTerminal.Baseline").flags(gtk::gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_activate(|app| {
        let w = gtk::ApplicationWindow::builder().application(app).default_width(960).default_height(600).build();
        w.present();
        let app = app.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || app.quit());
    });
    app.run_with_args(&[] as &[&str]);
    std::mem::forget(keep);
}
