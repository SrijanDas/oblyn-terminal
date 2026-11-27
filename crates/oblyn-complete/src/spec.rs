//! A command's completion spec, from Fig's open-source specs (MIT; the files the Mac app bundles, embedded here by
//! build.rs): its subcommands, options and arguments, with descriptions. Keys are short to keep the bundle small:
//! n names, d description, h hidden, l spec to load, c subcommands, o options, a arguments.

use crate::{escape, matches, paths, Item, Kind};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

include!(concat!(env!("OUT_DIR"), "/specs.rs"));

#[derive(Deserialize)]
pub struct CommandSpec {
    pub n: Vec<String>,
    pub d: Option<String>,
    pub h: Option<u8>,
    pub l: Option<String>,
    pub c: Option<Vec<CommandSpec>>,
    pub o: Option<Vec<OptionSpec>>,
    pub a: Option<Vec<ArgSpec>>,
}

#[derive(Deserialize, Clone)]
pub struct OptionSpec {
    pub n: Vec<String>,
    pub d: Option<String>,
    pub a: Option<Vec<ArgSpec>>,
    pub h: Option<u8>,
    /// Persistent: offered in subcommands too.
    pub p: Option<u8>,
}

#[derive(Deserialize, Clone)]
pub struct ArgSpec {
    pub n: Option<String>,
    pub d: Option<String>,
    pub o: Option<u8>,
    /// Variadic: takes any number of values.
    pub v: Option<u8>,
    /// "filepaths" / "folders".
    pub t: Option<Vec<String>>,
    pub s: Option<Vec<SuggestionSpec>>,
    pub g: Option<Vec<GeneratorSpec>>,
}

#[derive(Deserialize, Clone)]
pub struct SuggestionSpec {
    pub n: Vec<String>,
    pub d: Option<String>,
    pub h: Option<u8>,
}

/// What a spec's generator lists, kept as data: a template, or the shell script it would run (Oblyn recognizes the
/// common ones, such as git's branches, and lists them itself), or f when it was code.
#[derive(Deserialize, Clone)]
pub struct GeneratorSpec {
    pub t: Option<Vec<String>>,
    pub s: Option<String>,
    pub f: Option<u8>,
}

/// Loads specs on first use, keeping the most recently used in memory.
#[derive(Default)]
struct Store {
    cache: HashMap<String, Arc<CommandSpec>>,
    order: Vec<String>,
    missing: HashSet<String>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Mutex::default)
}

fn key(name: &str) -> String {
    name.replace('/', "~")
}

/// Whether a spec exists for the command.
pub fn has(command: &str) -> bool {
    SPECS.binary_search_by(|(n, _)| n.cmp(&key(command).as_str())).is_ok()
}

pub fn spec(name: &str) -> Option<Arc<CommandSpec>> {
    let k = key(name);
    {
        let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = s.cache.get(&k).cloned() {
            s.order.retain(|o| *o != k);
            s.order.push(k);
            return Some(found);
        }
        if s.missing.contains(&k) {
            return None;
        }
    }
    let packed = SPECS.binary_search_by(|(n, _)| n.cmp(&k.as_str())).ok().map(|i| SPECS[i].1)?;
    let mut json = Vec::new();
    let parsed = flate2::read::DeflateDecoder::new(packed).read_to_end(&mut json).ok().and_then(|_| serde_json::from_slice::<CommandSpec>(&json).ok());
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    let Some(parsed) = parsed else {
        s.missing.insert(k);
        return None;
    };
    let spec = Arc::new(parsed);
    s.cache.insert(k.clone(), spec.clone());
    s.order.push(k);
    // A couple of dozen specs at most: the big ones (aws, gcloud) are a few MB decoded.
    while s.order.len() > 24 {
        let old = s.order.remove(0);
        s.cache.remove(&old);
    }
    Some(spec)
}

/// Following a command line through a spec: subcommands descend, options (and the values they take) are skipped,
/// other words are positional arguments. What's offered for the word being typed comes from where that lands.
/// `force` is Tab asking: then later arguments are offered on an empty word too. None: no spec for the command.
pub fn items(command: &str, args: &[String], word: &str, cwd: &Path, quoted: bool, force: bool) -> Option<Vec<Item>> {
    let mut current = spec(command)?;
    let mut persistent: Vec<OptionSpec> = current.o.iter().flatten().filter(|o| o.p == Some(1)).cloned().collect();
    let mut position = 0usize;
    let mut pending_value: Option<ArgSpec> = None;
    for tok in args {
        if pending_value.take().is_some() {
            continue;
        }
        if let Some(sub) = current.c.iter().flatten().find(|s| s.n.iter().any(|n| n == tok)) {
            current = match sub.l.as_deref().and_then(spec) {
                Some(loaded) => loaded,
                // A nested spec is kept alive by its parent; clone what the walk needs.
                None => Arc::new(CommandSpec {
                    n: sub.n.clone(),
                    d: sub.d.clone(),
                    h: sub.h,
                    l: None,
                    c: sub.c.as_ref().map(|c| c.iter().map(shallow).collect()),
                    o: sub.o.clone(),
                    a: sub.a.clone(),
                }),
            };
            persistent.extend(current.o.iter().flatten().filter(|o| o.p == Some(1)).cloned());
            position = 0;
            continue;
        }
        // A lone "-" (git checkout -, cd -) or a value the argument lists is the argument itself, not an option.
        let listed = current.a.as_ref().is_some_and(|a| position < a.len() && a[position].s.iter().flatten().any(|s| s.n.iter().any(|n| n == tok)));
        if tok.starts_with('-') && tok != "-" && !listed {
            let name = tok.split('=').next().unwrap_or("");
            let opt = current.o.iter().flatten().find(|o| o.n.iter().any(|n| n == name)).or_else(|| persistent.iter().find(|o| o.n.iter().any(|n| n == name)));
            if let Some(a) = opt.and_then(|o| o.a.as_ref()).and_then(|a| a.first()) {
                if !tok.contains('=') && a.o != Some(1) {
                    pending_value = Some(a.clone());
                }
            }
            continue;
        }
        // A positional argument; a variadic one keeps taking words.
        if current.a.as_ref().is_some_and(|a| position < a.len() && a[position].v == Some(1)) {
            continue;
        }
        position += 1;
    }
    let mut out: Vec<Item> = Vec::new();
    if let Some(value) = pending_value {
        out.extend(values(&value, word, cwd, command, quoted));
        return Some(out);
    }
    if word.starts_with('-') {
        let mut seen = HashSet::new();
        for opt in current.o.iter().flatten().chain(persistent.iter()).filter(|o| o.h != Some(1)) {
            if let Some(name) = opt.n.iter().find(|n| matches(n, word) && seen.insert((*n).clone())) {
                out.push(Item::new(Kind::Option, name.clone(), opt.d.clone().unwrap_or_default(), format!("{name} ")));
            }
        }
        return Some(out);
    }
    for sub in current.c.iter().flatten().filter(|s| s.h != Some(1)) {
        if let Some(name) = sub.n.iter().find(|n| n.starts_with(word)).or_else(|| sub.n.iter().find(|n| matches(n, word))) {
            out.push(Item::new(Kind::Subcommand, name.clone(), sub.d.clone().unwrap_or_default(), format!("{name} ")));
        }
    }
    // Past the first argument (git checkout's branch, given), an empty word gets nothing unless asked with Tab:
    // what follows is optional, and the menu shouldn't push it.
    if word.is_empty() && position > 0 && !force {
        return Some(out);
    }
    // The argument this word fills; once they're all given, nothing more (unless the last takes any number).
    if let Some(a) = current.a.as_ref().filter(|a| !a.is_empty()) {
        if position < a.len() {
            out.extend(values(&a[position], word, cwd, command, quoted));
        } else if a[a.len() - 1].v == Some(1) {
            out.extend(values(&a[a.len() - 1], word, cwd, command, quoted));
        }
    }
    Some(out)
}

/// A subcommand without its own subcommands' bodies; they're walked through the parent when descended into.
fn shallow(s: &CommandSpec) -> CommandSpec {
    CommandSpec { n: s.n.clone(), d: s.d.clone(), h: s.h, l: s.l.clone(), c: s.c.as_ref().map(|c| c.iter().map(shallow).collect()), o: s.o.clone(), a: s.a.clone() }
}

/// An argument's values: its listed suggestions, then what its generators or template give.
fn values(arg: &ArgSpec, word: &str, cwd: &Path, command: &str, quoted: bool) -> Vec<Item> {
    let mut out = Vec::new();
    for s in arg.s.iter().flatten().filter(|s| s.h != Some(1)) {
        if let Some(name) = s.n.iter().find(|n| matches(n, word)) {
            let insert = format!("{} ", if quoted { name.clone() } else { escape(name) });
            out.push(Item::new(Kind::Value, name.clone(), s.d.clone().or_else(|| arg.d.clone()).unwrap_or_default(), insert));
        }
    }
    let (mut files, mut folders) = (false, false);
    let mut note = |t: &str| match t {
        "filepaths" => files = true,
        "folders" => folders = true,
        _ => {}
    };
    for t in arg.t.iter().flatten() {
        note(t);
    }
    for g in arg.g.iter().flatten() {
        for t in g.t.iter().flatten() {
            note(t);
        }
        if let Some(script) = &g.s {
            out.extend(generators::run(script, word, cwd));
        }
    }
    // npm/pnpm/yarn/bun run: the package's scripts (Fig lists them with code).
    if ["npm", "pnpm", "yarn", "bun"].contains(&command) && arg.n.as_deref().unwrap_or("").to_lowercase().contains("script") {
        out.extend(generators::package_scripts(cwd, word));
    }
    if files || folders {
        out.extend(paths(word, cwd, folders && !files, quoted));
    }
    out
}

/// Lists that Fig's specs produce by running a command, recognized from the command and listed natively: git's
/// branches, tags, remotes and changed files, a package's scripts, make's targets. Results are kept a few seconds,
/// so typing doesn't run git on every key.
pub mod generators {
    use super::*;

    type Cache = Mutex<HashMap<String, (Instant, Vec<String>)>>;

    fn cache() -> &'static Cache {
        static CACHE: OnceLock<Cache> = OnceLock::new();
        CACHE.get_or_init(Mutex::default)
    }

    pub fn run(script: &str, word: &str, cwd: &Path) -> Vec<Item> {
        let s = script;
        if !s.starts_with("git ") {
            return Vec::new();
        }
        let here = cwd.to_string_lossy();
        if s.contains(" branch") {
            let remote = s.contains(" -a") || s.contains(" -r") || s.contains("--all") || s.contains("--remotes");
            // Full ref names, so a remote's HEAD (whose short name is just the remote's) can be left out.
            let names = cached(&format!("branches:{remote}:{here}"), || {
                let mut args = vec!["for-each-ref", "--format=%(refname)", "--sort=-committerdate", "refs/heads"];
                if remote {
                    args.push("refs/remotes");
                }
                git(&args, cwd)
                    .into_iter()
                    .filter(|r| !r.ends_with("/HEAD"))
                    .map(|r| r.strip_prefix("refs/heads/").or_else(|| r.strip_prefix("refs/remotes/")).map(str::to_string).unwrap_or(r))
                    .collect()
            });
            return names
                .into_iter()
                .filter(|n| matches(n, word))
                .map(|n| {
                    let detail = if n.contains('/') && remote { "Remote branch" } else { "Branch" };
                    Item::new(Kind::Branch, n.clone(), detail, format!("{n} "))
                })
                .collect();
        }
        if s.contains(" tag") {
            return cached(&format!("tags:{here}"), || git(&["tag", "--list", "--sort=-creatordate"], cwd))
                .into_iter()
                .filter(|n| matches(n, word))
                .map(|n| Item::new(Kind::Branch, n.clone(), "Tag", format!("{n} ")))
                .collect();
        }
        if s.contains(" remote") {
            return cached(&format!("remotes:{here}"), || git(&["remote"], cwd))
                .into_iter()
                .filter(|n| matches(n, word))
                .map(|n| Item::new(Kind::Branch, n.clone(), "Remote", format!("{n} ")))
                .collect();
        }
        if s.contains(" status") || s.contains(" diff") {
            return cached(&format!("changed:{here}"), || {
                git(&["status", "--porcelain", "--untracked-files=all"], cwd).into_iter().map(|l| l.chars().skip(3).collect()).collect()
            })
            .into_iter()
            .filter(|n| n.starts_with(word))
            .map(|n| Item::new(Kind::File, n.clone(), "Changed file", format!("{} ", escape(&n))))
            .collect();
        }
        Vec::new()
    }

    pub fn package_scripts(cwd: &Path, word: &str) -> Vec<Item> {
        let Some(json) = std::fs::read(cwd.join("package.json")).ok().and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok()) else { return Vec::new() };
        let Some(scripts) = json.get("scripts").and_then(|s| s.as_object()) else { return Vec::new() };
        let mut names: Vec<&String> = scripts.keys().collect();
        names.sort();
        names
            .into_iter()
            .filter(|n| matches(n, word))
            .map(|n| Item::new(Kind::Value, n.clone(), scripts[n].as_str().unwrap_or(""), format!("{n} ")))
            .collect()
    }

    pub fn make_targets(cwd: &Path, word: &str) -> Vec<Item> {
        let Ok(text) = std::fs::read_to_string(cwd.join("Makefile")) else { return Vec::new() };
        let mut seen = HashSet::new();
        text.lines()
            .filter_map(|line| {
                let colon = line.find(':')?;
                if line.starts_with('\t') || line.starts_with('.') || line.contains('=') {
                    return None;
                }
                let name = line[..colon].trim();
                (!name.is_empty() && !name.contains(' ') && !name.contains('$')).then(|| name.to_string())
            })
            .filter(|n| matches(n, word) && seen.insert(n.clone()))
            .map(|n| Item::new(Kind::Value, n.clone(), "Make target", format!("{n} ")))
            .collect()
    }

    fn cached(key: &str, make: impl FnOnce() -> Vec<String>) -> Vec<String> {
        {
            let c = cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, v)) = c.get(key) {
                if at.elapsed() < Duration::from_secs(5) {
                    return v.clone();
                }
            }
        }
        let v = make();
        cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), (Instant::now(), v.clone()));
        v
    }

    /// Runs git quickly and quietly: no prompts, no optional locks, a second at most.
    fn git(args: &[&str], cwd: &Path) -> Vec<String> {
        use std::process::{Command, Stdio};
        // A program without a console (the app on Windows) must say so, or every git run flashes a window up.
        let mut git = Command::new("git");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            git.creation_flags(0x0800_0000);
        }
        let Ok(mut child) = git
            .arg("--no-optional-locks")
            .args(args)
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Vec::new();
        };
        // Read while it runs (a long list would fill the pipe and stall it), giving up after a second.
        let Some(mut stdout) = child.stdout.take() else { return Vec::new() };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stdout.read_to_end(&mut data);
            let _ = tx.send(data);
        });
        let data = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(data) => data,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        };
        let _ = child.wait();
        String::from_utf8_lossy(&data).lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_gits_spec() {
        assert!(has("git"));
        let dir = std::env::temp_dir();
        let subs = items("git", &[], "che", &dir, false, false).unwrap();
        assert!(subs.iter().any(|i| i.name == "checkout" && i.kind == Kind::Subcommand), "{:?}", subs.iter().map(|i| &i.name).collect::<Vec<_>>());
        let opts = items("git", &["commit".into()], "--am", &dir, false, false).unwrap();
        assert!(opts.iter().any(|i| i.name == "--amend" && i.kind == Kind::Option));
        assert!(items("no-such-command-xyz", &[], "", &dir, false, false).is_none());
    }
}
