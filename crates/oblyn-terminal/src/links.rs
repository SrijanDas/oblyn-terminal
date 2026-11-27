//! Things in terminal output that can be clicked (with Ctrl, or ⌘ on the Mac): URLs, file references as compilers,
//! test runners and stack traces print them (`src/api/user.ts:42:7`, `./lib/x.js:10`, `/abs/path/file.rs`,
//! `src/a.ts(12,5)`), and folders. The patterns are the Mac app's (`TerminalPanel.link`), with whether a path exists
//! on disk passed in, so the matching can be tested without files.

use regex::Regex;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What a click opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Url(String),
    /// A file, with the 1-based line and column it names (0 and 1 when it names none).
    File { path: PathBuf, line: usize, column: usize },
    Folder(PathBuf),
}

/// Whether a path exists, and if so whether it's a folder.
pub type Exists<'a> = &'a dyn Fn(&Path) -> Option<bool>;

/// Rust's regex has no lookbehind, so each pattern starts with the character before the reference (or the start),
/// as a group the match is trimmed of.
fn patterns() -> &'static (Regex, Regex, Regex) {
    static RE: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    RE.get_or_init(|| {
        let url = Regex::new(r#"https?://[^\s"'<>()]+[^\s"'<>().,;:!?]"#).unwrap();
        let file = Regex::new(r"(^|[^\w/.:-])((?:\.{1,2}/|/)?[\w@.+-]+(?:/[\w@.+-]+)*\.[A-Za-z][A-Za-z0-9]{0,9})(?::(\d+)(?::(\d+))?|\((\d+),\s*(\d+)\))?").unwrap();
        // A folder: a path with at least one slash (`src/app`, `./dist/`, `~/Downloads`), linked only if it exists.
        let folder = Regex::new(r"(^|[^\w/.:~-])((?:(?:\.{1,2}/|~/|/)[\w@.+-]+(?:/[\w@.+-]+)*|[\w@.+-]+(?:/[\w@.+-]+)+)/?|(?:\.{1,2}|~)/)").unwrap();
        (url, file, folder)
    })
}

/// `raw` as a full path: `~` expanded, relative ones from `cwd`, with `.` and `..` parts folded.
fn resolve(raw: &str, cwd: &Path, home: &Path) -> PathBuf {
    let expanded = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let joined = if expanded.is_absolute() { expanded } else { cwd.join(expanded) };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    out
}

fn char_range(text: &str, bytes: Range<usize>) -> Range<usize> {
    let start = text[..bytes.start].chars().count();
    start..start + text[bytes.clone()].chars().count()
}

/// The link under character `at` of a terminal line: a URL (localhost ones included), a file that exists, with its
/// line and column if given, or a folder that exists. The range is in characters.
pub fn link_at(text: &str, at: usize, cwd: &Path, home: &Path, exists: Exists) -> Option<(Range<usize>, Link)> {
    let (url, file, folder) = patterns();
    let hit = |r: &Range<usize>| r.contains(&at);
    for m in url.find_iter(text) {
        let range = char_range(text, m.range());
        if hit(&range) {
            return Some((range, Link::Url(m.as_str().to_string())));
        }
    }
    for c in file.captures_iter(text) {
        let whole = c.get(2).unwrap();
        // The reference with its line and column, from the path to the end of the match.
        let full = whole.start()..c.get(0).unwrap().end();
        let range = char_range(text, full);
        if !hit(&range) {
            continue;
        }
        let path = resolve(whole.as_str(), cwd, home);
        let Some(is_dir) = exists(&path) else { break };
        if is_dir {
            return Some((char_range(text, whole.range()), Link::Folder(path)));
        }
        let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<usize>().ok());
        let line = num(3).or_else(|| num(5)).unwrap_or(0);
        let column = num(4).or_else(|| num(6)).unwrap_or(1);
        return Some((range, Link::File { path, line, column }));
    }
    for c in folder.captures_iter(text) {
        let m = c.get(2).unwrap();
        let range = char_range(text, m.range());
        if !hit(&range) {
            continue;
        }
        let path = resolve(m.as_str(), cwd, home);
        if exists(&path) == Some(true) {
            return Some((range, Link::Folder(path)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(path: &Path) -> Option<bool> {
        match path.to_str().unwrap() {
            "/proj/src/api/user.ts" | "/proj/lib/x.js" | "/abs/path/file.rs" | "/proj/src/a.ts" => Some(false),
            "/proj/src" | "/proj/dist" | "/home/me/Downloads" | "/home/me" | "/proj" => Some(true),
            _ => None,
        }
    }

    fn at(text: &str, i: usize) -> Option<(Range<usize>, Link)> {
        link_at(text, i, Path::new("/proj"), Path::new("/home/me"), &fake)
    }

    #[test]
    fn file_references_carry_their_line_and_column() {
        let line = "error in src/api/user.ts:42:7 - oops";
        let (range, link) = at(line, 12).unwrap();
        assert_eq!(&line[range.clone()], "src/api/user.ts:42:7");
        assert_eq!(link, Link::File { path: "/proj/src/api/user.ts".into(), line: 42, column: 7 });
        assert_eq!(at("at ./lib/x.js:10", 5).unwrap().1, Link::File { path: "/proj/lib/x.js".into(), line: 10, column: 1 });
        assert_eq!(at("see /abs/path/file.rs here", 6).unwrap().1, Link::File { path: "/abs/path/file.rs".into(), line: 0, column: 1 });
        assert_eq!(at("src/a.ts(12,5): error TS2304", 3).unwrap().1, Link::File { path: "/proj/src/a.ts".into(), line: 12, column: 5 });
        // Off the reference: nothing.
        assert_eq!(at(line, 2), None);
        // A file that doesn't exist isn't a link.
        assert_eq!(at("missing/file.ts:1:1", 3), None);
    }

    #[test]
    fn urls_stop_before_trailing_punctuation() {
        let line = "Local: http://localhost:3000/app, ready.";
        let (range, link) = at(line, 10).unwrap();
        assert_eq!(&line[range], "http://localhost:3000/app");
        assert_eq!(link, Link::Url("http://localhost:3000/app".into()));
        assert_eq!(at("(see https://example.com/x?y=1)", 8).unwrap().1, Link::Url("https://example.com/x?y=1".into()));
    }

    #[test]
    fn folders_that_exist_are_links_with_tilde_and_dots_resolved() {
        assert_eq!(at("built into ./dist/ ok", 13).unwrap().1, Link::Folder("/proj/dist".into()));
        // A folder that doesn't exist isn't one.
        assert_eq!(at("see src/api", 6), None);
        assert_eq!(at("cd ~/Downloads", 5).unwrap().1, Link::Folder("/home/me/Downloads".into()));
        assert_eq!(at("in ./src/../src", 6).unwrap().1, Link::Folder("/proj/src".into()));
        assert_eq!(at("no/such/dir", 2), None);
        // A folder named with a dot in it still opens as a folder.
        assert_eq!(at("from src/api/user.ts/", 6).map(|l| l.1), Some(Link::File { path: "/proj/src/api/user.ts".into(), line: 0, column: 1 }));
    }

    #[test]
    fn ranges_are_in_characters_not_bytes() {
        let line = "héllo src/a.ts:1:2";
        let (range, _) = at(line, 8).unwrap();
        assert_eq!(range, 6..18);
        assert_eq!(line.chars().skip(range.start).take(range.len()).collect::<String>(), "src/a.ts:1:2");
    }
}
