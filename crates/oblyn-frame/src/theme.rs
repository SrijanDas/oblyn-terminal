//! VS Code themes: the editor's colours, and token colours matched the way the Mac app's SyntaxTheme does — each
//! tree-sitter capture stands for the TextMate scope VS Code's grammars would give the same code, and the theme's
//! `tokenColors` rules are matched against that scope.

use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

/// An sRGB colour with alpha, each 0–255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }

    /// `#rgb`, `#rrggbb` or `#rrggbbaa`.
    pub fn parse(hex: &str) -> Option<Self> {
        let h = hex.strip_prefix('#')?;
        let n = |s: &str| u8::from_str_radix(s, 16).ok();
        match h.len() {
            3 => {
                let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|v| v as u8 * 17)).collect::<Option<_>>()?;
                Some(Color::rgb(d[0], d[1], d[2]))
            }
            6 => Some(Color::rgb(n(&h[0..2])?, n(&h[2..4])?, n(&h[4..6])?)),
            8 => Some(Color { r: n(&h[0..2])?, g: n(&h[2..4])?, b: n(&h[4..6])?, a: n(&h[6..8])? }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenStyle {
    pub color: Option<Color>,
    pub italic: bool,
    pub bold: bool,
}

struct Rule {
    selector: Vec<String>,
    color: Option<Color>,
    font_style: Option<String>,
    order: usize,
}

/// A terminal's colours, as the Mac's TerminalColors picks them: the theme's `terminal.*` keys with VS Code's
/// defaults.
#[derive(Debug, Clone)]
pub struct TerminalColors {
    pub background: Color,
    pub foreground: Color,
    pub cursor: Color,
    pub selection: Color,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    pub ansi: [Color; 16],
}

pub struct Theme {
    pub dark: bool,
    pub terminal: TerminalColors,
    pub background: Color,
    pub foreground: Color,
    pub line_number: Color,
    pub line_number_active: Color,
    pub selection: Color,
    pub cursor: Color,
    pub current_line: Option<Color>,
    pub find_match: Color,
    pub find_current: Color,
    pub bracket: Color,
    pub gutter_added: Color,
    pub gutter_modified: Color,
    pub gutter_deleted: Color,
    /// A merge conflict's sides: header line and content for the current (ours) side, the incoming side and a
    /// diff3 base, as VS Code's merge.* colours.
    pub merge_current_header: Color,
    pub merge_current: Color,
    pub merge_incoming_header: Color,
    pub merge_incoming: Color,
    pub merge_common_header: Color,
    pub merge_common: Color,
    /// Quiet text after a line: current-line blame and a conflict's choices.
    pub code_lens: Color,
    /// Squiggles under errors and warnings (`editorError.foreground`, `editorWarning.foreground`).
    pub error: Color,
    pub warning: Color,
    rules: Vec<Rule>,
    by_scope: RefCell<HashMap<String, TokenStyle>>,
}

/// Strips `//` and `/* */` comments and trailing commas, outside strings, so serde_json can read a VS Code file.
pub fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for n in chars.by_ref() {
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
            }
            _ => out.push(c),
        }
    }
    drop_trailing_commas(&out)
}

/// Drops each comma (outside strings) whose next non-blank character closes an object or array. Done after the
/// comments are gone, so a comment between the comma and the bracket doesn't hide it.
fn drop_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some((_, n)) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            ',' if text[i + 1..].trim_start().starts_with(['}', ']']) => {}
            _ => out.push(c),
        }
    }
    out
}

/// Italics the Mac app adds on top of every theme (its users' VS Code `editor.tokenColorCustomizations`).
const ITALIC_SCOPES: [&str; 7] = [
    "comment",
    "entity.name.type.class",
    "entity.other.attribute-name",
    "keyword",
    "constant",
    "storage.modifier",
    "storage.type.class.js",
];

impl Theme {
    /// A theme from its VS Code JSON (comments allowed). `defaults` is the Mac's defaults.json, whose "dark" and
    /// "light" colours fill in what a theme leaves out.
    pub fn from_json(text: &str, defaults: &str) -> Result<Theme, String> {
        let theme: Value = serde_json::from_str(&strip_jsonc(text)).map_err(|e| format!("theme: {e}"))?;
        let defaults: Value = serde_json::from_str(&strip_jsonc(defaults)).map_err(|e| format!("defaults: {e}"))?;
        let dark = theme.get("type").and_then(Value::as_str) != Some("light");
        let colors = theme.get("colors").cloned().unwrap_or(Value::Null);
        let fallback = defaults.get(if dark { "dark" } else { "light" }).cloned().unwrap_or(Value::Null);
        let color = |key: &str| -> Option<Color> {
            colors.get(key).or_else(|| fallback.get(key)).and_then(Value::as_str).and_then(Color::parse)
        };
        let foreground = color("editor.foreground").unwrap_or(if dark { Color::rgb(0xcc, 0xcc, 0xcc) } else { Color::rgb(0x33, 0x33, 0x33) });
        let background = color("editor.background").unwrap_or(if dark { Color::rgb(0x1e, 0x1e, 0x1e) } else { Color::rgb(0xff, 0xff, 0xff) });

        let mut rules = Vec::new();
        let mut add = |scopes: Vec<String>, settings: &Value| {
            let color = settings.get("foreground").and_then(Value::as_str).and_then(Color::parse);
            let font_style = settings.get("fontStyle").and_then(Value::as_str).map(str::to_string);
            if color.is_none() && font_style.is_none() {
                return;
            }
            for scope in scopes {
                // Descendant selectors ("meta.tag string") need the scope's parents, which a capture doesn't have.
                let s = scope.trim();
                if s.is_empty() || s.contains(' ') || s.starts_with('-') {
                    continue;
                }
                let order = rules.len();
                rules.push(Rule { selector: s.split('.').map(str::to_string).collect(), color, font_style: font_style.clone(), order });
            }
        };
        for entry in theme.get("tokenColors").and_then(Value::as_array).into_iter().flatten() {
            let settings = entry.get("settings").cloned().unwrap_or(Value::Null);
            let scopes: Vec<String> = match entry.get("scope") {
                Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).flat_map(|s| s.split(',')).map(str::to_string).collect(),
                Some(Value::String(one)) => one.split(',').map(str::to_string).collect(),
                _ => continue,
            };
            add(scopes, &settings);
        }
        add(ITALIC_SCOPES.iter().map(|s| s.to_string()).collect(), &serde_json::json!({"fontStyle": "italic"}));

        let named = |key: &str, fallback: &str| color(key).unwrap_or_else(|| Color::parse(fallback).unwrap());
        let d = |dark_hex: &'static str, light_hex: &'static str| if dark { dark_hex } else { light_hex };
        let is_osaka = theme.get("name").and_then(Value::as_str) == Some("Solarized Osaka");
        let terminal = TerminalColors {
            background: color("terminal.background").or_else(|| color("panel.background")).unwrap_or(background),
            foreground: color("terminal.foreground").or_else(|| color("foreground")).unwrap_or(foreground),
            cursor: color("terminalCursor.foreground").or_else(|| color("editorCursor.foreground")).or_else(|| color("foreground")).unwrap_or(foreground),
            selection: if is_osaka { Color::parse("#2aa19855").unwrap() } else { named("terminal.selectionBackground", d("#ffffff30", "#00000026")) },
            ansi: [
                named("terminal.ansiBlack", "#000000"),
                named("terminal.ansiRed", "#cd3131"),
                named("terminal.ansiGreen", d("#0dbc79", "#00bc00")),
                named("terminal.ansiYellow", d("#e5e510", "#949800")),
                named("terminal.ansiBlue", d("#2472c8", "#0451a5")),
                named("terminal.ansiMagenta", d("#bc3fbc", "#bc05bc")),
                named("terminal.ansiCyan", d("#11a8cd", "#0598bc")),
                named("terminal.ansiWhite", d("#e5e5e5", "#555555")),
                named("terminal.ansiBrightBlack", "#666666"),
                named("terminal.ansiBrightRed", d("#f14c4c", "#cd3131")),
                named("terminal.ansiBrightGreen", d("#23d18b", "#14ce14")),
                named("terminal.ansiBrightYellow", d("#f5f543", "#b5ba00")),
                named("terminal.ansiBrightBlue", d("#3b8eea", "#0451a5")),
                named("terminal.ansiBrightMagenta", d("#d670d6", "#bc05bc")),
                named("terminal.ansiBrightCyan", d("#29b8db", "#0598bc")),
                named("terminal.ansiBrightWhite", d("#e5e5e5", "#a5a5a5")),
            ],
        };
        Ok(Theme {
            dark,
            terminal,
            background,
            foreground,
            line_number: color("editorLineNumber.foreground").unwrap_or(foreground),
            line_number_active: color("editorLineNumber.activeForeground").unwrap_or(foreground),
            selection: color("editor.selectionBackground").unwrap_or(Color { r: 0x26, g: 0x4f, b: 0x78, a: 0xff }),
            cursor: color("editorCursor.foreground").unwrap_or(foreground),
            current_line: color("editor.lineHighlightBackground"),
            find_match: color("editor.findMatchHighlightBackground").unwrap_or(Color { r: 0xea, g: 0x5c, b: 0x00, a: 0x55 }),
            find_current: color("editor.findMatchBackground").unwrap_or(Color { r: 0x51, g: 0x5c, b: 0x6a, a: 0xff }),
            bracket: color("editorBracketMatch.border").or_else(|| color("editorBracketMatch.background")).unwrap_or(Color { r: 0x88, g: 0x88, b: 0x88, a: 0xff }),
            // The Mac's EditorView uses these when a theme has none.
            gutter_added: color("editorGutter.addedBackground").unwrap_or(Color::rgb(0x58, 0x7c, 0x0c)),
            gutter_modified: color("editorGutter.modifiedBackground").unwrap_or(Color::rgb(0x0c, 0x7d, 0x9d)),
            gutter_deleted: color("editorGutter.deletedBackground").unwrap_or(Color::rgb(0x94, 0x15, 0x1b)),
            // VS Code's defaults, which the Mac uses too.
            merge_current_header: named("merge.currentHeaderBackground", "#40c8ae80"),
            merge_current: named("merge.currentContentBackground", "#40c8ae33"),
            merge_incoming_header: named("merge.incomingHeaderBackground", "#40a6ff80"),
            merge_incoming: named("merge.incomingContentBackground", "#40a6ff33"),
            merge_common_header: named("merge.commonHeaderBackground", "#60606066"),
            merge_common: named("merge.commonContentBackground", "#60606029"),
            code_lens: color("editorCodeLens.foreground").unwrap_or(Color { a: 0x99, ..foreground }),
            error: named("editorError.foreground", d("#f14c4c", "#e51400")),
            warning: named("editorWarning.foreground", d("#cca700", "#bf8803")),
            rules,
            by_scope: RefCell::default(),
        })
    }

    /// The style for one TextMate scope: the most specific matching rule wins, the later one on a tie.
    pub fn style(&self, scope: &str) -> TokenStyle {
        if let Some(s) = self.by_scope.borrow().get(scope) {
            return *s;
        }
        let parts: Vec<&str> = scope.split('.').collect();
        let mut color: Option<(Color, usize, usize)> = None;
        let mut font: Option<(&str, usize, usize)> = None;
        for r in &self.rules {
            if r.selector.len() > parts.len() || !r.selector.iter().zip(&parts).all(|(a, b)| a == b) {
                continue;
            }
            let rank = r.selector.len();
            let better = |best: Option<(usize, usize)>| best.is_none_or(|(br, bo)| rank > br || (rank == br && r.order > bo));
            if let Some(c) = r.color {
                if better(color.map(|(_, a, b)| (a, b))) {
                    color = Some((c, rank, r.order));
                }
            }
            if let Some(f) = &r.font_style {
                if better(font.map(|(_, a, b)| (a, b))) {
                    font = Some((f.as_str(), rank, r.order));
                }
            }
        }
        let fs = font.map(|f| f.0).unwrap_or("");
        let style = TokenStyle { color: color.map(|c| c.0), italic: fs.contains("italic"), bold: fs.contains("bold") };
        self.by_scope.borrow_mut().insert(scope.to_string(), style);
        style
    }

    /// The style for a tree-sitter capture. `word` is the captured text, which picks the scope of a plain `keyword`
    /// (`const` is storage.type, `return` keyword.control).
    pub fn capture_style(&self, capture: &str, word: &str) -> Option<TokenStyle> {
        if capture == "keyword" && word.len() < 16 {
            return Some(self.style(keyword_scope(word).unwrap_or("keyword")));
        }
        scope_for_capture(capture).map(|scope| self.style(scope))
    }
}

/// The TextMate scope a tree-sitter capture name stands for, most specific name first. None: default look.
pub fn scope_for_capture(name: &str) -> Option<&'static str> {
    let mut key = name;
    loop {
        if let Some(scope) = capture_scope(key) {
            return (!scope.is_empty()).then_some(scope);
        }
        key = &key[..key.rfind('.')?];
    }
}

fn capture_scope(name: &str) -> Option<&'static str> {
    Some(match name {
        "comment" => "comment",
        "comment.documentation" => "comment.block.documentation",
        "string" | "string.special" | "string.special.path" => "string",
        "string.special.symbol" => "constant.other.symbol",
        "string.special.regex" | "string.regexp" | "string.regex" => "string.regexp",
        "string.special.key" => "support.type.property-name",
        "string.escape" | "escape" | "character.special" => "constant.character.escape",
        "character" => "constant.character",
        "number" | "float" => "constant.numeric",
        "boolean" => "constant.language.boolean",
        "constant.builtin" => "constant.language",
        "constant.macro" | "function.macro" => "entity.name.function.preprocessor",
        "constant" => "variable.other.constant",
        "function.builtin" => "support.function",
        "function.method" | "method" => "entity.name.function.method",
        "function" | "function.special" => "entity.name.function",
        "constructor" => "entity.name.type.class",
        "type.builtin" => "support.type.primitive",
        "type.qualifier" | "storageclass" => "storage.modifier",
        "type" => "entity.name.type",
        "variable.builtin" => "variable.language",
        "variable.parameter" | "parameter" => "variable.parameter",
        "variable.member" | "field" | "property" => "variable.other.property",
        "variable" => "variable.other.readwrite",
        "operator" => "keyword.operator",
        "punctuation.special" => "punctuation.definition.template-expression",
        "punctuation.delimiter" | "delimiter" => "punctuation.separator",
        "punctuation.bracket" | "punctuation" => "punctuation",
        "tag.delimiter" => "punctuation.definition.tag",
        "tag.attribute" | "attribute" => "entity.other.attribute-name",
        "tag" => "entity.name.tag",
        "tag.error" | "text.danger" => "invalid",
        "label" => "entity.name.label",
        "module" | "namespace" => "entity.name.namespace",
        "module.builtin" => "support.module",
        "keyword" => "keyword",
        "keyword.function" => "storage.type.function",
        "keyword.type" => "storage.type",
        "keyword.modifier" => "storage.modifier",
        "keyword.operator" => "keyword.operator",
        "keyword.return" | "keyword.conditional" | "keyword.repeat" | "keyword.exception" | "keyword.coroutine" => {
            "keyword.control"
        }
        "keyword.import" | "include" | "import" => "keyword.control.import",
        "keyword.directive" | "preproc" => "keyword.control.directive",
        "keyword.debug" => "keyword.other.debugger",
        "conditional" | "repeat" | "exception" | "return" | "while" | "for" | "each" => "keyword.control",
        "text.title" | "markup.heading" => "markup.heading",
        "text.literal" | "markup.raw" => "markup.inline.raw",
        "text.emphasis" => "markup.italic",
        "text.strong" => "markup.bold",
        "text.uri" | "markup.link" => "markup.underline.link",
        "text.reference" => "string.other.link",
        "markup" => "markup",
        "text.note" | "text.warning" => "comment",
        "media" | "mixin" | "import.scss" | "keyframes" | "supports" | "charset" | "extend" | "forward" | "use"
        | "debug" | "warn" | "at-root" => "keyword.control.at-rule",
        "embedded" | "none" | "spell" | "clean" | "error" => "",
        _ => return None,
    })
}

fn keyword_scope(word: &str) -> Option<&'static str> {
    Some(match word {
        "const" | "let" | "var" | "class" | "interface" | "type" | "enum" | "namespace" | "module" | "struct" | "trait"
        | "impl" | "val" | "typedef" | "union" | "declare" => "storage.type",
        "function" | "def" | "fn" | "func" | "fun" | "lambda" => "storage.type.function",
        "static" | "public" | "private" | "protected" | "readonly" | "abstract" | "async" | "mut" | "final"
        | "override" | "extends" | "implements" | "pub" | "extern" | "unsafe" | "volatile" | "inline" | "virtual"
        | "get" | "set" | "satisfies" => "storage.modifier",
        "if" | "else" | "elif" | "for" | "while" | "do" | "switch" | "case" | "default" | "break" | "continue"
        | "return" | "throw" | "try" | "catch" | "finally" | "await" | "yield" | "with" | "goto" | "loop" | "match"
        | "when" | "unless" | "until" | "then" | "end" | "begin" | "rescue" | "ensure" | "raise" | "except" | "pass"
        | "defer" | "go" | "select" | "fallthrough" | "guard" | "where" => "keyword.control",
        "import" | "export" | "from" | "as" | "package" | "use" | "require" | "include" | "mod" | "crate" => {
            "keyword.control.import"
        }
        "new" | "delete" => "keyword.operator.new",
        "typeof" | "instanceof" | "in" | "of" | "void" | "keyof" | "and" | "or" | "not" | "is" | "sizeof" | "infer" => {
            "keyword.operator.expression"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: &str = r##"{
        // a comment
        "type": "dark",
        "colors": { "editor.background": "#00141a", "editor.foreground": "#657b83", },
        "tokenColors": [
            { "scope": "keyword", "settings": { "foreground": "#859900" } },
            { "scope": ["keyword.control.import", "string"], "settings": { "foreground": "#2aa198" } },
            { "scope": "storage.type", "settings": { "foreground": "#b58900", "fontStyle": "bold" } },
        ]
    }"##;
    const DEFAULTS: &str = r##"{ "dark": { "editorLineNumber.foreground": "#586e75" }, "light": {} }"##;

    #[test]
    fn reads_vs_code_themes() {
        let t = Theme::from_json(THEME, DEFAULTS).unwrap();
        assert!(t.dark);
        assert_eq!(t.background, Color::rgb(0x00, 0x14, 0x1a));
        assert_eq!(t.line_number, Color::rgb(0x58, 0x6e, 0x75));
    }

    #[test]
    fn most_specific_rule_wins() {
        let t = Theme::from_json(THEME, DEFAULTS).unwrap();
        assert_eq!(t.style("keyword.control").color, Color::parse("#859900"));
        assert_eq!(t.style("keyword.control.import").color, Color::parse("#2aa198"));
        // The Mac's italics apply to every keyword.
        assert!(t.style("keyword.control").italic);
    }

    #[test]
    fn keywords_by_word() {
        let t = Theme::from_json(THEME, DEFAULTS).unwrap();
        let s = t.capture_style("keyword", "const").unwrap();
        assert_eq!((s.color, s.bold), (Color::parse("#b58900"), true));
        assert_eq!(t.capture_style("keyword", "use").unwrap().color, Color::parse("#2aa198"));
        assert_eq!(scope_for_capture("function.method.call"), Some("entity.name.function.method"));
        assert_eq!(scope_for_capture("embedded"), None);
    }

    #[test]
    fn trailing_commas_go_even_before_a_comment() {
        let text = "{\n  \"a\": { \"b\": 1 },\n  // \"c\": 2\n}";
        let v: Value = serde_json::from_str(&strip_jsonc(text)).unwrap();
        assert_eq!(v["a"]["b"], 1);
        assert_eq!(strip_jsonc("[\"x,]\", ]"), "[\"x,]\" ]");
    }

    #[test]
    fn jsonc_keeps_strings_intact() {
        assert_eq!(strip_jsonc(r#"{"a": "http://x", /* c */ "b": [1,],}"#), r#"{"a": "http://x",  "b": [1]}"#);
    }
}
