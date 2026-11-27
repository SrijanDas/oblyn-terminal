//! A terminal: a shell running in a pty, its screen kept by alacritty_terminal (the parser and grid Alacritty and
//! Zed use), and frames of it laid out for oblyn-render, in the same shape the editor's are. Apps feed it keys and
//! a size, and redraw when it says the screen changed.
//!
//! The shell runs with Oblyn's integration (`integration`), so the terminal knows when it's at a prompt, what's
//! typed there (for completions), the folder it's in, and each command that runs.

pub mod integration;
pub mod links;
pub mod status;

pub use links::Link;
pub use status::{Activity, Attention, Finished, Notice, Status};

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty, Shell};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Processor};
use oblyn_frame::cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, Weight, Wrap};
use oblyn_frame::{Color, Font, Frame, Rect, TerminalColors, TextItem};
use polling::{Event as PollEvent, Events, PollMode, Poller};
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What a terminal tells its app, from the pty's reader thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// The screen changed: redraw.
    Wakeup,
    Title(String),
    Bell,
    /// The shell exited, with its status when it had one.
    Exited(Option<i32>),
    /// A program asked to put text on the clipboard (OSC 52).
    Copy(String),
    /// The shell integration spoke.
    Shell(ShellEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// A prompt is up: the command line can be read with `Terminal::command_line` until a command starts.
    Prompt,
    /// The shell reported the command line as it's being edited (zsh does, on every redraw).
    Line,
    /// The shell reported the command line about to run (OSC 633;E), just before `Started`.
    Ran(String),
    /// A command started (OSC 133;C).
    Started,
    /// The command finished with this status.
    Finished(Option<i32>),
    /// What the shell knows, for completions: `files`.aliases and `files`.functions were written, with its history
    /// file and PATH.
    Knowledge { files: String, history_file: String, path: String },
}

/// What's known about the shell from its integration, shared with the reader thread, which updates it as the
/// marks arrive.
#[derive(Debug, Default)]
struct ShellState {
    /// At a prompt, editing the command line.
    editing: bool,
    /// Where the prompt ended (the command line starts): the cursor when the shell said so, with the scrollback's
    /// size then, so the row is found again after the screen scrolls.
    prompt: Option<(Point, usize)>,
    /// The line as the shell itself reports it (cursor in characters, text): exact, when the shell can (zsh).
    reported: Option<(usize, String)>,
    cwd: Option<PathBuf>,
}

/// The command line at a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub text: String,
    /// In characters.
    pub cursor: usize,
}

/// Messages to the reader thread.
enum Msg {
    Input(Cow<'static, [u8]>),
    Resize(WindowSize),
    Shutdown,
}

#[derive(Clone)]
struct Sender {
    tx: mpsc::Sender<Msg>,
    poll: Arc<Poller>,
}

impl Sender {
    fn send(&self, msg: Msg) {
        if self.tx.send(msg).is_ok() {
            let _ = self.poll.notify();
        }
    }
}

/// Forwards alacritty's events to the app, and answers the ones that write back to the pty itself.
struct Listener {
    sender: Arc<Mutex<Option<Sender>>>,
    on_event: Arc<dyn Fn(TermEvent) + Send + Sync>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let out = match event {
            Event::Wakeup => TermEvent::Wakeup,
            Event::Title(t) => TermEvent::Title(t),
            Event::ResetTitle => TermEvent::Title(String::new()),
            Event::Bell => TermEvent::Bell,
            Event::ChildExit(status) => TermEvent::Exited(status.code()),
            Event::Exit => TermEvent::Exited(None),
            Event::ClipboardStore(_, text) => TermEvent::Copy(text),
            Event::PtyWrite(text) => {
                if let Some(s) = self.sender.lock().unwrap().as_ref() {
                    s.send(Msg::Input(Cow::Owned(text.into_bytes())));
                }
                return;
            }
            _ => return,
        };
        (self.on_event)(out);
    }
}

/// The grid's size, as alacritty wants it.
#[derive(Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A key the terminal turns into bytes for the program. Text typed through an input method comes in as `Text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    /// xterm's modifier parameter: 1 plus shift 1, alt 2, ctrl 4.
    fn param(&self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
    fn any(&self) -> bool {
        self.shift || self.alt || self.ctrl
    }
}

/// The bytes xterm sends for a key, given whether the program asked for application cursor keys. None: the key
/// sends nothing on its own (plain text arrives as `Char`).
pub fn key_bytes(key: &Key, mods: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |final_byte: char| {
        if mods.any() {
            format!("\x1b[1;{}{final_byte}", mods.param())
        } else if app_cursor {
            format!("\x1bO{final_byte}")
        } else {
            format!("\x1b[{final_byte}")
        }
    };
    let tilde = |n: u8| if mods.any() { format!("\x1b[{n};{}~", mods.param()) } else { format!("\x1b[{n}~") };
    let s = match key {
        Key::Char(c) => {
            let mut out = Vec::new();
            if mods.alt {
                out.push(0x1b);
            }
            if mods.ctrl {
                let lower = c.to_ascii_lowercase();
                match lower {
                    'a'..='z' => out.push(lower as u8 - b'a' + 1),
                    ' ' | '@' | '2' => out.push(0),
                    '[' | '3' => out.push(0x1b),
                    '\\' | '4' => out.push(0x1c),
                    ']' | '5' => out.push(0x1d),
                    '^' | '6' => out.push(0x1e),
                    '_' | '-' | '7' => out.push(0x1f),
                    '/' => out.push(0x1f),
                    _ => out.extend(c.to_string().as_bytes()),
                }
            } else {
                out.extend(c.to_string().as_bytes());
            }
            return Some(out);
        }
        Key::Enter => if mods.alt { "\x1b\r".into() } else { "\r".into() },
        Key::Backspace => match (mods.ctrl, mods.alt) {
            (true, _) => "\x08".into(),
            (_, true) => "\x1b\x7f".into(),
            _ => "\x7f".into(),
        },
        Key::Tab => if mods.shift { "\x1b[Z".into() } else { "\t".into() },
        Key::Escape => "\x1b".into(),
        Key::Up => csi('A'),
        Key::Down => csi('B'),
        Key::Right => csi('C'),
        Key::Left => csi('D'),
        Key::Home => csi('H'),
        Key::End => csi('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            if mods.any() { format!("\x1b[1;{}{c}", mods.param()) } else { format!("\x1bO{c}") }
        }
        Key::F(n) => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return None,
            };
            tilde(code)
        }
    };
    Some(s.into_bytes())
}

/// Whether `c` would come out as a real glyph in `family` (or in whatever cosmic-text falls back to for it, as the
/// terminal draws text), rather than a missing-glyph box: in regular and in bold, since a prompt draws it bold, and
/// the fallback for a weight can land in a font without it (Consolas Bold on Windows, for one).
pub fn can_draw(fonts: &mut FontSystem, family: &str, c: char) -> bool {
    let has_family = fonts.db().faces().any(|f| f.families.iter().any(|(n, _)| n == family));
    let attrs = if has_family { Attrs::new().family(Family::Name(family)) } else { Attrs::new().family(Family::Monospace) };
    [Weight::NORMAL, Weight::BOLD].into_iter().all(|weight| {
        let mut b = Buffer::new(fonts, Metrics::new(14.0, 20.0));
        b.set_text(c.encode_utf8(&mut [0; 4]), &attrs.clone().weight(weight), Shaping::Advanced, None);
        b.shape_until_scroll(fonts, false);
        // The font each glyph came from has to map the character itself: a font picked as a last resort can
        // shape a character it lacks to a glyph that isn't 0 and draws as nothing.
        let fonts_used: Vec<_> = b.layout_runs().flat_map(|r| r.glyphs.iter().map(|g| g.font_id)).collect();
        !fonts_used.is_empty()
            && fonts_used.into_iter().all(|id| {
                fonts.get_font(id, oblyn_frame::cosmic_text::fontdb::Weight(weight.0)).is_some_and(|f| f.as_swash().charmap().map(c) != 0)
            })
    })
}

/// The arrow for Oblyn's prompt (OBLYN_PROMPT_ARROW): oh-my-zsh's ➜ when the terminal font can draw it, else ->.
pub fn prompt_arrow(fonts: &mut FontSystem, family: &str) -> &'static str {
    if can_draw(fonts, family, '➜') { "➜" } else { "->" }
}

/// xterm's 256 colours past the first 16: a 6x6x6 cube, then 24 greys.
fn indexed(i: u8, ansi: &[Color; 16]) -> Color {
    match i {
        0..=15 => ansi[i as usize],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color::rgb(level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Color::rgb(v, v, v)
        }
    }
}

fn dim(c: Color) -> Color {
    Color { r: (c.r as u16 * 2 / 3) as u8, g: (c.g as u16 * 2 / 3) as u8, b: (c.b as u16 * 2 / 3) as u8, a: c.a }
}

/// `t` of the way from `a` to `b`.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let m = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: a.a }
}

/// Picks the OSC sequences the shell integration sends out of the pty's bytes, so the reader thread can act on
/// them at the exact point they land in the stream (reading the cursor where a prompt ends, say).
#[derive(Default)]
struct OscScan {
    /// 0 text, 1 after ESC, 2 in an OSC, 3 after ESC in an OSC (a string terminator, if \ follows).
    state: u8,
    buf: Vec<u8>,
}

impl OscScan {
    /// Feeds a byte; the payload of an OSC of interest when this byte ends one.
    fn feed(&mut self, b: u8) -> Option<String> {
        match self.state {
            0 => {
                if b == 0x1b {
                    self.state = 1;
                }
            }
            1 => {
                self.state = match b {
                    b']' => {
                        self.buf.clear();
                        2
                    }
                    0x1b => 1,
                    _ => 0,
                }
            }
            2 => match b {
                0x07 => {
                    self.state = 0;
                    return self.done();
                }
                0x1b => self.state = 3,
                _ => {
                    if self.buf.len() < 16 * 1024 {
                        self.buf.push(b);
                    }
                }
            },
            _ => {
                self.state = 0;
                if b == b'\\' {
                    return self.done();
                }
            }
        }
        None
    }

    fn done(&mut self) -> Option<String> {
        let s = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        ["133;", "7;", "633;", "6973;"].iter().any(|p| s.starts_with(p)).then_some(s)
    }
}

/// "file://host/path" from OSC 7, as the path. A Windows path comes as `/C:/Users/me` (PowerShell's hooks) or, from
/// a bash on Windows, as `/c/Users/me`; both become `C:\Users\me`.
fn osc7_path(rest: &str) -> Option<PathBuf> {
    let after = rest.strip_prefix("file://")?;
    let path = &after[after.find('/')?..];
    let mut out = Vec::with_capacity(path.len());
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&path[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8_lossy(&out).into_owned();
    Some(PathBuf::from(windows_path(&path).unwrap_or(path)))
}

/// A Windows path written with forward slashes and a leading slash (`/C:/x`, or bash's `/c/x` on Windows), as
/// Windows writes it; None for any other path.
fn windows_path(path: &str) -> Option<String> {
    let b = path.as_bytes();
    let drive = if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' && b.get(3).is_none_or(|&c| c == b'/') {
        Some((b[1].to_ascii_uppercase() as char, &path[3..]))
    } else if cfg!(windows) && b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b.get(2).is_none_or(|&c| c == b'/') {
        Some((b[1].to_ascii_uppercase() as char, &path[2..]))
    } else {
        None
    };
    let (letter, rest) = drive?;
    let rest = rest.replace('/', "\\");
    Some(format!("{letter}:{}", if rest.is_empty() { "\\" } else { &rest }))
}

/// The shell to start when none is named: the login shell on Unix. On Windows, PowerShell 7 (`pwsh`) when it's on
/// PATH, otherwise the Windows PowerShell every system has (by its full path when PATH has been cut down); SHELL
/// is ignored there, since a bash that started the app may have set it to a path only that bash understands.
fn default_shell() -> String {
    if cfg!(windows) {
        let on_path = |exe: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()));
        if on_path("pwsh.exe") {
            return "pwsh.exe".into();
        }
        if !on_path("powershell.exe") {
            if let Some(root) = std::env::var_os("SystemRoot") {
                let full = PathBuf::from(root).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
                if full.is_file() {
                    return full.to_string_lossy().into_owned();
                }
            }
        }
        return "powershell.exe".into();
    }
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
}

/// Max bytes to parse while the terminal is locked.
const MAX_LOCKED_READ: usize = u16::MAX as usize;

/// The pty's thread: alacritty's event loop, with the integration's marks handled as they're parsed.
struct Loop {
    pty: Pty,
    poll: Arc<Poller>,
    rx: Receiver<Msg>,
    term: Arc<FairMutex<Term<Listener>>>,
    shell: Arc<Mutex<ShellState>>,
    on_event: Arc<dyn Fn(TermEvent) + Send + Sync>,
    parser: Processor,
    scan: OscScan,
    writes: VecDeque<Cow<'static, [u8]>>,
    written: usize,
}

impl Loop {
    fn run(mut self) {
        let mut buf = vec![0u8; 64 * 1024];
        let mut interest = PollEvent::readable(0);
        if unsafe { self.pty.register(&self.poll, interest, PollMode::Level) }.is_err() {
            return;
        }
        let mut events = Events::with_capacity(NonZeroUsize::new(16).unwrap());
        'outer: loop {
            let timeout = self.parser.sync_timeout().sync_timeout().map(|t| t.saturating_duration_since(Instant::now()));
            events.clear();
            if let Err(e) = self.poll.wait(&mut events, timeout) {
                if e.kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            let mut got_msg = false;
            loop {
                match self.rx.try_recv() {
                    Ok(Msg::Input(bytes)) => self.writes.push_back(bytes),
                    Ok(Msg::Resize(size)) => self.pty.on_resize(size),
                    Ok(Msg::Shutdown) | Err(TryRecvError::Disconnected) => break 'outer,
                    Err(TryRecvError::Empty) => break,
                }
                got_msg = true;
            }
            // A synchronized update timed out: show what came.
            if events.is_empty() && !got_msg {
                self.parser.stop_sync(&mut *self.term.lock());
                (self.on_event)(TermEvent::Wakeup);
                continue;
            }
            for event in events.iter() {
                match event.key {
                    // The child: its exit (alacritty's PTY_CHILD_EVENT_TOKEN).
                    1 => {
                        if let Some(ChildEvent::Exited(status)) = self.pty.next_child_event() {
                            let _ = self.pty_read(&mut buf);
                            (self.on_event)(TermEvent::Exited(status.and_then(|s| s.code())));
                            break 'outer;
                        }
                    }
                    // The pty itself.
                    _ => {
                        if event.is_interrupt() {
                            continue;
                        }
                        if event.readable {
                            if let Err(e) = self.pty_read(&mut buf) {
                                // EIO: the child hung up; its exit follows.
                                if e.raw_os_error() == Some(5) {
                                    continue;
                                }
                                break 'outer;
                            }
                        }
                        if event.writable && self.pty_write().is_err() {
                            break 'outer;
                        }
                    }
                }
            }
            let needs_write = !self.writes.is_empty();
            if needs_write != interest.writable {
                interest.writable = needs_write;
                if self.pty.reregister(&self.poll, interest, PollMode::Level).is_err() {
                    break;
                }
            }
        }
        let _ = self.pty.deregister(&self.poll);
        // Dropping the pty ends the shell.
    }

    fn pty_read(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        let mut processed = 0;
        let term_arc = self.term.clone();
        let mut terminal = None;
        loop {
            let got = match self.pty.reader().read(buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => break,
                Err(e) => return Err(e),
            };
            let term = match &mut terminal {
                Some(t) => t,
                None => terminal.insert(term_arc.lock()),
            };
            self.parse(term, &buf[..got]);
            processed += got;
            if processed >= MAX_LOCKED_READ {
                break;
            }
        }
        drop(terminal);
        // Redraw unless all of it was a synchronized update still being gathered.
        if processed > 0 && self.parser.sync_bytes_count() < processed {
            (self.on_event)(TermEvent::Wakeup);
        }
        Ok(())
    }

    /// Parses bytes, stopping at each of the integration's marks to act on it right there.
    fn parse(&mut self, term: &mut Term<Listener>, bytes: &[u8]) {
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            if let Some(osc) = self.scan.feed(b) {
                self.parser.advance(term, &bytes[start..=i]);
                start = i + 1;
                self.mark(term, &osc);
            }
        }
        if start < bytes.len() {
            self.parser.advance(term, &bytes[start..]);
        }
    }

    fn mark(&mut self, term: &Term<Listener>, osc: &str) {
        let (code, rest) = osc.split_once(';').unwrap_or((osc, ""));
        let mut shell = self.shell.lock().unwrap();
        let event = match code {
            "133" => match rest.chars().next() {
                Some('B') => {
                    shell.prompt = Some((term.grid().cursor.point, term.grid().history_size()));
                    shell.reported = None;
                    shell.editing = true;
                    Some(ShellEvent::Prompt)
                }
                Some('C') => {
                    shell.editing = false;
                    shell.prompt = None;
                    shell.reported = None;
                    Some(ShellEvent::Started)
                }
                Some('D') => {
                    shell.editing = false;
                    shell.prompt = None;
                    Some(ShellEvent::Finished(rest.get(2..).and_then(|c| c.parse().ok())))
                }
                _ => None,
            },
            "7" => {
                shell.cwd = osc7_path(rest);
                None
            }
            "633" => rest.strip_prefix("E;").map(|line| ShellEvent::Ran(line.to_string())),
            "6973" => {
                let mut parts = rest.splitn(3, ';');
                match parts.next() {
                    Some("B") => {
                        let cursor = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
                        let line = parts.next().unwrap_or("").to_string();
                        shell.reported = Some((cursor.min(line.chars().count()), line));
                        shell.editing = true;
                        Some(ShellEvent::Line)
                    }
                    Some("E") => {
                        shell.reported = None;
                        shell.editing = false;
                        None
                    }
                    Some("D") => {
                        let files = parts.next().unwrap_or("").to_string();
                        let mut last = parts.next().unwrap_or("").splitn(2, ';');
                        let history_file = last.next().unwrap_or("").to_string();
                        let path = last.next().unwrap_or("").to_string();
                        Some(ShellEvent::Knowledge { files, history_file, path })
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        drop(shell);
        if let Some(e) = event {
            (self.on_event)(TermEvent::Shell(e));
        }
    }

    fn pty_write(&mut self) -> std::io::Result<()> {
        while let Some(current) = self.writes.front() {
            match self.pty.writer().write(&current[self.written..]) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    self.written += n;
                    if self.written >= current.len() {
                        self.writes.pop_front();
                        self.written = 0;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// A run of a row's text in one style: byte range, colour, bold, italic.
type Span = (usize, usize, Color, bool, bool);

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    sender: Sender,
    shell: Arc<Mutex<ShellState>>,
    /// The shell's process id, for its working directory and the dev servers it starts.
    pub pid: u32,
    pub font: Font,
    size: Size,
    /// Logical size of the widget, and its scale.
    width: f32,
    height: f32,
    scale: f32,
    cell_width: f32,
    family_found: Option<bool>,
    /// Each screen row's shaping, kept while the row's text and colours hold.
    rows: HashMap<usize, (u64, Buffer)>,
    /// The suggestion shown after the cursor, in grey, and its shaping.
    ghost: Option<(String, Buffer)>,
    exited: bool,
    /// Find in Terminal's matches, as (row counted from the top of the scrollback, first column, column after the
    /// last), and which of them is the current one.
    find: Vec<(usize, usize, usize)>,
    find_current: Option<usize>,
    /// The link under the pointer while Ctrl is held, underlined: the same (row, columns) shape.
    hover_link: Option<(usize, usize, usize)>,
}

/// How to start a shell, beyond the folder and the program.
#[derive(Debug, Clone)]
pub struct SpawnOptions {
    /// Extra environment for the shell.
    pub env: Vec<(String, String)>,
    /// Whether to run the shell with Oblyn's integration (prompt marks, the folder, completions); without it the
    /// terminal knows nothing about prompts or commands.
    pub integration: bool,
    /// Lines of scrollback to keep.
    pub scrollback: usize,
    /// Arguments for the program in place of Oblyn's integration's (an extension's `shellArgs`).
    pub args: Option<Vec<String>>,
    /// Variables the shell must not inherit. The pty library can only add to the environment, so on Unix the
    /// program is started through `env -u`, which replaces itself with it (the pid stays the shell's). Ignored on Windows.
    pub unset: Vec<String>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        SpawnOptions { env: Vec::new(), integration: true, scrollback: 10_000, args: None, unset: Vec::new() }
    }
}

impl Terminal {
    /// Starts `shell` (the user's login shell when None) in `cwd`, with Oblyn's integration when there is one for
    /// it. `on_event` runs on the pty's thread.
    pub fn spawn(cwd: &Path, shell: Option<String>, on_event: impl Fn(TermEvent) + Send + Sync + 'static) -> std::io::Result<Terminal> {
        Self::spawn_with(cwd, shell, Vec::new(), on_event)
    }

    /// `spawn`, with extra environment for the shell.
    pub fn spawn_with(
        cwd: &Path,
        shell: Option<String>,
        extra_env: Vec<(String, String)>,
        on_event: impl Fn(TermEvent) + Send + Sync + 'static,
    ) -> std::io::Result<Terminal> {
        Self::spawn_opts(cwd, shell, SpawnOptions { env: extra_env, ..Default::default() }, on_event)
    }

    /// `spawn`, with every option.
    pub fn spawn_opts(cwd: &Path, shell: Option<String>, options: SpawnOptions, on_event: impl Fn(TermEvent) + Send + Sync + 'static) -> std::io::Result<Terminal> {
        let size = Size { cols: 80, rows: 24 };
        let program = shell.filter(|s| !s.trim().is_empty()).unwrap_or_else(default_shell);
        let mut env = HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "Oblyn".into());
        let SpawnOptions { env: extra_env, integration: with_integration, scrollback, args, unset } = options;
        let mut integration = if with_integration { integration::for_shell(&program).unwrap_or_default() } else { integration::Integration::default() };
        if let Some(args) = args {
            integration.args = args;
        }
        let mut program = program;
        if cfg!(unix) && !unset.is_empty() {
            let mut wrapped = Vec::new();
            for key in &unset {
                wrapped.extend(["-u".to_string(), key.clone()]);
            }
            wrapped.push("--".into());
            wrapped.push(std::mem::replace(&mut program, "env".into()));
            wrapped.extend(integration.args);
            integration.args = wrapped;
        }
        for (k, v) in integration.env.into_iter().chain(extra_env) {
            env.insert(k, v);
        }
        // Windows takes the program as the start of one command line, so a path with spaces goes in quotes.
        let program = if cfg!(windows) && program.contains(' ') && !program.starts_with('"') { format!("\"{program}\"") } else { program };
        let options = Options {
            shell: Some(Shell::new(program, integration.args)),
            working_directory: Some(cwd.to_path_buf()),
            drain_on_exit: true,
            env,
            #[cfg(windows)]
            escape_args: true,
        };
        let window = WindowSize { num_lines: size.rows as u16, num_cols: size.cols as u16, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&options, window, 0)?;
        #[cfg(unix)]
        let pid = pty.child().id();
        #[cfg(windows)]
        let pid = pty.child_watcher().pid().map_or(0, |p| p.get());
        #[cfg(not(any(unix, windows)))]
        let pid = 0;
        let on_event: Arc<dyn Fn(TermEvent) + Send + Sync> = Arc::new(on_event);
        let sender_slot = Arc::new(Mutex::new(None));
        let listener = Listener { sender: sender_slot.clone(), on_event: on_event.clone() };
        let config = Config { scrolling_history: scrollback, ..Default::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener)));
        let (tx, rx) = mpsc::channel();
        let poll = Arc::new(Poller::new()?);
        let sender = Sender { tx, poll: poll.clone() };
        *sender_slot.lock().unwrap() = Some(sender.clone());
        let shell_state = Arc::new(Mutex::new(ShellState::default()));
        let io = Loop {
            pty,
            poll,
            rx,
            term: term.clone(),
            shell: shell_state.clone(),
            on_event,
            parser: Processor::new(),
            scan: OscScan::default(),
            writes: VecDeque::new(),
            written: 0,
        };
        std::thread::Builder::new().name("pty".into()).spawn(move || io.run())?;
        Ok(Terminal {
            term,
            sender,
            shell: shell_state,
            pid,
            font: Font::default(),
            size,
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            cell_width: 8.0,
            family_found: None,
            rows: HashMap::new(),
            ghost: None,
            exited: false,
            find: Vec::new(),
            find_current: None,
            hover_link: None,
        })
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.sender.send(Msg::Input(bytes.into()));
    }

    /// Sends a key; returns whether it meant anything to the terminal.
    pub fn key(&self, key: &Key, mods: Mods) -> bool {
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        match key_bytes(key, mods, app_cursor) {
            Some(bytes) => {
                self.scroll_to_bottom();
                self.write(bytes);
                true
            }
            None => false,
        }
    }

    /// Text from an input method or a paste. A paste is bracketed when the program asked for it, so a shell
    /// doesn't run pasted lines one by one.
    pub fn text(&self, text: &str, paste: bool) {
        self.scroll_to_bottom();
        let bracketed = paste && self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        if bracketed {
            let clean = text.replace('\x1b', "");
            self.write(format!("\x1b[200~{clean}\x1b[201~").into_bytes());
        } else {
            let text = if paste { text.replace("\r\n", "\r").replace('\n', "\r") } else { text.to_string() };
            self.write(text.into_bytes());
        }
    }

    fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    /// Scrolls the scrollback by `lines` (positive: back in history).
    pub fn scroll(&mut self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    /// Where the view is in the scrollback, for a scrollbar: (lines of history, how many lines back the view is,
    /// rows on screen).
    pub fn scrollback(&self) -> (usize, usize, usize) {
        let term = self.term.lock();
        (term.grid().history_size(), term.grid().display_offset(), self.size.rows)
    }

    /// Scrolls so the view is `offset` lines back in history (0: at the bottom).
    pub fn scroll_to_offset(&mut self, offset: usize) {
        let mut term = self.term.lock();
        let delta = offset.min(term.grid().history_size()) as i32 - term.grid().display_offset() as i32;
        if delta != 0 {
            term.scroll_display(Scroll::Delta(delta));
        }
    }

    /// Whether the view is scrolled back into history.
    pub fn scrolled_back(&self) -> bool {
        self.term.lock().grid().display_offset() != 0
    }

    /// Whether a full-screen program (vim, less) has the screen.
    pub fn alternate_screen(&self) -> bool {
        self.term.lock().mode().contains(TermMode::ALT_SCREEN)
    }

    /// The shell's working directory, as its integration reported it.
    pub fn cwd(&self) -> Option<PathBuf> {
        self.shell.lock().unwrap().cwd.clone()
    }

    /// The command line being typed at a prompt, as the shell reports it or as it reads off the screen from the
    /// prompt's end to the cursor; None when no prompt is up, or the line spans several lines.
    pub fn command_line(&self) -> Option<CommandLine> {
        let term = self.term.lock();
        let shell = self.shell.lock().unwrap();
        if !shell.editing {
            return None;
        }
        if let Some((cursor, text)) = &shell.reported {
            return Some(CommandLine { text: text.clone(), cursor: *cursor });
        }
        let (mut start, history) = shell.prompt?;
        let grid = term.grid();
        let shift = grid.history_size().saturating_sub(history) as i32;
        start.line = Line(start.line.0 - shift);
        let cursor = grid.cursor.point;
        if cursor < start {
            return None;
        }
        let last = term.last_column();
        // After a resize (a split, a narrower window) the prompt's place may lie past the new width or above what
        // the grid still holds, until the next prompt reports a fresh one: there's no line to read then.
        let top = Line(-(grid.history_size() as i32));
        if start.column > last || cursor.column > last || start.line < top {
            return None;
        }
        let cols = term.columns();
        let before = if cursor == start {
            String::new()
        } else {
            let end = if cursor.column.0 == 0 { Point::new(Line(cursor.line.0 - 1), last) } else { Point::new(cursor.line, Column(cursor.column.0 - 1)) };
            term.bounds_to_string(start, end)
        };
        let mut end_line = cursor.line;
        let bottom = Line(self.size.rows as i32 - 1);
        while end_line < bottom && grid[end_line][last].flags.contains(Flags::WRAPLINE) {
            end_line = Line(end_line.0 + 1);
        }
        let after = term.bounds_to_string(cursor, Point::new(end_line, last));
        let after = after.trim_end();
        if before.contains('\n') || after.contains('\n') {
            return None;
        }
        // The screen trims a row's trailing spaces; the cursor's distance from the prompt puts them back.
        let cells = (cursor.line.0 - start.line.0) as usize * cols + cursor.column.0 - start.column.0;
        let mut before = before;
        let typed = before.chars().count();
        if typed < cells {
            before.extend(std::iter::repeat_n(' ', cells - typed));
        }
        let cursor = before.chars().count();
        Some(CommandLine { text: before + after, cursor })
    }

    /// The top-left of the cursor's cell, in logical pixels; None while scrolled back.
    pub fn caret(&self) -> Option<(f32, f32)> {
        let term = self.term.lock();
        let grid = term.grid();
        if grid.display_offset() != 0 {
            return None;
        }
        let p = grid.cursor.point;
        Some((PAD + p.column.0 as f32 * self.cell_width, PAD + p.line.0 as f32 * self.font.line_height))
    }

    pub fn cell_width(&self) -> f32 {
        self.cell_width
    }

    /// Text to show in grey after the cursor (the rest of a command from history), or none.
    pub fn set_suggestion(&mut self, text: Option<&str>) {
        if self.ghost.as_ref().map(|g| g.0.as_str()) == text {
            return;
        }
        self.ghost = text.map(|t| (t.to_string(), Buffer::new_empty(Metrics::new(1.0, 1.0))));
    }

    /// The grid cell under a point in the widget (logical pixels), and which half of it.
    fn point_at(&self, x: f32, y: f32) -> (Point, Side) {
        let offset = self.term.lock().grid().display_offset() as i32;
        let col = ((x - PAD) / self.cell_width).clamp(0.0, (self.size.cols - 1) as f32);
        let row = ((y - PAD) / self.font.line_height).clamp(0.0, (self.size.rows - 1) as f32) as i32;
        let side = if col.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(row - offset), Column(col as usize)), side)
    }

    /// A press at (x, y): starts a selection there, by words after a double click and lines after a triple one.
    pub fn select_start(&mut self, x: f32, y: f32, count: u32) {
        let (point, side) = self.point_at(x, y);
        let kind = match count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.term.lock().selection = Some(Selection::new(kind, point, side));
    }

    pub fn select_to(&mut self, x: f32, y: f32) {
        let (point, side) = self.point_at(x, y);
        if let Some(sel) = self.term.lock().selection.as_mut() {
            sel.update(point, side);
        }
    }

    /// The selected text, if anything is selected (an empty click selects nothing).
    pub fn selection_text(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|t| !t.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.term.lock().selection = None;
    }

    // ------------------------------------------------------------ rows, find and links

    /// Rows in the scrollback and on the screen together; a row index counts from the top of the scrollback.
    pub fn total_lines(&self) -> usize {
        let term = self.term.lock();
        term.grid().history_size() + self.size.rows
    }

    /// A row's text, trailing spaces trimmed, with the grid column of each character (a wide character takes two
    /// cells, so columns and characters drift apart after one).
    pub fn row_text(&self, row: usize) -> (String, Vec<usize>) {
        let term = self.term.lock();
        let grid = term.grid();
        let line = Line(row as i32 - grid.history_size() as i32);
        if line.0 < -(grid.history_size() as i32) || line.0 >= self.size.rows as i32 {
            return (String::new(), Vec::new());
        }
        let mut text = String::new();
        let mut cols = Vec::new();
        for col in 0..self.size.cols {
            let cell = &grid[line][Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            cols.push(col);
        }
        let kept = text.trim_end().chars().count();
        text.truncate(text.char_indices().nth(kept).map_or(text.len(), |(i, _)| i));
        cols.truncate(kept);
        (text, cols)
    }

    /// The last `count` lines up to the cursor's, as one string, for reading a question off the screen. Empty rows
    /// under the last text are skipped.
    pub fn tail(&self, count: usize) -> String {
        let (cursor_row, history) = {
            let term = self.term.lock();
            (term.grid().cursor.point.line.0, term.grid().history_size())
        };
        let mut lines: Vec<String> = Vec::new();
        let mut row = cursor_row + history as i32;
        while row >= 0 && lines.len() < count {
            let (text, _) = self.row_text(row as usize);
            if !text.trim().is_empty() || !lines.is_empty() {
                lines.insert(0, text);
            }
            row -= 1;
        }
        lines.join("\n")
    }

    /// Highlights Find in Terminal's matches, `current` brightest; each is (row, first column, column after the
    /// last).
    pub fn set_find(&mut self, matches: Vec<(usize, usize, usize)>, current: Option<usize>) {
        self.find = matches;
        self.find_current = current;
    }

    pub fn clear_find(&mut self) {
        self.find.clear();
        self.find_current = None;
    }

    pub fn find_matches(&self) -> &[(usize, usize, usize)] {
        &self.find
    }

    pub fn set_find_current(&mut self, current: Option<usize>) {
        self.find_current = current;
    }

    /// Every place `query` occurs in the scrollback and on the screen, top to bottom, as (row, first column, column
    /// after the last). `query` is plain text unless `regex`; Err holds the regex's complaint.
    pub fn search(&self, query: &str, case_sensitive: bool, regex: bool) -> Result<Vec<(usize, usize, usize)>, String> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let pattern = if regex { query.to_string() } else { regex::escape(query) };
        let pattern = if case_sensitive { pattern } else { format!("(?i){pattern}") };
        let re = regex::Regex::new(&pattern).map_err(|e| e.to_string())?;
        let mut found = Vec::new();
        for row in 0..self.total_lines() {
            let (text, cols) = self.row_text(row);
            if text.is_empty() {
                continue;
            }
            for m in re.find_iter(&text).filter(|m| !m.is_empty()) {
                let start = text[..m.start()].chars().count();
                let end = start + m.as_str().chars().count();
                let first = cols[start];
                let after = cols.get(end).copied().unwrap_or(cols[end - 1] + 1);
                found.push((row, first, after));
            }
        }
        Ok(found)
    }

    /// Clears the screen and the scrollback, then asks the shell to draw its prompt again (Ctrl+K on the Mac).
    pub fn clear_all(&mut self) {
        use alacritty_terminal::vte::ansi::{ClearMode, Handler};
        {
            let mut term = self.term.lock();
            term.clear_screen(ClearMode::All);
            term.clear_screen(ClearMode::Saved);
            term.selection = None;
        }
        self.rows.clear();
        self.clear_find();
        self.write(b"\x0c".as_slice());
    }

    /// Scrolls so `row` is on screen.
    pub fn reveal_row(&mut self, row: usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let line = row as i32 - grid.history_size() as i32;
        let offset = grid.display_offset() as i32;
        let rows = self.size.rows as i32;
        let wanted = if line < -offset {
            -line
        } else if line > rows - 1 - offset {
            (rows - 1 - line).max(0)
        } else {
            offset
        };
        if wanted != offset {
            drop(term);
            self.term.lock().scroll_display(Scroll::Delta(wanted - offset));
        }
    }

    /// Selects the cells from `start` up to `end` on `row`, so a match can be copied.
    pub fn select_cells(&mut self, row: usize, start: usize, end: usize) {
        let mut term = self.term.lock();
        let line = Line(row as i32 - term.grid().history_size() as i32);
        let mut sel = Selection::new(SelectionType::Simple, Point::new(line, Column(start)), Side::Left);
        sel.update(Point::new(line, Column(end.max(start + 1) - 1)), Side::Right);
        term.selection = Some(sel);
    }

    /// The row (from the top of the scrollback) and column under a point in the widget.
    pub fn cell_at(&self, x: f32, y: f32) -> (usize, usize) {
        let (point, _) = self.point_at(x, y);
        let history = self.term.lock().grid().history_size() as i32;
        ((point.line.0 + history).max(0) as usize, point.column.0)
    }

    /// Underlines a link (row, first column, column after the last), or nothing.
    pub fn set_hover_link(&mut self, link: Option<(usize, usize, usize)>) {
        self.hover_link = link;
    }

    pub fn hover_link(&self) -> Option<(usize, usize, usize)> {
        self.hover_link
    }

    pub fn set_exited(&mut self) {
        self.exited = true;
    }
    pub fn exited(&self) -> bool {
        self.exited
    }

    pub fn line_height(&self) -> f32 {
        self.font.line_height
    }

    fn family(&self) -> Family<'_> {
        if self.family_found == Some(true) { Family::Name(&self.font.family) } else { Family::Monospace }
    }

    /// Switches to another font (from Settings); the grid is measured and fitted again at the next resize.
    pub fn set_font(&mut self, font: Font) {
        if font == self.font {
            return;
        }
        self.font = font;
        self.family_found = None;
        self.rows.clear();
        // Forces the next resize to refit the grid even though the widget's size hasn't changed.
        self.width = 0.0;
    }

    /// Fits the grid to a widget of `width` x `height` logical pixels, and tells the program its new size.
    pub fn resize(&mut self, fonts: &mut FontSystem, width: f32, height: f32, scale: f32) {
        if self.family_found.is_none() {
            let name = self.font.family.clone();
            self.family_found = Some(fonts.db().faces().any(|f| f.families.iter().any(|(n, _)| *n == name)));
            let mut b = Buffer::new(fonts, Metrics::new(self.font.size, self.font.line_height));
            b.set_text("MMMMMMMMMM", &Attrs::new().family(self.family()), Shaping::Advanced, None);
            b.shape_until_scroll(fonts, false);
            if let Some(run) = b.layout_runs().next() {
                self.cell_width = run.line_w / 10.0;
            }
        }
        if (width, height, scale) == (self.width, self.height, self.scale) {
            return;
        }
        if scale != self.scale {
            self.rows.clear();
        }
        (self.width, self.height, self.scale) = (width, height, scale);
        let pad = PAD * 2.0;
        let cols = (((width - pad) / self.cell_width).floor() as usize).max(2);
        let rows = (((height - pad) / self.font.line_height).floor() as usize).max(1);
        if (cols, rows) == (self.size.cols, self.size.rows) {
            return;
        }
        self.size = Size { cols, rows };
        self.rows.clear();
        self.term.lock().resize(self.size);
        self.sender.send(Msg::Resize(WindowSize {
            num_lines: rows as u16,
            num_cols: cols as u16,
            cell_width: self.cell_width as u16,
            cell_height: self.font.line_height as u16,
        }));
    }

    /// The screen as a frame: cell backgrounds and the selection as rectangles, each row as shaped text, and the
    /// cursor.
    pub fn frame<'a>(&'a mut self, fonts: &mut FontSystem, colors: &TerminalColors, focused: bool) -> Frame<'a> {
        let s = self.scale;
        let (cw, lh) = (self.cell_width, self.font.line_height);
        let mut rects = Vec::new();
        let mut overlay = Vec::new();
        let mut row_text: Vec<(String, Vec<Span>)> = vec![(String::new(), Vec::new()); self.size.rows];
        // Where the suggestion goes: at the cursor, when it's on screen.
        let mut ghost_at: Option<(f32, f32)> = None;
        {
            let term = self.term.lock();
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let palette = content.colors;
            let resolve = |c: AnsiColor, fg: bool| -> Color {
                match c {
                    AnsiColor::Spec(rgb) => Color::rgb(rgb.r, rgb.g, rgb.b),
                    AnsiColor::Indexed(i) => palette[i as usize].map(|rgb| Color::rgb(rgb.r, rgb.g, rgb.b)).unwrap_or_else(|| indexed(i, &colors.ansi)),
                    AnsiColor::Named(n) => {
                        if let Some(rgb) = palette[n as usize] {
                            return Color::rgb(rgb.r, rgb.g, rgb.b);
                        }
                        match n as usize {
                            i @ 0..=15 => colors.ansi[i],
                            _ if n == NamedColor::Foreground || n == NamedColor::BrightForeground => colors.foreground,
                            _ if n == NamedColor::Background => colors.background,
                            _ if n == NamedColor::Cursor => colors.cursor,
                            _ if n == NamedColor::DimForeground => dim(colors.foreground),
                            i @ 259..=266 => dim(colors.ansi[i - 259]),
                            _ => if fg { colors.foreground } else { colors.background },
                        }
                    }
                }
            };
            let cursor = content.cursor;
            let show_cursor = cursor.shape != CursorShape::Hidden;
            if show_cursor && offset == 0 && self.ghost.is_some() {
                ghost_at = Some((PAD + cursor.point.column.0 as f32 * cw, PAD + cursor.point.line.0 as f32 * lh));
            }
            let selection = content.selection;
            let history = term.grid().history_size() as i32;
            // Find's matches under the text, in the theme's yellow faded into the background, the current one
            // stronger; the link under the pointer gets an underline over everything.
            let on_screen = |row: usize, start: usize, end: usize| -> Option<Rect> {
                let screen_row = row as i32 - history + offset;
                (0..self.size.rows as i32).contains(&screen_row).then(|| Rect {
                    x: (PAD + start as f32 * cw) * s,
                    y: (PAD + screen_row as f32 * lh) * s,
                    w: (end.saturating_sub(start).max(1)) as f32 * cw * s,
                    h: lh * s,
                    color: colors.background,
                })
            };
            for (i, &(row, start, end)) in self.find.iter().enumerate() {
                if let Some(mut r) = on_screen(row, start, end) {
                    r.color = mix(colors.ansi[3], colors.background, if Some(i) == self.find_current { 0.3 } else { 0.7 });
                    rects.push(r);
                }
            }
            if let Some(mut r) = self.hover_link.and_then(|(row, start, end)| on_screen(row, start, end)) {
                let t = s.max(1.0);
                r.y += lh * s - t;
                r.h = t;
                r.color = colors.foreground;
                overlay.push(r);
            }
            for indexed in content.display_iter {
                let row = (indexed.point.line.0 + offset) as usize;
                let col = indexed.point.column.0;
                if row >= self.size.rows {
                    continue;
                }
                let cell = indexed.cell;
                if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                let (mut fg, mut bg) = (resolve(cell.fg, true), resolve(cell.bg, false));
                if cell.flags.contains(Flags::DIM) {
                    fg = dim(fg);
                }
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let x = (PAD + col as f32 * cw) * s;
                let y = (PAD + row as f32 * lh) * s;
                let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 };
                if bg != colors.background {
                    rects.push(Rect { x, y, w: cw * width * s, h: lh * s, color: bg });
                }
                if selection.is_some_and(|sel| sel.contains(indexed.point)) {
                    rects.push(Rect { x, y, w: cw * width * s, h: lh * s, color: colors.selection });
                }
                let at_cursor = show_cursor && cursor.point == indexed.point && offset == 0;
                if at_cursor {
                    match (cursor.shape, focused) {
                        (CursorShape::Block, true) => {
                            rects.push(Rect { x, y, w: cw * width * s, h: lh * s, color: colors.cursor });
                            fg = colors.background;
                        }
                        (CursorShape::Underline, _) => overlay.push(Rect { x, y: y + (lh - 2.0) * s, w: cw * s, h: 2.0 * s, color: colors.cursor }),
                        (CursorShape::Beam, _) => overlay.push(Rect { x, y, w: 2.0 * s, h: lh * s, color: colors.cursor }),
                        // Unfocused: an outline, as terminals do.
                        _ => {
                            let t = s.max(1.0);
                            for r in [(x, y, cw * s, t), (x, y + lh * s - t, cw * s, t), (x, y, t, lh * s), (x + cw * s - t, y, t, lh * s)] {
                                overlay.push(Rect { x: r.0, y: r.1, w: r.2, h: r.3, color: colors.cursor });
                            }
                        }
                    }
                }
                let c = if cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c };
                let (text, spans) = &mut row_text[row];
                // Pad to the cell's column, so text lines up with the grid even after skipped spacer cells.
                let chars = text.chars().count();
                if chars < col {
                    text.extend(std::iter::repeat_n(' ', col - chars));
                }
                let start = text.len();
                text.push(c);
                if let Some(extra) = cell.zerowidth() {
                    text.extend(extra);
                }
                let (bold, italic) = (cell.flags.contains(Flags::BOLD), cell.flags.contains(Flags::ITALIC));
                match spans.last_mut() {
                    Some(last) if last.2 == fg && last.3 == bold && last.4 == italic && last.1 == start => last.1 = text.len(),
                    _ => spans.push((start, text.len(), fg, bold, italic)),
                }
            }
        }

        let metrics = Metrics::new(self.font.size * s, lh * s);
        let family_name = self.font.family.clone();
        let use_name = self.family_found == Some(true);
        for (row, (text, spans)) in row_text.iter().enumerate() {
            let mut h = DefaultHasher::new();
            text.hash(&mut h);
            for (a, b, c, bold, italic) in spans {
                (a, b, c.r, c.g, c.b, bold, italic).hash(&mut h);
            }
            let key = h.finish();
            if self.rows.get(&row).is_some_and(|(k, _)| *k == key) {
                continue;
            }
            let base = if use_name { Attrs::new().family(Family::Name(&family_name)) } else { Attrs::new().family(Family::Monospace) };
            let rich = spans.iter().map(|(a, b, c, bold, italic)| {
                let mut attrs = base.clone().color(oblyn_frame::cosmic_text::Color::rgba(c.r, c.g, c.b, c.a));
                if *bold {
                    attrs = attrs.weight(Weight::BOLD);
                }
                if *italic {
                    attrs = attrs.style(Style::Italic);
                }
                (&text[*a..*b], attrs)
            });
            let mut buffer = self.rows.remove(&row).map(|(_, b)| b).unwrap_or_else(|| Buffer::new_empty(metrics));
            buffer.set_metrics(metrics);
            buffer.set_wrap(Wrap::None);
            buffer.set_size(None, None);
            buffer.set_rich_text(rich, &base, Shaping::Advanced, None);
            buffer.shape_until_scroll(fonts, false);
            self.rows.insert(row, (key, buffer));
        }
        self.rows.retain(|r, _| *r < row_text.len());

        let (w, h) = (self.width * s, self.height * s);
        // The suggestion after the cursor, in grey, with the key that takes it in a small outlined cap, as Warp's.
        let ghost_color = mix(colors.foreground, colors.background, 0.5);
        let (cap_w, cap_h) = (22.0 * s, 16.0 * s);
        let mut ghost_items: Vec<(f32, f32, f32)> = Vec::new();
        if let (Some((text, buffer)), Some((gx, gy))) = (self.ghost.as_mut(), ghost_at) {
            let (gx, gy) = (gx * s, gy * s);
            let avail = w - gx - 8.0 * s - cap_w - PAD * s;
            if avail > 8.0 * s {
                let base = if use_name { Attrs::new().family(Family::Name(&family_name)) } else { Attrs::new().family(Family::Monospace) };
                buffer.set_metrics(metrics);
                buffer.set_wrap(Wrap::None);
                buffer.set_size(None, None);
                buffer.set_text(text, &base.clone().color(oblyn_frame::cosmic_text::Color::rgba(ghost_color.r, ghost_color.g, ghost_color.b, 255)), Shaping::Advanced, None);
                buffer.shape_until_scroll(fonts, false);
                let text_w = buffer.layout_runs().next().map(|r| r.line_w).unwrap_or(0.0).min(avail);
                let cap_x = gx + text_w + 8.0 * s;
                let cap_y = gy + (lh * s - cap_h) / 2.0;
                let t = s.max(1.0);
                let line = mix(colors.foreground, colors.background, 0.7);
                for r in [(cap_x, cap_y, cap_w, t), (cap_x, cap_y + cap_h - t, cap_w, t), (cap_x, cap_y, t, cap_h), (cap_x + cap_w - t, cap_y, t, cap_h)] {
                    overlay.push(Rect { x: r.0, y: r.1, w: r.2, h: r.3, color: line });
                }
                // The arrow, from rectangles: a shaft and a stepped head (a glyph here would need a font the fallback
                // chain may not rasterize).
                let (mid_y, unit) = (cap_y + cap_h / 2.0, t);
                let (x0, x1) = (cap_x + 6.0 * s, cap_x + cap_w - 6.0 * s);
                overlay.push(Rect { x: x0, y: mid_y - unit / 2.0, w: x1 - x0, h: unit, color: ghost_color });
                for i in 0..4 {
                    let step = i as f32 * unit;
                    overlay.push(Rect { x: x1 - step - unit, y: mid_y - unit / 2.0 - step, w: unit, h: unit, color: ghost_color });
                    overlay.push(Rect { x: x1 - step - unit, y: mid_y - unit / 2.0 + step, w: unit, h: unit, color: ghost_color });
                }
                ghost_items.push((gx, gy, avail));
            }
        }
        let mut texts: Vec<TextItem> = (0..self.size.rows)
            .filter_map(|row| {
                self.rows.get(&row).map(|(_, buffer)| TextItem {
                    buffer,
                    x: PAD * s,
                    y: (PAD + row as f32 * lh) * s,
                    clip: (0.0, 0.0, w, h),
                    color: colors.foreground,
                })
            })
            .collect();
        if let (Some((_, buffer)), [ghost]) = (self.ghost.as_ref(), ghost_items.as_slice()) {
            texts.push(TextItem { buffer, x: ghost.0, y: ghost.1, clip: (ghost.0, ghost.1, ghost.0 + ghost.2, ghost.1 + lh * s), color: ghost_color });
        }
        Frame { width: w.ceil() as u32, height: h.ceil() as u32, background: colors.background, rects, texts, overlay }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.sender.send(Msg::Shutdown);
    }
}

/// Room around the grid, in logical pixels.
const PAD: f32 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// The system's temporary folder as a shell sees it: on macOS /var is a link to /private/var, and a shell's
    /// $PWD has the real path, so homes made here must too for ~ to match.
    #[cfg(unix)]
    fn temp_dir() -> PathBuf {
        std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir())
    }

    #[test]
    fn keys_become_xterm_bytes() {
        let none = Mods::default();
        let ctrl = Mods { ctrl: true, ..none };
        assert_eq!(key_bytes(&Key::Char('c'), ctrl, false), Some(vec![3]));
        assert_eq!(key_bytes(&Key::Up, none, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(&Key::Up, none, true), Some(b"\x1bOA".to_vec()));
        assert_eq!(key_bytes(&Key::Right, ctrl, false), Some(b"\x1b[1;5C".to_vec()));
        assert_eq!(key_bytes(&Key::Delete, none, false), Some(b"\x1b[3~".to_vec()));
        assert_eq!(key_bytes(&Key::F(5), none, false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(key_bytes(&Key::Tab, Mods { shift: true, ..none }, false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(key_bytes(&Key::Char('x'), Mods { alt: true, ..none }, false), Some(b"\x1bx".to_vec()));
    }

    #[test]
    fn reads_windows_folders_out_of_osc_7() {
        assert_eq!(osc7_path("file://PC/C:/Users/me/Code"), Some(PathBuf::from("C:\\Users\\me\\Code")));
        assert_eq!(osc7_path("file://PC/D:/"), Some(PathBuf::from("D:\\")));
        assert_eq!(osc7_path("file://PC/c:/a%20b"), Some(PathBuf::from("C:\\a b")));
        assert_eq!(osc7_path("file://host/home/me"), Some(PathBuf::from("/home/me")));
        assert_eq!(osc7_path("file:///tmp/x"), Some(PathBuf::from("/tmp/x")));
        if cfg!(windows) {
            assert_eq!(osc7_path("file://PC/c/Users/me"), Some(PathBuf::from("C:\\Users\\me")));
        }
    }

    #[test]
    fn picks_the_integrations_marks_out_of_the_stream() {
        let mut scan = OscScan::default();
        let mut found = Vec::new();
        for b in b"hi\x1b]133;A\x07\x1b[31mred\x1b]0;title\x07\x1b]7;file://host/a%20b\x1b\\\x1b]6973;B;3;git\x07".iter() {
            if let Some(osc) = scan.feed(*b) {
                found.push(osc);
            }
        }
        assert_eq!(found, vec!["133;A", "7;file://host/a%20b", "6973;B;3;git"]);
        assert_eq!(osc7_path("file://host/a%20b/c"), Some(PathBuf::from("/a b/c")));
    }

    /// bash with the integration: a prompt is reported, what's typed at it is read off the screen, and the
    /// command's run is reported with its line.
    #[cfg(unix)]
    #[test]
    fn reads_the_command_line_at_a_bash_prompt() {
        if !Path::new("/bin/bash").exists() {
            return;
        }
        let home = temp_dir().join(format!("oblyn-term-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let env = vec![("HOME".to_string(), home.to_string_lossy().into_owned()), ("PS1".to_string(), "$ ".to_string())];
        let mut term = Terminal::spawn_with(&home, Some("/bin/bash".into()), env, move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .unwrap();
        let mut fonts = FontSystem::new();
        term.resize(&mut fonts, 800.0, 400.0, 1.0);
        let wait = |want: &dyn Fn(&TermEvent) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                    Ok(e) if want(&e) => return e,
                    Ok(_) => {}
                    Err(_) => assert!(std::time::Instant::now() < deadline, "timed out"),
                }
            }
        };
        wait(&|e| *e == TermEvent::Shell(ShellEvent::Prompt));
        assert_eq!(term.cwd(), Some(home.clone()));
        term.text("echo hel", false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
            if term.command_line() == Some(CommandLine { text: "echo hel".into(), cursor: 8 }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "line: {:?}", term.command_line());
        }
        term.set_suggestion(Some("lo"));
        let colors = oblyn_frame::Theme::from_json(r#"{"type":"dark"}"#, r#"{"dark":{},"light":{}}"#).unwrap().terminal;
        let frame = term.frame(&mut fonts, &colors, true);
        // The suggestion is laid out after the cursor, with glyphs; the key cap's outline and arrow are rectangles.
        let ghost = frame.texts.last().unwrap();
        assert!(ghost.buffer.layout_runs().map(|r| r.glyphs.len()).sum::<usize>() == 2, "ghost at ({}, {})", ghost.x, ghost.y);
        assert!(frame.overlay.len() >= 13);
        term.text("lo\r", false);
        assert_eq!(wait(&|e| matches!(e, TermEvent::Shell(ShellEvent::Ran(_)))), TermEvent::Shell(ShellEvent::Ran("echo hello".into())));
        wait(&|e| matches!(e, TermEvent::Shell(ShellEvent::Finished(Some(0)))));
        wait(&|e| *e == TermEvent::Shell(ShellEvent::Prompt));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Everything on the screen, as one string with a newline per row.
    #[cfg(unix)]
    fn screen(term: &Terminal) -> String {
        let t = term.term.lock();
        let content = t.renderable_content();
        let cols = t.columns();
        let mut s = String::new();
        for (i, c) in content.display_iter.enumerate() {
            if i > 0 && i % cols == 0 {
                s.push('\n');
            }
            s.push(c.cell.c);
        }
        s
    }

    /// With OBLYN_PROMPT set, the shell shows Oblyn's robbyrussell-style prompt: the arrow, the folder's name
    /// (~ for home), and `git:(branch)` read from .git without running git, with a ✗ when the tree isn't clean.
    /// Without it, the shell's own prompt stays.
    #[cfg(unix)]
    fn shows_oblyns_prompt(shell: &str, rc: &str) {
        let home = temp_dir().join(format!("oblyn-prompt-home-{}-{}", std::process::id(), Path::new(shell).file_name().unwrap().to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("proj");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        // A worktree-style checkout: .git is a file pointing at the real git dir.
        std::fs::create_dir_all(home.join("wt")).unwrap();
        std::fs::create_dir_all(home.join("gitdir")).unwrap();
        std::fs::write(home.join("gitdir/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        std::fs::write(home.join("wt/.git"), format!("gitdir: {}\n", home.join("gitdir").display())).unwrap();
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(home.join(rc), "PS1='mine> '\nPROMPT='mine> '\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let env = vec![
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            ("OBLYN_PROMPT".to_string(), "1".to_string()),
            ("OBLYN_PROMPT_ARROW".to_string(), "->".to_string()),
        ];
        let mut term = Terminal::spawn_with(&repo.join("sub"), Some(shell.into()), env, move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .unwrap();
        let mut fonts = FontSystem::new();
        term.resize(&mut fonts, 800.0, 400.0, 1.0);
        let wait_for = |term: &Terminal, want: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
                let s = screen(term);
                if s.lines().any(|l| l.trim_end() == want) {
                    return;
                }
                assert!(std::time::Instant::now() < deadline, "waiting for {want:?}, screen:\n{s}");
            }
        };
        wait_for(&term, "->  sub git:(main)");
        term.text("cd ~/wt\r", false);
        wait_for(&term, "->  wt git:(feature/x)");
        // The colour of the branch: the cell after the "(" on the prompt's row.
        let branch_style = |term: &Terminal| {
            let t = term.term.lock();
            let content = t.renderable_content();
            let row = content.cursor.point.line;
            let cells: Vec<_> = content.display_iter.filter(|c| c.point.line == row).map(|c| c.cell.clone()).collect();
            let open = cells.iter().position(|c| c.c == '(').unwrap();
            (cells[open + 1].fg, cells[open + 1].flags.contains(Flags::DIM))
        };
        assert_eq!(branch_style(&term), (AnsiColor::Named(NamedColor::Red), false));
        // A real repository with two untracked files: a ✗ after the branch.
        if std::process::Command::new("git").args(["init", "-q", "-b", "main"]).arg(home.join("dirty")).status().is_ok_and(|s| s.success()) {
            std::fs::write(home.join("dirty/new.txt"), "x").unwrap();
            std::fs::write(home.join("dirty/other.txt"), "y").unwrap();
            term.text("cd ~/dirty\r", false);
            wait_for(&term, "->  dirty git:(main) ✗");
        }
        term.text("cd ~\r", false);
        wait_for(&term, "->  ~");
        // The arrow is green, bold, and turns red after a failed command.
        let arrow = |term: &Terminal| {
            let t = term.term.lock();
            let mut content = t.renderable_content();
            let row = content.cursor.point.line;
            let cell = content.display_iter.find(|c| c.point.line == row && c.point.column.0 == 0).unwrap().cell.clone();
            (cell.fg, cell.flags.contains(Flags::BOLD))
        };
        assert_eq!(arrow(&term), (AnsiColor::Named(NamedColor::Green), true));
        term.text("false\r", false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while arrow(&term) != (AnsiColor::Named(NamedColor::Red), true) {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
            assert!(std::time::Instant::now() < deadline, "arrow stayed {:?}", arrow(&term));
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn shows_oblyns_prompt_in_bash() {
        if Path::new("/bin/bash").exists() {
            shows_oblyns_prompt("/bin/bash", ".bashrc");
        }
    }

    #[cfg(unix)]
    #[test]
    fn shows_oblyns_prompt_in_zsh() {
        if Path::new("/bin/zsh").exists() {
            shows_oblyns_prompt("/bin/zsh", ".zshrc");
        }
    }

    /// Without OBLYN_PROMPT the user's own prompt is left alone.
    #[cfg(unix)]
    #[test]
    fn leaves_the_shells_prompt_alone_when_not_asked() {
        if !Path::new("/bin/bash").exists() {
            return;
        }
        let home = temp_dir().join(format!("oblyn-ownprompt-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".git")).unwrap();
        std::fs::write(home.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(home.join(".bashrc"), "PS1='mine> '\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let env = vec![("HOME".to_string(), home.to_string_lossy().into_owned())];
        // Not asked here, even when the test runs inside a terminal showing Oblyn's prompt.
        let unset = vec!["OBLYN_PROMPT".to_string(), "OBLYN_PROMPT_ARROW".to_string()];
        let options = SpawnOptions { env, integration: true, scrollback: 1000, args: None, unset };
        let mut term = Terminal::spawn_opts(&home, Some("/bin/bash".into()), options, move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .unwrap();
        let mut fonts = FontSystem::new();
        term.resize(&mut fonts, 800.0, 400.0, 1.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
            let s = screen(&term);
            if s.lines().any(|l| l.trim_end() == "mine>") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "screen:\n{s}");
        }
        assert!(!screen(&term).contains("(main)"));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The arrow is ➜ only when the terminal's font (or what cosmic-text falls back to) can draw it; otherwise ->.
    #[test]
    fn picks_an_arrow_the_font_can_draw() {
        let mut fonts = FontSystem::new();
        // A plain letter is always drawable, whatever the family (an unknown one falls back to monospace).
        assert!(can_draw(&mut fonts, "No Such Font", 'a'));
        // U+0378 is unassigned: no font has it.
        assert!(!can_draw(&mut fonts, "No Such Font", '\u{378}'));
        let arrow = prompt_arrow(&mut fonts, "No Such Font");
        assert_eq!(arrow, if can_draw(&mut fonts, "No Such Font", '➜') { "➜" } else { "->" });
    }

    #[test]
    fn colours_beyond_the_sixteen() {
        let ansi = [Color::rgb(0, 0, 0); 16];
        assert_eq!(indexed(16, &ansi), Color::rgb(0, 0, 0));
        assert_eq!(indexed(231, &ansi), Color::rgb(255, 255, 255));
        assert_eq!(indexed(232, &ansi), Color::rgb(8, 8, 8));
    }

    /// Runs a real shell command and reads its output off the screen.
    #[cfg(unix)]
    #[test]
    fn runs_a_shell() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let mut term = Terminal::spawn(Path::new("/"), Some("/bin/sh".into()), move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .unwrap();
        let mut fonts = FontSystem::new();
        term.resize(&mut fonts, 800.0, 400.0, 1.0);
        term.text("echo oblyn-$((40+2))\r", false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(100));
            let screen: String = {
                let t = term.term.lock();
                let content = t.renderable_content();
                content.display_iter.map(|c| c.cell.c).collect()
            };
            if screen.contains("oblyn-42") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no output: {screen:?}");
        }
        let colors = oblyn_frame::Theme::from_json(r#"{"type":"dark"}"#, r#"{"dark":{},"light":{}}"#).unwrap().terminal;
        let frame = term.frame(&mut fonts, &colors, true);
        assert!(!frame.texts.is_empty());
        // Triple-click the output's line and copy it.
        let row = {
            let t = term.term.lock();
            let content = t.renderable_content();
            content.display_iter.filter(|c| c.cell.c == '4').map(|c| c.point.line.0).last().unwrap()
        };
        let y = PAD + (row as f32 + 0.5) * term.line_height();
        term.select_start(PAD + 1.0, y, 3);
        assert_eq!(term.selection_text().map(|t| t.trim().to_string()), Some("oblyn-42".into()));
        // The last lines read back for the waiting check, and a search finds the output by row and column.
        assert!(term.tail(3).contains("oblyn-42"), "tail: {:?}", term.tail(3));
        let found = term.search("OBLYN-4", false, false).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        let (r, s, e) = found[0];
        assert_eq!(&term.row_text(r).0[s..e], "oblyn-4");
        assert_eq!(term.search("oblyn-4", true, false).unwrap(), found);
        assert_eq!(term.search(r"oblyn-\d+", false, true).unwrap()[0].2, e + 1);
        assert!(term.search("(", false, true).is_err());
        term.set_find(found.clone(), Some(0));
        term.reveal_row(r);
        term.select_cells(r, s, e);
        assert_eq!(term.selection_text().as_deref(), Some("oblyn-4"));
        let (row, col) = term.cell_at(PAD + 1.0, y);
        assert_eq!((row, col), (r, 0));
        let frame = term.frame(&mut fonts, &colors, true);
        assert!(frame.rects.iter().any(|rect| rect.w > 0.0 && (rect.y - y + term.line_height() / 2.0).abs() < 1.0), "no find highlight");
    }
}

