//! What a terminal has been up to while you weren't looking at it, from the shell integration's marks and the
//! output itself: the command running (and since when), one that finished or failed and how long it took, a program
//! that stopped for an answer, the bell, and output you haven't seen. The Mac app's `TerminalSession` keeps the same
//! state; `Activity` is that logic with the clock and "is it on screen" passed in, so it's the same on every app and
//! can be tested without a terminal.

use std::time::Instant;

/// A command that ended while the terminal wasn't being looked at (and ran long enough to be worth a word).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub command: String,
    pub code: i32,
    pub seconds: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub running: bool,
    /// The command line of the command running, or of the last one.
    pub command: String,
    pub unread: bool,
    pub waiting: bool,
    pub bell: bool,
    pub finished: Option<Finished>,
    /// The ports its processes listen on (a dev server).
    pub ports: Vec<u16>,
}

/// The one thing worth showing about a terminal, least to most pressing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    Unread,
    Bell,
    Done,
    Failed,
    Waiting,
}

impl Attention {
    /// The most pressing thing in one terminal's status.
    pub fn of_one(s: &Status) -> Option<Attention> {
        if s.waiting {
            return Some(Attention::Waiting);
        }
        if let Some(f) = &s.finished {
            return Some(if f.code == 0 { Attention::Done } else { Attention::Failed });
        }
        if s.bell {
            return Some(Attention::Bell);
        }
        s.unread.then_some(Attention::Unread)
    }

    /// The single most important thing to show for a set of terminals (a project's).
    pub fn of(statuses: &[Status]) -> Option<Attention> {
        statuses.iter().filter_map(Attention::of_one).max()
    }

    /// Its name, for a style class or a log.
    pub fn name(self) -> &'static str {
        match self {
            Attention::Unread => "unread",
            Attention::Bell => "bell",
            Attention::Done => "done",
            Attention::Failed => "failed",
            Attention::Waiting => "waiting",
        }
    }

    /// The full sentence, for a tooltip: "“npm test” failed (exit 1) after 2m 3s".
    pub fn text(self, s: Option<&Status>) -> String {
        let cmd = s.and_then(|s| s.finished.as_ref().map(|f| f.command.as_str()).or(Some(s.command.as_str()))).unwrap_or("");
        let what = if cmd.is_empty() { "Terminal".to_string() } else { format!("“{}”", shorten(cmd)) };
        let took = duration(s.and_then(|s| s.finished.as_ref()).map_or(0, |f| f.seconds));
        match self {
            Attention::Waiting => format!("{what} is waiting for input"),
            Attention::Failed => format!("{what} failed (exit {}) after {took}", s.and_then(|s| s.finished.as_ref()).map_or(0, |f| f.code)),
            Attention::Done => format!("{what} finished after {took}"),
            Attention::Bell => format!("{what} needs your attention"),
            Attention::Unread => "New terminal output".into(),
        }
    }
}

/// The rail's short line for what needs you: "claude needs your input", "npm finished · 2m". Empty for unread
/// output alone: an agent prints all the time, and only what needs you gets words.
pub fn rail_text(attention: Attention, s: Option<&Status>) -> String {
    let cmd = s.and_then(|s| s.finished.as_ref().map(|f| f.command.as_str()).or(Some(s.command.as_str()))).unwrap_or("");
    let name = program_name(cmd).unwrap_or_else(|| "Terminal".into());
    let took = s.and_then(|s| s.finished.as_ref()).map(|f| duration(f.seconds)).unwrap_or_default();
    match attention {
        Attention::Waiting => format!("{name} needs your input"),
        Attention::Failed => format!("{name} failed · {took}"),
        Attention::Done => format!("{name} finished · {took}"),
        Attention::Bell => format!("{name} needs your attention"),
        Attention::Unread => String::new(),
    }
}

/// A command's program, "claude" for `claude --model opus`, skipping environment assignments and wrappers.
pub fn program_name(command: &str) -> Option<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let program = words.iter().find(|w| !w.contains('=') && !["sudo", "env", "npx", "bunx", "time", "nohup"].contains(w)).or(words.first())?;
    Some(program.rsplit('/').next().unwrap_or(program).to_string())
}

/// What's running in a project's terminals, by its program's name ("claude", "npm +1"), for the rail's line.
pub fn running_name(statuses: &[Status]) -> Option<String> {
    let names: Vec<String> = statuses.iter().filter(|s| s.running && !s.command.is_empty()).filter_map(|s| program_name(&s.command)).collect();
    let first = names.first()?;
    Some(if names.len() > 1 { format!("{first} +{}", names.len() - 1) } else { first.clone() })
}

pub fn shorten(cmd: &str) -> String {
    if cmd.chars().count() > 60 { cmd.chars().take(57).collect::<String>() + "…" } else { cmd.to_string() }
}

/// "42s", "2m 3s", "1h 5m".
pub fn duration(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let m = seconds / 60;
    if m < 60 { format!("{m}m {}s", seconds % 60) } else { format!("{}h {}m", m / 60, m % 60) }
}

/// Prompts that usually mean "your turn": y/n questions, passwords, "press enter", and the numbered choices agents
/// like Claude Code show for approval. Checked against the last lines on screen once output has gone quiet.
pub fn looks_like_a_question(tail: &str) -> bool {
    let lower = tail.to_lowercase();
    let last = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim_end();
    if ["[y/n]", "(y/n)", "(yes/no)", "yes/no"].iter().any(|p| lower.contains(p)) {
        return true;
    }
    if lower.lines().any(|l| l.contains("password") && l.trim_end().ends_with(':')) {
        return true;
    }
    if ["press enter", "press return", "press any key", "do you want to"].iter().any(|p| lower.contains(p)) {
        return true;
    }
    // A numbered choice with a pointer in front: "❯ 1. Yes".
    if tail.lines().any(|l| {
        let t = l.trim_start();
        t.strip_prefix(['❯', '›', '>']).is_some_and(|rest| {
            let rest = rest.trim_start();
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            digits > 0 && rest[digits..].starts_with(". ")
        })
    }) {
        return true;
    }
    last.ends_with('?')
}

/// What the app should tell the user about (a system notification), when the terminal isn't being looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Waiting,
    Bell,
    Finished(Finished),
}

impl Notice {
    /// The notification's body, with the command named: "“npm test” finished after 2m 3s".
    pub fn text(&self, command: &str) -> String {
        let label = if command.is_empty() { "The terminal".to_string() } else { format!("“{}”", shorten(command)) };
        match self {
            Notice::Waiting => format!("{label} is waiting for input"),
            Notice::Bell => format!("{label} needs your attention"),
            Notice::Finished(f) => {
                let how = if f.code == 0 { "finished".to_string() } else { format!("failed (exit {})", f.code) };
                format!("{label} {how} after {}", duration(f.seconds))
            }
        }
    }
}

/// The state machine behind a terminal's status. `seen` means on screen in the active project while the window is
/// focused; what happens unseen is kept until the terminal is looked at.
#[derive(Debug, Default)]
pub struct Activity {
    pub status: Status,
    started_at: Option<Instant>,
    notified_waiting: bool,
}

impl Activity {
    /// Output arrived. Returns whether the app should check for a question once the output goes quiet (a command
    /// is running).
    pub fn output(&mut self, seen: bool) -> bool {
        if !seen && !self.status.unread {
            self.status.unread = true;
        }
        // Output resumed, so whatever it was asking has been answered.
        self.status.waiting = false;
        self.started_at.is_some()
    }

    /// The user typed.
    pub fn input(&mut self) {
        self.notified_waiting = false;
        self.status.waiting = false;
    }

    /// The bell rang: noted (and worth a notice) only when unseen.
    pub fn bell(&mut self, seen: bool) -> Option<Notice> {
        if seen {
            return None;
        }
        self.status.bell = true;
        Some(Notice::Bell)
    }

    /// The shell reported the command line about to run (OSC 633;E).
    pub fn ran(&mut self, command: &str) {
        self.status.command = command.to_string();
    }

    /// A command started (OSC 133;C).
    pub fn started(&mut self, now: Instant) {
        self.started_at = Some(now);
        self.notified_waiting = false;
        self.status.running = true;
        self.status.finished = None;
        self.status.waiting = false;
    }

    /// The command ended (OSC 133;D). A command that ran at least `long_seconds` and ended unseen is remembered as
    /// finished or failed, with a notice.
    pub fn finished(&mut self, code: i32, now: Instant, seen: bool, long_seconds: f64) -> Option<Notice> {
        let elapsed = self.started_at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.started_at = None;
        self.status.running = false;
        self.status.waiting = false;
        if elapsed < long_seconds || seen {
            return None;
        }
        let f = Finished { command: self.status.command.clone(), code, seconds: elapsed.round() as u64 };
        self.status.finished = Some(f.clone());
        Some(Notice::Finished(f))
    }

    /// Output has been quiet for a moment while a command runs: `tail` is the last lines on screen. Marks the
    /// terminal as waiting when they read like a question, with a notice the first time.
    pub fn quiet(&mut self, tail: &str, seen: bool) -> Option<Notice> {
        if self.started_at.is_none() || seen || !looks_like_a_question(tail) {
            return None;
        }
        self.status.waiting = true;
        if self.notified_waiting {
            return None;
        }
        self.notified_waiting = true;
        Some(Notice::Waiting)
    }

    /// The terminal is being looked at: what it had to say has been seen.
    pub fn clear_attention(&mut self) {
        self.status.unread = false;
        self.status.bell = false;
        self.status.waiting = false;
        self.status.finished = None;
    }

    pub fn is_running(&self) -> bool {
        self.started_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_long_command_that_ends_unseen_is_remembered_with_a_notice() {
        let mut a = Activity::default();
        let t0 = Instant::now();
        a.ran("npm test");
        a.started(t0);
        assert!(a.status.running && a.is_running());
        assert_eq!(a.finished(0, t0 + Duration::from_secs(125), false, 10.0), Some(Notice::Finished(Finished { command: "npm test".into(), code: 0, seconds: 125 })));
        assert!(!a.status.running);
        assert_eq!(Attention::of_one(&a.status), Some(Attention::Done));
        assert_eq!(Attention::Done.text(Some(&a.status)), "“npm test” finished after 2m 5s");
        assert_eq!(rail_text(Attention::Done, Some(&a.status)), "npm finished · 2m 5s");

        let mut b = Activity::default();
        b.ran("cargo build");
        b.started(t0);
        let notice = b.finished(101, t0 + Duration::from_secs(30), false, 10.0).unwrap();
        assert_eq!(notice.text("cargo build"), "“cargo build” failed (exit 101) after 30s");
        assert_eq!(Attention::of_one(&b.status), Some(Attention::Failed));
        assert_eq!(rail_text(Attention::Failed, Some(&b.status)), "cargo failed · 30s");
    }

    #[test]
    fn short_or_seen_commands_pass_quietly() {
        let t0 = Instant::now();
        let mut a = Activity::default();
        a.started(t0);
        assert_eq!(a.finished(0, t0 + Duration::from_secs(3), false, 10.0), None);
        assert_eq!(a.status.finished, None);
        let mut b = Activity::default();
        b.started(t0);
        assert_eq!(b.finished(1, t0 + Duration::from_secs(60), true, 10.0), None);
        assert_eq!(Attention::of_one(&b.status), None);
    }

    #[test]
    fn unread_output_and_the_bell_only_count_while_unseen() {
        let mut a = Activity::default();
        assert!(!a.output(true));
        assert!(!a.status.unread);
        a.output(false);
        assert!(a.status.unread);
        assert_eq!(Attention::of_one(&a.status), Some(Attention::Unread));
        assert_eq!(rail_text(Attention::Unread, Some(&a.status)), "");
        assert_eq!(a.bell(true), None);
        assert_eq!(a.bell(false), Some(Notice::Bell));
        assert_eq!(Attention::of_one(&a.status), Some(Attention::Bell));
        a.clear_attention();
        assert_eq!(a.status, Status::default());
    }

    #[test]
    fn a_question_while_a_command_runs_means_waiting_once_output_goes_quiet() {
        let mut a = Activity::default();
        // No command running: a prompt-like screen isn't anyone waiting.
        assert_eq!(a.quiet("Continue? [y/N]", false), None);
        a.ran("claude");
        a.started(Instant::now());
        assert!(a.output(false), "a quiet check is due while a command runs");
        assert_eq!(a.quiet("Do you want to proceed?\n❯ 1. Yes\n  2. No", false), Some(Notice::Waiting));
        assert!(a.status.waiting);
        assert_eq!(Attention::of_one(&a.status), Some(Attention::Waiting));
        assert_eq!(rail_text(Attention::Waiting, Some(&a.status)), "claude needs your input");
        assert_eq!(Attention::Waiting.text(Some(&a.status)), "“claude” is waiting for input");
        // Still waiting: no second notice.
        assert_eq!(a.quiet("Do you want to proceed?", false), None);
        // More output means it was answered; typing does too.
        a.output(false);
        assert!(!a.status.waiting);
        a.quiet("Password:", false);
        assert!(a.status.waiting);
        a.input();
        assert!(!a.status.waiting);
        // Seen on screen: nothing to flag.
        assert_eq!(a.quiet("Password:", true), None);
    }

    #[test]
    fn recognises_the_usual_questions() {
        for tail in ["Overwrite? (y/n)", "Proceed [Y/n]", "[sudo] password for me:", "Press ENTER to continue", "Do you want to install it?", "› 2. No, thanks", "What's the name?"] {
            assert!(looks_like_a_question(tail), "{tail:?}");
        }
        for tail in ["Compiling oblyn v0.1.0", "done.", "1. first\n2. second", "$ "] {
            assert!(!looks_like_a_question(tail), "{tail:?}");
        }
    }

    #[test]
    fn the_most_pressing_terminal_speaks_for_the_project() {
        let unread = Status { unread: true, ..Default::default() };
        let waiting = Status { waiting: true, command: "claude".into(), ..Default::default() };
        let done = Status { finished: Some(Finished { command: "npm run build".into(), code: 0, seconds: 61 }), ..Default::default() };
        assert_eq!(Attention::of(&[unread.clone(), done.clone()]), Some(Attention::Done));
        assert_eq!(Attention::of(&[unread.clone(), done, waiting]), Some(Attention::Waiting));
        assert_eq!(Attention::of(&[]), None);
        assert_eq!(Attention::of(&[Status::default()]), None);
        assert_eq!(Attention::Waiting.name(), "waiting");
    }

    #[test]
    fn names_the_program_running() {
        assert_eq!(program_name("claude --model opus").as_deref(), Some("claude"));
        assert_eq!(program_name("FOO=1 sudo /usr/bin/npm run dev").as_deref(), Some("npm"));
        assert_eq!(program_name("npx vitest").as_deref(), Some("vitest"));
        assert_eq!(program_name(""), None);
        let running = |cmd: &str| Status { running: true, command: cmd.into(), ..Default::default() };
        assert_eq!(running_name(&[running("claude"), running("pnpm dev"), Status::default()]).as_deref(), Some("claude +1"));
        assert_eq!(running_name(&[running("pnpm dev")]).as_deref(), Some("pnpm"));
        assert_eq!(running_name(&[Status::default()]), None);
    }

    #[test]
    fn durations_and_long_commands_read_well() {
        assert_eq!(duration(5), "5s");
        assert_eq!(duration(125), "2m 5s");
        assert_eq!(duration(3900), "1h 5m");
        let long: String = std::iter::repeat_n('x', 70).collect();
        assert_eq!(shorten(&long).chars().count(), 58);
        assert_eq!(shorten("ls"), "ls");
    }
}
