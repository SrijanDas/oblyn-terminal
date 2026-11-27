//! Gives oblyn-terminal.exe its icon and version information, when building for Windows only: elsewhere `cargo
//! build` mustn't need a resource compiler.

fn main() {
    println!("cargo:rerun-if-changed=packaging/oblyn-terminal.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("packaging/oblyn-terminal.ico");
    res.set("ProductName", "Oblyn Terminal");
    res.set("FileDescription", "Oblyn Terminal");
    if let Err(e) = res.compile() {
        panic!("couldn't compile the Windows resources (is windres on PATH? In MSYS2 it comes with the Rust package): {e}");
    }
}
