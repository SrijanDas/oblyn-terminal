//! Shell integration in the style of VS Code's, the same files as the Mac app: startup files that load the user's
//! real ones and then add hooks that mark command boundaries with OSC 133 (plus OSC 633;E with the command line and
//! OSC 7 with the directory), and tell Oblyn what the shell knows for completions (OSC 6973;D). zsh also reports the
//! command line as it's typed (OSC 6973;B); bash and PowerShell have no hook for that, so the terminal reads the
//! line off its screen, between the end of the prompt (133;B) and the cursor.
//!
//! PowerShell (Windows PowerShell and PowerShell 7, on Windows) gets the same hooks as a command on its command
//! line, encoded so no execution policy can refuse it: its `prompt` function marks the boundaries, and
//! PSReadLine's Enter marks the command starting. PSReadLine's own grey predictions are turned off in Oblyn's
//! terminals, which show their own.
//!
//! With OBLYN_PROMPT set in the environment the hooks also draw Oblyn's prompt in place of the shell's, after the
//! user's files have run, in oh-my-zsh's robbyrussell style, all bold: an arrow (OBLYN_PROMPT_ARROW, `->` when
//! unset) in green, or red after a failed command, the folder's name in cyan (~ for home), then in a repository
//! `git:(branch)` in blue with the branch red, and a yellow ✗ when the tree has staged, unstaged or untracked
//! changes. The branch is read from .git/HEAD with builtins; only inside a repository does a prompt run
//! `git status` to see whether it's clean.

use std::path::PathBuf;

/// Each file restores the user's ZDOTDIR before sourcing their file, then points zsh back at ours so it keeps
/// reading our next startup file.
const ZSHENV: &str = r#"ZDOTDIR="${OBLYN_USER_ZDOTDIR:-$HOME}"
[[ -f "$ZDOTDIR/.zshenv" ]] && builtin source "$ZDOTDIR/.zshenv"
OBLYN_USER_ZDOTDIR="$ZDOTDIR"
ZDOTDIR="${OBLYN_ZDOTDIR}"
"#;

const ZPROFILE: &str = r#"ZDOTDIR="$OBLYN_USER_ZDOTDIR"
[[ -f "$ZDOTDIR/.zprofile" ]] && builtin source "$ZDOTDIR/.zprofile"
OBLYN_USER_ZDOTDIR="$ZDOTDIR"
ZDOTDIR="${OBLYN_ZDOTDIR}"
"#;

/// After this file ZDOTDIR stays the user's, so `.zlogin` and history behave as in a normal shell. macOS's /etc/zshrc
/// derives HISTFILE from ZDOTDIR before this runs, so it's pointed back first.
const ZSHRC: &str = r#"ZDOTDIR="$OBLYN_USER_ZDOTDIR"
[[ "$HISTFILE" == "$OBLYN_ZDOTDIR/.zsh_history" ]] && HISTFILE="$ZDOTDIR/.zsh_history"
unset OBLYN_USER_ZDOTDIR OBLYN_ZDOTDIR
[[ -f "$ZDOTDIR/.zshrc" ]] && builtin source "$ZDOTDIR/.zshrc"

if [[ -z "$__oblyn_hooks" ]]; then
  __oblyn_hooks=1
  __oblyn_running=
  __oblyn_precmd() {
    local code=$?
    if [[ -n "$__oblyn_running" ]]; then
      builtin printf '\e]133;D;%s\a' "$code"
      __oblyn_running=
    fi
    builtin printf '\e]7;file://%s%s\a' "${HOST}" "${PWD}"
    builtin printf '\e]133;A\a'
    if [[ -n "$OBLYN_PROMPT" ]]; then
      __oblyn_find_branch
      local c=green b=${__oblyn_branch//\%/%%} tail=
      (( code )) && c=red
      if [[ -n "$b" ]]; then
        tail="%F{blue}git:(%F{red}$b%F{blue})"
        __oblyn_find_dirty && tail+=" %F{yellow}✗"
        tail+=" "
      fi
      PROMPT="%B%F{$c}${OBLYN_PROMPT_ARROW:-->}  %F{cyan}%1~ $tail%f%b"
    fi
  }
  # The branch from .git/HEAD (through a worktree's .git file), with builtins only: nothing runs at each prompt.
  __oblyn_find_branch() {
    __oblyn_branch=
    local d=$PWD g h
    while :; do
      g="$d/.git"
      if [[ -f "$g" ]]; then
        h=; read -r h < "$g"
        g=${h#gitdir: }
        [[ "$g" != /* ]] && g="$d/$g"
      fi
      if [[ -f "$g/HEAD" ]]; then
        h=; read -r h < "$g/HEAD"
        if [[ "$h" == ref:\ refs/heads/* ]]; then __oblyn_branch=${h#ref: refs/heads/}; else __oblyn_branch=${h[1,7]}; fi
        return
      fi
      [[ -z "$d" ]] && return
      d=${d%/*}
    done
  }
  # Whether the working tree has changes (staged, unstaged or untracked files): the one git process a prompt
  # starts, and only inside a repository. GIT_OPTIONAL_LOCKS=0 keeps it from touching the index while a command
  # holds it.
  __oblyn_find_dirty() {
    local s
    s=$(GIT_OPTIONAL_LOCKS=0 command git status --porcelain 2>/dev/null) || return 1
    [[ -n "$s" ]]
  }
  __oblyn_preexec() {
    __oblyn_running=1
    builtin printf '\e]633;E;%s\a' "${1//[[:cntrl:]]/ }"
    builtin printf '\e]133;C\a'
  }
  autoload -Uz add-zsh-hook
  add-zsh-hook precmd __oblyn_precmd
  add-zsh-hook preexec __oblyn_preexec

  # For completions: the command line as it's typed (OSC 6973;B;cursor;text, sent on every redraw and when a
  # prompt starts), the end of editing (E), and, at a prompt when they've changed, files with the aliases and
  # function names plus the history file and PATH (D). Only builtins run here, so typing never starts a process.
  if zmodload zsh/zle 2>/dev/null; then
    __oblyn_edit() {
      local b=${BUFFER//$'\e'/ }
      b=${b//$'\a'/ }
      b=${b//$'\n'/ }
      builtin printf '\e]6973;B;%s;%s\a' "$CURSOR" "$b"
    }
    __oblyn_edit_end() { builtin printf '\e]6973;E\a' }
    autoload -Uz add-zle-hook-widget
    add-zle-hook-widget line-init __oblyn_edit
    add-zle-hook-widget line-pre-redraw __oblyn_edit
    add-zle-hook-widget line-finish __oblyn_edit_end
    __oblyn_dumped=
    __oblyn_dump() {
      local n="$#aliases:$#functions:$PATH"
      [[ "$n" == "$__oblyn_dumped" ]] && return
      __oblyn_dumped=$n
      local f="${TMPDIR:-/tmp}/oblyn-shell-$$"
      print -rN -- "${(@kv)aliases}" >| "$f.aliases"
      print -rN -- ${(k)functions} >| "$f.functions"
      builtin printf '\e]6973;D;%s;%s;%s\a' "$f" "${HISTFILE:-$HOME/.zsh_history}" "$PATH"
    }
    add-zsh-hook precmd __oblyn_dump
  fi
fi
"#;

/// bash, started with `--rcfile` pointing here: the user's .bashrc (bash reads /etc/bash.bashrc itself first, where
/// it has one), then the hooks. PROMPT_COMMAND marks the end of a command and the start of a prompt; the end of
/// the prompt is marked by PS1 itself, so the terminal knows where the command line starts; the DEBUG trap marks the
/// command starting, with its line from history.
const BASHRC: &str = r#"[[ -f "$HOME/.bashrc" ]] && builtin source "$HOME/.bashrc"

if [[ -z "$__oblyn_hooks" ]]; then
  __oblyn_hooks=1
  __oblyn_running=
  __oblyn_at_prompt=
  __oblyn_dumped=
  __oblyn_dump() {
    local n="${#BASH_ALIASES[@]}:$PATH"
    [[ "$n" == "$__oblyn_dumped" ]] && return
    __oblyn_dumped=$n
    local f="${TMPDIR:-/tmp}/oblyn-shell-$$" k
    { for k in "${!BASH_ALIASES[@]}"; do builtin printf '%s\0%s\0' "$k" "${BASH_ALIASES[$k]}"; done; } > "$f.aliases"
    builtin printf '%s\0' $(compgen -A function) > "$f.functions"
    builtin printf '\e]6973;D;%s;%s;%s\a' "$f" "${HISTFILE:-$HOME/.bash_history}" "$PATH"
  }
  __oblyn_precmd() {
    local code=$?
    if [[ -n "$__oblyn_running" ]]; then
      builtin printf '\e]133;D;%s\a' "$code"
      __oblyn_running=
    fi
    builtin printf '\e]7;file://%s%s\a' "${HOSTNAME}" "${PWD}"
    builtin printf '\e]133;A\a'
    if [[ -n "$OBLYN_PROMPT" ]]; then
      __oblyn_find_branch
      # The branch goes in by name, so a $ in it isn't expanded again when the prompt is shown.
      local tail=
      if [[ -n "$__oblyn_branch" ]]; then
        tail='\[\e[34m\]git:(\[\e[31m\]${__oblyn_branch}\[\e[34m\])'
        __oblyn_find_dirty && tail+=' \[\e[33m\]✗'
        tail+=' '
      fi
      PS1="\[\e[1;$((code == 0 ? 32 : 31))m\]${OBLYN_PROMPT_ARROW:-->}  \[\e[36m\]\W $tail\[\e[0m\]"
    fi
    # The prompt's end, marked at the end of PS1 (checked each time: some prompts rewrite PS1 before every prompt).
    [[ "$PS1" != *'\[\e]133;B\a\]' ]] && PS1="$PS1"'\[\e]133;B\a\]'
    __oblyn_dump
    __oblyn_at_prompt=1
  }
  # The branch from .git/HEAD (through a worktree's .git file), with builtins only: nothing runs at each prompt.
  __oblyn_find_branch() {
    __oblyn_branch=
    local d=$PWD g h
    while :; do
      g="$d/.git"
      if [[ -f "$g" ]]; then
        h=; read -r h < "$g"
        g=${h#gitdir: }
        [[ "$g" != /* ]] && g="$d/$g"
      fi
      if [[ -f "$g/HEAD" ]]; then
        h=; read -r h < "$g/HEAD"
        if [[ "$h" == ref:\ refs/heads/* ]]; then __oblyn_branch=${h#ref: refs/heads/}; else __oblyn_branch=${h:0:7}; fi
        return
      fi
      [[ -z "$d" ]] && return
      d=${d%/*}
    done
  }
  # Whether the working tree has changes (staged, unstaged or untracked files): the one git process a prompt
  # starts, and only inside a repository. GIT_OPTIONAL_LOCKS=0 keeps it from touching the index while a command
  # holds it.
  __oblyn_find_dirty() {
    local s
    s=$(GIT_OPTIONAL_LOCKS=0 command git status --porcelain 2>/dev/null) || return 1
    [[ -n "$s" ]]
  }
  __oblyn_preexec() {
    # The trap runs before every command; only the first after a prompt is the one typed (completion and the
    # prompt's own commands aren't).
    [[ -n "$COMP_LINE" || -z "$__oblyn_at_prompt" || "$BASH_COMMAND" == __oblyn_* ]] && return
    __oblyn_at_prompt=
    __oblyn_running=1
    local cmd
    cmd=$(HISTTIMEFORMAT= builtin history 1)
    cmd="${cmd#"${cmd%%[![:space:]]*}"}"
    cmd="${cmd#*[[:space:]]}"
    cmd="${cmd#"${cmd%%[![:space:]]*}"}"
    [[ -z "$cmd" ]] && cmd="$BASH_COMMAND"
    builtin printf '\e]633;E;%s\a' "${cmd//[[:cntrl:]]/ }"
    builtin printf '\e]133;C\a'
  }
  if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    PROMPT_COMMAND+=(__oblyn_precmd)
  else
    PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND; }__oblyn_precmd"
  fi
  # Kept ahead of a DEBUG trap the user's files set (bash-preexec's, say).
  eval "set -- $(trap -p DEBUG)"
  trap "__oblyn_preexec${3:+; $3}" DEBUG
fi
"#;

/// PowerShell: run with `-NoExit -EncodedCommand` (the user's profile loads as usual, first). Every name is
/// `global:`, as the command's own scope goes away. The prompt function takes `$?` first, before anything here
/// changes it; a non-zero native exit code is reported as such, anything else that failed as 1. The folder goes
/// out as a file URL with forward slashes (`file://PC/C:/Users/me`), which the terminal turns back into a Windows
/// path.
const POWERSHELL: &str = r#"if (-not $global:__oblyn_hooks) {
  $global:__oblyn_hooks = $true
  $global:__oblyn_running = $false
  $global:__oblyn_dumped = ''
  $global:__oblyn_user_prompt = $function:prompt
  $global:__oblyn_psreadline = [bool](Get-Command Set-PSReadLineKeyHandler -ErrorAction SilentlyContinue)
  # The branch from .git/HEAD (through a worktree's .git file), reading files only: nothing runs at each prompt.
  function global:__oblyn_branch {
    $d = $PWD.ProviderPath
    while ($d) {
      $g = Join-Path $d '.git'
      if (Test-Path -LiteralPath $g -PathType Leaf) {
        $h = (Get-Content -LiteralPath $g -First 1) -replace '^gitdir: ', ''
        if (-not [IO.Path]::IsPathRooted($h)) { $h = Join-Path $d $h }
        $g = $h
      }
      $head = Join-Path $g 'HEAD'
      if (Test-Path -LiteralPath $head -PathType Leaf) {
        $h = Get-Content -LiteralPath $head -First 1
        if ($h -like 'ref: refs/heads/*') { return $h.Substring(16) }
        if ($h.Length -ge 7) { return $h.Substring(0, 7) }
        return $h
      }
      $parent = Split-Path -Parent $d
      if (-not $parent -or $parent -eq $d) { return '' }
      $d = $parent
    }
    ''
  }
  # Whether the working tree has changes (staged, unstaged or untracked files): the one git process a prompt
  # starts, and only inside a repository. False when the tree is clean or git isn't there.
  function global:__oblyn_dirty {
    $env:GIT_OPTIONAL_LOCKS = '0'
    try { $s = @(& git status --porcelain 2>$null) } catch { return $false }
    if (-not $?) { return $false }
    $s.Count -gt 0
  }
  # For completions, at a prompt when they've changed: files with the aliases and function names, plus the
  # history file and PATH (OSC 6973;D).
  function global:__oblyn_dump {
    $aliases = @(Get-Alias)
    $functions = @(Get-ChildItem function:)
    $n = "$($aliases.Count):$($functions.Count):$env:PATH"
    if ($n -eq $global:__oblyn_dumped) { return }
    $global:__oblyn_dumped = $n
    $f = Join-Path ([IO.Path]::GetTempPath()) "oblyn-shell-$PID"
    $nul = [string][char]0
    [IO.File]::WriteAllText("$f.aliases", (($aliases | ForEach-Object { $_.Name + $nul + $_.Definition + $nul }) -join ''))
    [IO.File]::WriteAllText("$f.functions", (($functions | ForEach-Object { $_.Name + $nul }) -join ''))
    $history = ''
    if ($global:__oblyn_psreadline) { $history = (Get-PSReadLineOption).HistorySavePath }
    [Console]::Write("$([char]27)]6973;D;$f;$history;$env:PATH$([char]7)")
  }
  function global:prompt {
    $ok = $?
    $code = 0
    if (-not $ok) { $code = 1; if ($global:LASTEXITCODE -is [int] -and $global:LASTEXITCODE -ne 0) { $code = $global:LASTEXITCODE } }
    $e = [char]27
    $b = [char]7
    $out = ''
    if ($global:__oblyn_running) {
      $global:__oblyn_running = $false
      $out += "$e]133;D;$code$b"
    }
    $here = $PWD.ProviderPath
    $out += "$e]7;file://$env:COMPUTERNAME/$(($here -replace '%', '%25') -replace '\\', '/')$b"
    $out += "$e]133;A$b"
    if ($env:OBLYN_PROMPT) {
      $arrow = if ($env:OBLYN_PROMPT_ARROW) { $env:OBLYN_PROMPT_ARROW } else { '->' }
      $color = if ($code -eq 0) { '32' } else { '31' }
      $shown = Split-Path -Leaf $here
      if ($here -eq $HOME) { $shown = '~' } elseif (-not $shown) { $shown = $here }
      $tail = ''
      $branch = __oblyn_branch
      if ($branch) {
        $tail = "$e[34mgit:($e[31m$branch$e[34m)"
        if (__oblyn_dirty) { $tail += " $e[33m$([char]0x2717)" }
        $tail += ' '
      }
      $out += "$e[1;${color}m$arrow  $e[36m$shown $tail$e[0m"
    } else {
      $out += ((& $global:__oblyn_user_prompt) -join '')
    }
    __oblyn_dump
    $out + "$e]133;B$b"
  }
  if ($global:__oblyn_psreadline) {
    # Enter marks the command starting, with its line (OSC 633;E then 133;C), before PSReadLine accepts it.
    Set-PSReadLineKeyHandler -Chord Enter -ScriptBlock {
      $line = $null
      $cursor = $null
      [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
      if ($line -and $line.Trim()) {
        $global:__oblyn_running = $true
        $clean = $line -replace '[\x00-\x1f\x7f]', ' '
        [Console]::Write("$([char]27)]633;E;$clean$([char]7)$([char]27)]133;C$([char]7)")
      }
      [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
    }
    # Oblyn draws its own suggestion after the cursor; PSReadLine's (2.1 and later) would sit on top of it, and
    # in the way of reading the line off the screen.
    if ((Get-Command Set-PSReadLineOption).Parameters.ContainsKey('PredictionSource')) { Set-PSReadLineOption -PredictionSource None }
  }
}
"#;

/// How to start a shell with the integration: extra arguments and environment.
#[derive(Debug, Default, Clone)]
pub struct Integration {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Where the startup files are kept, written once per launch: the XDG cache folder, or on Windows the local
/// application data folder.
fn dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?
    } else {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
    };
    Some(base.join("oblyn").join("shell-integration"))
}

/// A script as PowerShell's `-EncodedCommand` takes it: UTF-16, little-endian, in base64.
fn encoded_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Writes the files for a shell (only when their content changed, after an app update) and returns the folder.
fn write(shell: &str, files: &[(&str, &str)]) -> Option<PathBuf> {
    let dir = dir()?.join(shell);
    std::fs::create_dir_all(&dir).ok()?;
    for (name, body) in files {
        let file = dir.join(name);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(body) {
            std::fs::write(&file, body).ok()?;
        }
    }
    Some(dir)
}

/// The integration for `program` (a path to the shell), if Oblyn has one for it.
pub fn for_shell(program: &str) -> Option<Integration> {
    // The file name after either separator: a Windows path is read the same wherever the tests run.
    let program = program.trim_matches('"');
    let name = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "pwsh" | "powershell" => Some(Integration {
            args: vec!["-NoLogo".into(), "-NoExit".into(), "-EncodedCommand".into(), encoded_command(POWERSHELL)],
            env: Vec::new(),
        }),
        "zsh" => {
            let dir = write("zsh", &[(".zshenv", ZSHENV), (".zprofile", ZPROFILE), (".zshrc", ZSHRC)])?;
            let user = std::env::var("ZDOTDIR").or_else(|_| std::env::var("HOME")).unwrap_or_default();
            let dir = dir.to_string_lossy().into_owned();
            Some(Integration {
                args: Vec::new(),
                env: vec![("OBLYN_USER_ZDOTDIR".into(), user), ("OBLYN_ZDOTDIR".into(), dir.clone()), ("ZDOTDIR".into(), dir)],
            })
        }
        "bash" => {
            let dir = write("bash", &[("bashrc", BASHRC)])?;
            Some(Integration { args: vec!["--rcfile".into(), dir.join("bashrc").to_string_lossy().into_owned()], env: Vec::new() })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_command_as_powershell_wants_it() {
        // `powershell -EncodedCommand` takes UTF-16LE in base64: what [Convert]::ToBase64String gives for these.
        assert_eq!(encoded_command("dir"), "ZABpAHIA");
        assert_eq!(encoded_command("Write-Host 'hi'"), "VwByAGkAdABlAC0ASABvAHMAdAAgACcAaABpACcA");
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn knows_powershell_by_any_of_its_names() {
        for program in ["pwsh.exe", "C:\\Program Files\\PowerShell\\7\\pwsh.exe", "\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\"", "powershell", "PowerShell.EXE"] {
            let i = for_shell(program).unwrap_or_else(|| panic!("{program}"));
            assert_eq!(&i.args[..3], &["-NoLogo", "-NoExit", "-EncodedCommand"]);
            assert_eq!(i.args[3], encoded_command(POWERSHELL));
        }
        assert!(for_shell("cmd.exe").is_none());
        assert!(for_shell("fish").is_none());
    }
}
