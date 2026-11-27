//! Embeds Fig's completion specs (packed by apps/macos/scripts/vendor-completions.py, the same files the Mac app
//! bundles) as a sorted table of (command, raw-deflate bytes), so every app has them without shipping files.

use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("specs");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<(String, String)> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let file = e.file_name().to_string_lossy().into_owned();
                    let name = file.strip_suffix(".deflate")?.to_string();
                    Some((name, e.path().canonicalize().ok()?.to_string_lossy().into_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut out = String::from("pub(crate) static SPECS: &[(&str, &[u8])] = &[\n");
    for (name, path) in &names {
        out.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    out.push_str("];\n");
    let target = Path::new(&std::env::var("OUT_DIR").unwrap()).join("specs.rs");
    std::fs::write(target, out).unwrap();
}
