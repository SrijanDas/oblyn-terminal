//! The programs on PATH (scanned once per PATH, in the background), the shell's history (most recent first), and
//! the commands run in Oblyn's terminals by the folder they ran in, kept across launches.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Index {
    inner: Mutex<Inner>,
    /// Where the per-folder history is kept (terminal-history.json in the app's data folder).
    folder_file: PathBuf,
}

#[derive(Default)]
struct Inner {
    path_commands: HashMap<String, Arc<Vec<String>>>,
    scanning: HashSet<String>,
    history: Arc<Vec<String>>,
    /// How often each command word starts a line in history, for ranking.
    uses: HashMap<String, usize>,
    /// How often each run of a line's first words ("git", "git checkout", "git checkout main") appears in history.
    sequences: HashMap<String, usize>,
    history_loaded: Option<String>,
    by_folder: HashMap<String, Vec<String>>,
    by_folder_loaded: bool,
    save_scheduled: bool,
}

impl Index {
    pub fn new(folder_file: PathBuf) -> Arc<Index> {
        Arc::new(Index { inner: Mutex::new(Inner::default()), folder_file })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn history(&self) -> Arc<Vec<String>> {
        self.lock().history.clone()
    }

    pub fn command_uses(&self, word: &str) -> usize {
        self.lock().uses.get(word).copied().unwrap_or(0)
    }

    pub fn sequence_uses(&self, key: &str) -> usize {
        self.lock().sequences.get(key).copied().unwrap_or(0)
    }

    /// What ran in a folder, most recent first.
    pub fn history_in(&self, folder: &str) -> Vec<String> {
        self.load_folders();
        self.lock().by_folder.get(folder).cloned().unwrap_or_default()
    }

    fn load_folders(&self) {
        {
            let mut inner = self.lock();
            if inner.by_folder_loaded {
                return;
            }
            inner.by_folder_loaded = true;
        }
        let Some(saved) = std::fs::read(&self.folder_file).ok().and_then(|d| serde_json::from_slice::<HashMap<String, Vec<String>>>(&d).ok()) else { return };
        let mut inner = self.lock();
        for (k, v) in saved {
            inner.by_folder.entry(k).or_insert(v);
        }
    }

    fn sequences(entry: &str, counts: &mut HashMap<String, usize>) {
        let mut key = String::new();
        for w in entry.split(' ').filter(|w| !w.is_empty()).take(4) {
            if !key.is_empty() {
                key.push(' ');
            }
            key.push_str(w);
            *counts.entry(key.clone()).or_insert(0) += 1;
        }
    }

    /// The executables on `path`: empty until a background scan of it finishes.
    pub fn commands(self: &Arc<Self>, path: &str) -> Arc<Vec<String>> {
        let mut inner = self.lock();
        if let Some(c) = inner.path_commands.get(path) {
            return c.clone();
        }
        if inner.scanning.insert(path.to_string()) {
            let (index, path) = (self.clone(), path.to_string());
            std::thread::spawn(move || {
                let mut names = HashSet::new();
                for dir in std::env::split_paths(&path) {
                    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if !name.starts_with('.') && is_executable(&entry.path()) {
                            names.insert(command_name(&name));
                        }
                    }
                }
                let mut sorted: Vec<String> = names.into_iter().collect();
                sorted.sort();
                index.lock().path_commands.insert(path, Arc::new(sorted));
            });
        }
        Arc::new(Vec::new())
    }

    /// Reads the history file once (again if another one is named), in the background.
    pub fn load_history(self: &Arc<Self>, file: &str) {
        {
            let mut inner = self.lock();
            if inner.history_loaded.as_deref() == Some(file) {
                return;
            }
            inner.history_loaded = Some(file.to_string());
        }
        let (index, file) = (self.clone(), file.to_string());
        std::thread::spawn(move || {
            let entries = parse_history(&std::fs::read(&file).unwrap_or_default());
            let mut seen = HashSet::new();
            let mut recent = Vec::new();
            let (mut uses, mut sequences) = (HashMap::new(), HashMap::new());
            for e in entries.iter().rev() {
                if seen.insert(e.clone()) {
                    recent.push(e.clone());
                }
            }
            for e in &entries {
                if let Some(w) = e.split(' ').next() {
                    *uses.entry(w.to_string()).or_insert(0) += 1;
                }
                Self::sequences(e, &mut sequences);
            }
            let mut inner = index.lock();
            // Commands run since the app started stay in front of what the file had.
            let mut all: Vec<String> = inner.history.iter().filter(|h| !seen.contains(*h)).cloned().collect();
            all.extend(recent);
            all.truncate(20_000);
            inner.history = Arc::new(all);
            for (k, v) in uses {
                *inner.uses.entry(k).or_insert(0) += v;
            }
            for (k, v) in sequences {
                *inner.sequences.entry(k).or_insert(0) += v;
            }
        });
    }

    /// A command that just ran goes to the front, overall and for the folder it ran in.
    pub fn ran(self: &Arc<Self>, command: &str, folder: Option<&str>) {
        let c = command.trim();
        if c.is_empty() {
            return;
        }
        self.load_folders();
        let mut inner = self.lock();
        let mut history: Vec<String> = inner.history.iter().filter(|h| h.as_str() != c).cloned().collect();
        history.insert(0, c.to_string());
        inner.history = Arc::new(history);
        if let Some(w) = c.split(' ').next() {
            *inner.uses.entry(w.to_string()).or_insert(0) += 1;
        }
        let mut seq = std::mem::take(&mut inner.sequences);
        Self::sequences(c, &mut seq);
        inner.sequences = seq;
        let Some(folder) = folder else { return };
        let list = inner.by_folder.entry(folder.to_string()).or_default();
        list.retain(|l| l != c);
        list.insert(0, c.to_string());
        list.truncate(300);
        // Not a growing pile of folders: the most used few hundred.
        if inner.by_folder.len() > 400 {
            let mut folders: Vec<(String, Vec<String>)> = inner.by_folder.drain().collect();
            folders.sort_by_key(|f| std::cmp::Reverse(f.1.len()));
            inner.by_folder = folders.into_iter().take(300).collect();
        }
        if inner.save_scheduled {
            return;
        }
        inner.save_scheduled = true;
        drop(inner);
        let index = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let snapshot = {
                let mut inner = index.lock();
                inner.save_scheduled = false;
                inner.by_folder.clone()
            };
            if let Ok(data) = serde_json::to_vec(&snapshot) {
                if let Some(dir) = index.folder_file.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let tmp = index.folder_file.with_extension("json.tmp");
                if std::fs::write(&tmp, data).is_ok() {
                    let _ = std::fs::rename(&tmp, &index.folder_file);
                }
            }
        });
    }
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// What a shell runs by name on Windows: the extensions in a default PATHEXT, plus PowerShell scripts.
#[cfg(not(unix))]
const EXECUTABLE_EXTENSIONS: [&str; 5] = ["exe", "cmd", "bat", "com", "ps1"];

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file() && path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXECUTABLE_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The name a program is typed as: on Windows without its extension (`git`, not `git.exe`), as a shell accepts it.
#[cfg(unix)]
fn command_name(file_name: &str) -> String {
    file_name.to_string()
}

#[cfg(not(unix))]
fn command_name(file_name: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && EXECUTABLE_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)) => stem.to_string(),
        _ => file_name.to_string(),
    }
}

/// A shell history file: zsh's optional ": <time>:<duration>;" prefixes and "metafied" bytes (0x83 followed by
/// the byte XOR 32) for characters zsh treats specially, bash's "#<time>" lines when HISTTIMEFORMAT is set, and
/// lines continued with a trailing backslash in either.
pub fn parse_history(data: &[u8]) -> Vec<String> {
    let mut bytes = Vec::with_capacity(data.len());
    let mut meta = false;
    for &b in data {
        if meta {
            bytes.push(b ^ 32);
            meta = false;
        } else if b == 0x83 {
            meta = true;
        } else {
            bytes.push(b);
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    let mut pending = String::new();
    for raw in text.split('\n') {
        let mut line = raw;
        if pending.is_empty() {
            if line.starts_with(": ") {
                if let Some(semi) = line.find(';') {
                    line = &line[semi + 1..];
                }
            } else if line.len() > 1 && line.starts_with('#') && line[1..].bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
        }
        if let Some(cont) = line.strip_suffix('\\') {
            pending.push_str(cont);
            pending.push('\n');
            continue;
        }
        let entry = format!("{pending}{line}").trim().to_string();
        pending.clear();
        // One-line commands only: a multi-line one wouldn't fit an inline suggestion.
        if !entry.is_empty() && !entry.contains('\n') {
            out.push(entry);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_zsh_and_bash_history() {
        let zsh = b": 1700000000:0;git status\n: 1700000001:0;echo caf\x83\xe3\x83\x89\nls \\\n-la\n";
        assert_eq!(parse_history(zsh), vec!["git status", "echo café"]);
        let bash = b"#1700000000\ngit status\n#1700000001\ncargo build\n\n";
        assert_eq!(parse_history(bash), vec!["git status", "cargo build"]);
    }

    #[test]
    fn counts_uses_and_keeps_folder_history() {
        let file = std::env::temp_dir().join(format!("oblyn-index-{}.json", std::process::id()));
        let index = Index::new(file.clone());
        index.ran("git checkout main", Some("/p"));
        index.ran("git checkout main", Some("/p"));
        index.ran("git status", Some("/q"));
        assert_eq!(index.history().as_slice(), ["git status", "git checkout main"]);
        assert_eq!(index.command_uses("git"), 3);
        assert_eq!(index.sequence_uses("git checkout"), 2);
        assert_eq!(index.history_in("/p"), vec!["git checkout main"]);
        let _ = std::fs::remove_file(file);
    }
}
