//! The types a terminal frame is made of, shared by oblyn-terminal (which lays frames out) and oblyn-render (which
//! draws them): colours and the theme, and the rects and shaped text of one frame. Trimmed from Oblyn's
//! oblyn-editor, which also carried the editor itself.

pub mod theme;

pub use cosmic_text;
pub use theme::{Color, TerminalColors, Theme};

use cosmic_text::Buffer;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: Color,
}

/// Shaped text to draw at (x, y), cut to `clip` (left, top, right, bottom).
pub struct TextItem<'a> {
    pub buffer: &'a Buffer,
    pub x: f32,
    pub y: f32,
    pub clip: (f32, f32, f32, f32),
    pub color: Color,
}

/// Everything one frame draws, back to front: background, then rects, then text, then `overlay` (cursors).
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub background: Color,
    pub rects: Vec<Rect>,
    pub texts: Vec<TextItem<'a>>,
    pub overlay: Vec<Rect>,
}


#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub family: String,
    /// In logical pixels.
    pub size: f32,
    pub line_height: f32,
    /// A CSS weight, 100 to 900; the nearest face the family has stands in.
    pub weight: u16,
    /// OpenType features the way `editor.fontLigatures` lists them: "'calt', 'ss01', 'zero'" switches each on,
    /// "'liga' 0" off; "" or "false" turns ligatures off; "true" leaves the font's own defaults.
    pub features: String,
}

impl Default for Font {
    fn default() -> Self {
        Font { family: "JetBrains Mono".into(), size: 13.5, line_height: 22.0, weight: 400, features: "true".into() }
    }
}
