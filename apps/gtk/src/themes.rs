//! The colour themes Oblyn Terminal ships (Oblyn's own two), and the window's palette made from each.

use oblyn_frame::theme::strip_jsonc;
use oblyn_frame::{Color, Theme};
use serde_json::Value;

const DEFAULTS: &str = include_str!("../../../themes/defaults.json");
pub const FALLBACK: &str = "Solarized Osaka";

/// The bundled themes: name, whether it's dark, and the file.
const BUNDLED: &[(&str, bool, &str)] = &[
    ("Solarized Osaka", true, include_str!("../../../themes/solarized-osaka.jsonc")),
    ("Oblyn", true, include_str!("../../../themes/oblyn.json")),
];

/// The bundled themes' names, for the settings window.
pub fn names() -> impl Iterator<Item = &'static str> {
    BUNDLED.iter().map(|t| t.0)
}

/// A theme ready to use: the terminal's colours, and CSS for the rest of the window.
pub struct Loaded {
    pub theme: Theme,
    /// `@define-color`s overriding style.css's palette; empty for Solarized Osaka, which style.css is drawn from.
    pub ui_css: String,
}

/// The theme called `name`, or the default one if there's no such theme.
pub fn load(name: &str) -> Loaded {
    let (name, dark, text) = BUNDLED.iter().find(|t| t.0 == name).or_else(|| {
        eprintln!("oblyn-terminal: there's no theme called {name:?}; using {FALLBACK}");
        BUNDLED.iter().find(|t| t.0 == FALLBACK)
    }).expect("the default theme is bundled");
    let mut json = parse(text).expect("bundled themes parse");
    if let Value::Object(map) = &mut json {
        map.entry("type").or_insert(if *dark { "dark" } else { "light" }.into());
    }
    let theme = Theme::from_json(&json.to_string(), DEFAULTS).expect("bundled themes load");
    let ui_css = if *name == FALLBACK { String::new() } else { ui_css(&json, theme.dark) };
    Loaded { theme, ui_css }
}

/// The window's palette (style.css's `@define-color`s) from a theme's VS Code workbench colours, each falling back
/// along the keys VS Code itself would use for that part, then to VS Code's defaults.
fn ui_css(json: &Value, dark: bool) -> String {
    let defaults: Value = serde_json::from_str(&strip_jsonc(DEFAULTS)).unwrap_or(Value::Null);
    let fallback = defaults.get(if dark { "dark" } else { "light" }).cloned().unwrap_or(Value::Null);
    let colors = json.get("colors").cloned().unwrap_or(Value::Null);
    // A colour that's fully transparent means "none" in VS Code, so it doesn't count.
    let get = |key: &str| -> Option<Color> {
        colors.get(key).or_else(|| fallback.get(key)).and_then(Value::as_str).and_then(Color::parse).filter(|c| c.a > 0)
    };
    let first = |keys: &[&str]| keys.iter().find_map(|k| get(k));
    let fg = first(&["editor.foreground", "foreground"]).unwrap_or(if dark { Color::rgb(0xcc, 0xcc, 0xcc) } else { Color::rgb(0x33, 0x33, 0x33) });
    let ground = first(&["editor.background"]).unwrap_or(if dark { Color::rgb(0x1e, 0x1e, 0x1e) } else { Color::rgb(0xff, 0xff, 0xff) });
    // Mixes toward the text colour: how the defaults below stay readable on any background.
    let toward_fg = |amount: f32| mix(ground, fg, amount);
    let opaque = |c: Color| Color { a: 255, ..c };

    let surface = first(&["sideBar.background", "editorGroupHeader.tabsBackground", "panel.background"]).unwrap_or(ground);
    let raised = first(&["list.inactiveSelectionBackground", "tab.activeBackground"]).filter(|c| *c != ground).unwrap_or_else(|| toward_fg(0.1));
    let raised_hover = first(&["list.hoverBackground"]).unwrap_or_else(|| toward_fg(0.14));
    // A popover is a surface of its own, with nothing of the window behind it: a translucent colour (VS Code's
    // list.inactiveSelectionBackground is often a faint white) would show the desktop through a menu.
    let popup = over(first(&["menu.background", "editorWidget.background", "dropdown.background"]).unwrap_or(raised), surface);
    let text = first(&["sideBar.foreground", "foreground"]).unwrap_or(fg);
    let accent = opaque(first(&["button.background", "focusBorder", "textLink.foreground", "activityBarBadge.background"]).unwrap_or(fg));
    let palette: Vec<(&str, Color)> = vec![
        ("ground", ground),
        ("surface", surface),
        ("raised", raised),
        ("raised_hover", raised_hover),
        ("popup", popup),
        ("line", first(&["editorGroup.border", "sideBar.border", "panel.border"]).unwrap_or(Color { a: 0x14, ..fg })),
        ("border", Color { a: 0x1f, ..fg }),
        ("text", text),
        ("text_bright", mix(text, fg, 0.5)),
        ("text_strong", first(&["list.activeSelectionForeground"]).filter(|c| contrast(*c, raised) > 3.0).unwrap_or(fg)),
        ("text_dim", first(&["descriptionForeground"]).unwrap_or_else(|| toward_fg(0.65))),
        ("text_faint", first(&["editorLineNumber.foreground"]).unwrap_or_else(|| toward_fg(0.45))),
        ("accent", accent),
        ("on_accent", first(&["button.foreground"]).filter(|c| contrast(*c, accent) > 3.0).unwrap_or(if contrast(Color::rgb(255, 255, 255), accent) > contrast(ground, accent) { Color::rgb(255, 255, 255) } else { ground })),
        ("modified", first(&["gitDecoration.modifiedResourceForeground"]).unwrap_or(Color::rgb(0xe2, 0xc0, 0x8d))),
        ("added", first(&["gitDecoration.addedResourceForeground"]).unwrap_or(Color::rgb(0x81, 0xb8, 0x8b))),
        ("untracked", first(&["gitDecoration.untrackedResourceForeground"]).unwrap_or(Color::rgb(0x73, 0xc9, 0x91))),
        ("deleted", first(&["gitDecoration.deletedResourceForeground"]).unwrap_or(Color::rgb(0xc7, 0x4e, 0x39))),
        ("conflict", first(&["gitDecoration.conflictingResourceForeground"]).unwrap_or(Color::rgb(0xe4, 0x67, 0x6b))),
    ];
    palette.into_iter().map(|(name, c)| format!("@define-color {name} rgba({}, {}, {}, {:.3});\n", c.r, c.g, c.b, c.a as f32 / 255.0)).collect()
}

/// `top` drawn over the opaque `under`: opaque, `top`'s own colour where it's opaque.
fn over(top: Color, under: Color) -> Color {
    mix(under, top, top.a as f32 / 255.0)
}

/// `a` moved `amount` (0–1) of the way to `b`, opaque.
fn mix(a: Color, b: Color, amount: f32) -> Color {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * amount).round() as u8;
    Color::rgb(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// WCAG contrast ratio between two colours, ignoring alpha.
fn contrast(a: Color, b: Color) -> f32 {
    let lum = |c: Color| {
        let ch = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn parse(text: &str) -> Result<Value, String> {
    serde_json::from_str(&strip_jsonc(text)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_theme_loads_with_an_opaque_popup() {
        for (name, dark, _) in BUNDLED {
            let loaded = load(name);
            assert_eq!(loaded.theme.dark, *dark, "{name}");
            assert_eq!(loaded.ui_css.is_empty(), *name == FALLBACK, "{name}");
            if let Some(line) = loaded.ui_css.lines().find(|l| l.starts_with("@define-color popup ")) {
                assert!(line.ends_with(" 1.000);"), "{name}: {line}");
            }
        }
    }

    #[test]
    fn an_unknown_theme_falls_back_to_the_default() {
        assert!(load("No Such Theme").ui_css.is_empty());
    }
}
