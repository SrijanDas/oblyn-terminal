//! Completions and the inline suggestion for a shell command line, shared by every app (the Mac app's
//! Completions.swift, in Rust): commands, aliases and functions for the command word; files and folders for
//! arguments (only folders for cd); Fig's specs for the commands they know (subcommands, options, what arguments
//! take); and the most recent matching command from history as a suggestion after the cursor.

mod index;
pub mod spec;

pub use index::{parse_history, Index};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One thing the completion menu can offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// What's shown and matched.
    pub name: String,
    pub detail: String,
    /// What replaces the word being typed when it's picked.
    pub insert: String,
    /// How many leading characters match what's typed (shown in bold); 0 for a fuzzy match.
    pub matched: usize,
}

impl Item {
    pub fn new(kind: Kind, name: impl Into<String>, detail: impl Into<String>, insert: impl Into<String>) -> Item {
        Item { kind, name: name.into(), detail: detail.into(), insert: insert.into(), matched: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Command,
    Alias,
    Function,
    Builtin,
    Subcommand,
    Option,
    Value,
    Branch,
    Folder,
    File,
}

/// How well a name matches what's typed: 0 starts with it, 1 ignoring case, 2 by the initials of its parts
/// (cp for cherry-pick), 3 its letters in order from the same first letter (chk for checkout); None not at all.
pub fn score(name: &str, word: &str) -> Option<u8> {
    if word.is_empty() || name.starts_with(word) {
        return Some(0);
    }
    let (n, w) = (name.to_lowercase(), word.to_lowercase());
    if n.starts_with(&w) {
        return Some(1);
    }
    let letters: Vec<char> = w.chars().collect();
    if letters.len() < 2 || n.chars().next() != letters.first().copied() {
        return None;
    }
    let initials: Vec<char> = n.split(|c| "-_./: ".contains(c)).filter_map(|p| p.chars().next()).collect();
    if initials.len() >= letters.len() && initials[..letters.len()] == letters[..] {
        return Some(2);
    }
    let mut i = 0;
    for c in n.chars() {
        if i < letters.len() && c == letters[i] {
            i += 1;
        }
    }
    (i == letters.len()).then_some(3)
}

pub fn matches(name: &str, word: &str) -> bool {
    score(name, word).is_some()
}

/// What the shell knows about one terminal (sent by Oblyn's shell integration), for completions.
#[derive(Debug, Clone, Default)]
pub struct Shell {
    pub aliases: HashMap<String, String>,
    pub functions: Vec<String>,
    pub path: String,
    pub history_file: Option<String>,
}

impl Shell {
    /// Reads the alias and function lists the integration wrote (`base`.aliases: name NUL value NUL …;
    /// `base`.functions: names, NUL-separated).
    pub fn load_files(&mut self, base: &str) {
        let fields = |suffix: &str| -> Vec<String> {
            let text = std::fs::read(format!("{base}{suffix}")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            text.split('\0').map(str::to_string).collect()
        };
        let a = fields(".aliases");
        self.aliases = a.as_chunks::<2>().0.iter().map(|[k, v]| (k.clone(), v.clone())).filter(|(k, _)| !k.is_empty()).collect();
        self.functions = fields(".functions").into_iter().filter(|f| !f.is_empty()).collect();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Completion {
    pub items: Vec<Item>,
    /// Where the word being completed starts, in characters of the line.
    pub word_start: usize,
    /// The rest of a command from history that starts with the whole line, if the cursor is at the end.
    pub suggestion: Option<String>,
}

pub const BUILTINS: &[&str] = &[
    "cd", "echo", "export", "source", "alias", "unalias", "exit", "pushd", "popd", "history", "kill", "jobs", "fg", "bg", "type", "which", "unset",
    "set", "eval", "exec", "printf", "read", "test", "time", "ulimit", "umask", "wait", "where",
];
const FOLDER_ONLY: &[&str] = &["cd", "pushd", "rmdir", "z"];
const WRAPPERS: &[&str] = &["sudo", "env", "time", "nohup", "command", "builtin", "noglob"];

/// The words of the line up to the cursor: where the current one starts, whether it's the command (first word, or
/// the first after |, &&, ||, ; or a leading sudo/env), and the command it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub word: String,
    pub word_start: usize,
    pub is_command: bool,
    pub command: Option<String>,
    /// The words between the command and the one being typed.
    pub args: Vec<String>,
    pub quoted: bool,
}

/// `cursor` is in characters.
pub fn context(line: &str, cursor: usize) -> Context {
    let chars: Vec<char> = line.chars().take(cursor).collect();
    let mut words: Vec<(String, usize)> = Vec::new();
    let (mut current, mut start, mut in_word) = (String::new(), 0, false);
    let (mut quote, mut escaped): (Option<char>, bool) = (None, false);
    let mut command_starts = vec![0usize];
    for (i, &c) in chars.iter().enumerate() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '\\' => {
                if !in_word {
                    in_word = true;
                    start = i;
                }
                escaped = true;
            }
            '\'' | '"' => {
                if !in_word {
                    in_word = true;
                    start = i;
                }
                quote = Some(c);
            }
            ' ' | '\t' => {
                if in_word {
                    words.push((std::mem::take(&mut current), start));
                }
                in_word = false;
            }
            '|' | '&' | ';' => {
                if in_word {
                    words.push((std::mem::take(&mut current), start));
                }
                in_word = false;
                command_starts.push(words.len());
            }
            _ => {
                if !in_word {
                    in_word = true;
                    start = i;
                }
                current.push(c);
            }
        }
    }
    let at_new_word = !in_word;
    if in_word {
        words.push((current, start));
    }
    // Skip sudo / env / time, and assignments, to find the command itself.
    let mut ci = *command_starts.last().unwrap_or(&0);
    let limit = words.len() - if at_new_word { 0 } else { 1 };
    while ci < limit && (WRAPPERS.contains(&words[ci].0.as_str()) || words[ci].0.contains('=')) {
        ci += 1;
    }
    let word_start = if at_new_word { chars.len() } else { words.last().map_or(0, |w| w.1) };
    let word_index = if at_new_word { words.len() } else { words.len() - 1 };
    let word = if at_new_word { String::new() } else { words.last().map(|w| w.0.clone()).unwrap_or_default() };
    let args = if ci + 1 < word_index { words[ci + 1..word_index].iter().map(|w| w.0.clone()).collect() } else { Vec::new() };
    Context {
        word,
        word_start,
        is_command: word_index == ci,
        command: (ci < words.len() && word_index > ci).then(|| words[ci].0.clone()),
        args,
        quoted: quote.is_some(),
    }
}

/// `force` is Tab asking: then later arguments are offered on an empty word too.
pub fn complete(line: &str, cursor: usize, cwd: &Path, shell: &Shell, index: &std::sync::Arc<Index>, force: bool) -> Completion {
    let ctx = context(line, cursor);
    let mut items: Vec<Item> = Vec::new();
    if ctx.is_command {
        if !ctx.word.is_empty() && !ctx.word.contains('/') {
            items = commands(&ctx.word, shell, index);
        } else if ctx.word.contains('/') {
            items = paths(&ctx.word, cwd, false, ctx.quoted);
        }
    } else if let Some(mut command) = ctx.command.clone() {
        // An alias completes as what it stands for: gco -b … is git checkout -b ….
        let mut args = ctx.args.clone();
        if let Some(expansion) = shell.aliases.get(&command) {
            let parts: Vec<String> = expansion.split(' ').filter(|p| !p.is_empty() && !p.contains('=')).map(str::to_string).collect();
            if let Some(first) = parts.first() {
                command = first.clone();
                args = parts[1..].iter().cloned().chain(args).collect();
            }
        }
        let folders = FOLDER_ONLY.contains(&command.as_str());
        if command == "make" {
            items = spec::generators::make_targets(cwd, &ctx.word);
        } else if let Some(from_spec) = (!folders).then(|| spec::items(&command, &args, &ctx.word, cwd, ctx.quoted, force)).flatten() {
            // A spec knows the command: subcommands, options and what its arguments take, files only where it says.
            items = from_spec.into_iter().take(80).collect();
        } else if folders || !ctx.word.is_empty() {
            // Arguments: folders for cd and friends even before anything is typed; files and folders once a word starts.
            items = paths(&ctx.word, cwd, folders, ctx.quoted);
        }
    }
    let mut suggestion = None;
    let line_chars = line.chars().count();
    if cursor == line_chars && !line.trim().is_empty() {
        // A cd from history only if that folder is there from here (history doesn't know where it ran).
        let fits = |entry: &str| -> bool {
            if entry.chars().count() <= line_chars || !entry.starts_with(line) {
                return false;
            }
            let Some(target) = entry.strip_prefix("cd ") else { return true };
            let target = expand_tilde(target.trim()).replace("\\ ", " ");
            target == "-" || resolve(cwd, &target).is_dir()
        };
        let here = index.history_in(&cwd.to_string_lossy());
        let found = here.iter().find(|e| fits(e)).cloned().or_else(|| index.history().iter().find(|e| fits(e)).cloned());
        suggestion = found.map(|e| e.chars().skip(line_chars).collect());
    }
    let context_key = if ctx.is_command {
        String::new()
    } else {
        let mut k = vec![ctx.command.clone().unwrap_or_default()];
        k.extend(ctx.args.iter().cloned());
        k.join(" ") + " "
    };
    items = rank(items, &ctx.word, &context_key, cwd, index);
    // Nothing to add: the only match is what's typed already, unless it says something (an alias's expansion).
    if items.len() == 1 && items[0].insert.trim() == ctx.word && items[0].kind != Kind::Alias {
        items.clear();
    }
    Completion { items, word_start: ctx.word_start, suggestion }
}

/// Best matches first: how well each matches what's typed, then how often what it makes has run (counted for whole
/// sequences, so after "git " the subcommands you use come first, and after "git checkout " your usual branches),
/// with what ran in this folder lately ahead of the rest, most recent first. Files and folders keep their own order
/// among equals.
pub fn rank(items: Vec<Item>, word: &str, context: &str, cwd: &Path, index: &Index) -> Vec<Item> {
    let here = index.history_in(&cwd.to_string_lossy());
    // Paths match on the name after the last slash.
    let typed = word.rsplit('/').next().unwrap_or(word);
    let typed_len = typed.chars().count();
    let mut scored: Vec<(Item, u8, usize, usize)> = items
        .into_iter()
        .enumerate()
        .map(|(i, mut item)| {
            let quality = score(&item.name, typed).unwrap_or(4);
            item.matched = if quality <= 1 { typed_len } else { 0 };
            let key = format!("{context}{}", item.name.trim_matches(|c| c == ' ' || c == '/'));
            // Ran here lately: ahead of everything else, the more recent the higher.
            let recent_here = here.iter().position(|h| *h == key || h.starts_with(&format!("{key} "))).map_or(0, |p| 1_000_000 - p);
            (item, quality, recent_here + index.sequence_uses(&key), i)
        })
        .collect();
    // Letters in order are a last resort: only when nothing starts with what's typed or matches its initials.
    let best = scored.iter().map(|s| s.1).min().unwrap_or(4);
    scored.retain(|s| best >= 3 || s.1 <= 2);
    scored.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)).then(a.3.cmp(&b.3)));
    scored.into_iter().map(|s| s.0).collect()
}

/// Aliases, functions, builtins and programs on PATH that start with `prefix`, the ones used most first.
pub fn commands(prefix: &str, shell: &Shell, index: &std::sync::Arc<Index>) -> Vec<Item> {
    let mut seen = HashSet::new();
    let mut out: Vec<Item> = Vec::new();
    let mut add = |name: &str, kind: Kind, detail: String| {
        if name.starts_with(prefix) && seen.insert(name.to_string()) {
            out.push(Item::new(kind, name, detail, format!("{name} ")));
        }
    };
    for (name, value) in &shell.aliases {
        add(name, Kind::Alias, format!("Alias for \"{value}\""));
    }
    for name in &shell.functions {
        if !name.starts_with('_') && !name.starts_with('+') && !name.contains(':') {
            add(name, Kind::Function, "Function".into());
        }
    }
    for name in BUILTINS {
        add(name, Kind::Builtin, "Shell builtin".into());
    }
    for name in index.commands(&shell.path).iter() {
        add(name, Kind::Command, String::new());
    }
    out.sort_by(|a, b| {
        let (ea, eb) = (a.name == prefix, b.name == prefix);
        if ea != eb {
            return eb.cmp(&ea);
        }
        let (ua, ub) = (index.command_uses(&a.name), index.command_uses(&b.name));
        ub.cmp(&ua).then(a.name.len().cmp(&b.name.len())).then(a.name.cmp(&b.name))
    });
    out.truncate(50);
    out
}

/// Entries of the folder `word` points into whose names start with what follows its last slash.
pub fn paths(word: &str, cwd: &Path, folders_only: bool, quoted: bool) -> Vec<Item> {
    let (dir_part, name_prefix) = match word.rfind('/') {
        Some(i) => (&word[..=i], &word[i + 1..]),
        None => ("", word),
    };
    let dir = resolve(cwd, &expand_tilde(dir_part));
    let Ok(entries) = std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new("/") } else { &dir }) else { return Vec::new() };
    let show_hidden = name_prefix.starts_with('.');
    let mut out: Vec<Item> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(name_prefix) || (!show_hidden && name.starts_with('.')) {
            continue;
        }
        let is_dir = entry.path().is_dir();
        if folders_only && !is_dir {
            continue;
        }
        let shown = if is_dir { format!("{name}/") } else { name };
        let escaped = if quoted { shown.clone() } else { escape(&shown) };
        let insert = format!("{dir_part}{escaped}{}", if is_dir { "" } else { " " });
        out.push(Item::new(if is_dir { Kind::Folder } else { Kind::File }, shown, if is_dir { "Directory" } else { "File" }, insert));
    }
    out.sort_by(|a, b| {
        let (fa, fb) = (a.kind == Kind::Folder, b.kind == Kind::Folder);
        fb.cmp(&fa).then_with(|| natural_cmp(&a.name, &b.name))
    });
    out.truncate(200);
    out
}

/// Finder-style ordering: case-insensitive, with runs of digits compared as numbers (file2 before file10).
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                let mut m = String::new();
                while let Some(c) = x.peek().filter(|c| c.is_ascii_digit()) {
                    n.push(*c);
                    x.next();
                }
                while let Some(d) = y.peek().filter(|d| d.is_ascii_digit()) {
                    m.push(*d);
                    y.next();
                }
                let o = n.parse::<u64>().unwrap_or(0).cmp(&m.parse::<u64>().unwrap_or(0));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Backslashes before the characters the shell would otherwise read specially.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if " '\"\\$`!&|;()<>*?[]{}#~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The user's home folder: HOME, or on Windows USERPROFILE when HOME isn't set (PowerShell sets neither).
fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty()).or_else(|| if cfg!(windows) { std::env::var("USERPROFILE").ok() } else { None })
}

pub fn expand_tilde(s: &str) -> String {
    if s == "~" || s.starts_with("~/") || (cfg!(windows) && s.starts_with("~\\")) {
        if let Some(home) = home() {
            return format!("{home}{}", &s[1..]);
        }
    }
    s.to_string()
}

fn resolve(cwd: &Path, target: &str) -> PathBuf {
    if target.starts_with('/') || Path::new(target).is_absolute() {
        PathBuf::from(target)
    } else {
        cwd.join(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_like_the_mac() {
        assert_eq!(score("checkout", "che"), Some(0));
        assert_eq!(score("Checkout", "che"), Some(1));
        assert_eq!(score("cherry-pick", "cp"), Some(2));
        assert_eq!(score("checkout", "chk"), Some(3));
        assert_eq!(score("checkout", "xo"), None);
        assert_eq!(score("anything", ""), Some(0));
    }

    /// The specs are built into the binary from specs/: git's subcommands come from them.
    #[test]
    fn completes_git_subcommands_from_the_bundled_spec() {
        let dir = std::env::temp_dir().join(format!("oblyn-complete-spec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let index = Index::new(dir.join("history.json"));
        let c = complete("git ch", 6, &dir, &Shell::default(), &index, true);
        let names: Vec<&str> = c.items.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"checkout"), "{names:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn finds_the_command_and_its_arguments() {
        let c = context("git checkout -b feat", 20);
        assert_eq!(c.command.as_deref(), Some("git"));
        assert_eq!(c.args, vec!["checkout", "-b"]);
        assert_eq!((c.word.as_str(), c.word_start, c.is_command), ("feat", 16, false));
        let c = context("ls | gr", 7);
        assert_eq!((c.word.as_str(), c.is_command), ("gr", true));
        let c = context("sudo apt ins", 12);
        assert_eq!((c.command.as_deref(), c.word.as_str()), (Some("apt"), "ins"));
        let c = context("echo 'a b", 9);
        assert!(c.quoted);
        assert_eq!(c.word, "a b");
        let c = context("git ", 4);
        assert_eq!((c.word.as_str(), c.word_start, c.command.as_deref()), ("", 4, Some("git")));
    }

    #[test]
    fn escapes_and_expands() {
        assert_eq!(escape("a b$c"), "a\\ b\\$c");
        std::env::set_var("HOME", "/home/x");
        assert_eq!(expand_tilde("~/src"), "/home/x/src");
        assert_eq!(expand_tilde("~x"), "~x");
    }

    #[test]
    fn completes_folders_for_cd_and_suggests_from_history() {
        let dir = std::env::temp_dir().join(format!("oblyn-complete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let index = Index::new(dir.join("history.json"));
        let shell = Shell::default();
        let r = complete("cd ", 3, &dir, &shell, &index, false);
        assert_eq!(r.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["src/"]);
        let r = complete("cat n", 5, &dir, &shell, &index, false);
        assert_eq!(r.items[0].insert, "notes.txt ");
        assert_eq!(r.word_start, 4);
        index.ran("cargo test --workspace", None);
        let r = complete("cargo t", 7, &dir, &shell, &index, false);
        assert_eq!(r.suggestion.as_deref(), Some("est --workspace"));
        let r = complete("cargo t", 3, &dir, &shell, &index, false);
        assert_eq!(r.suggestion, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
