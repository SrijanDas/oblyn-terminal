# Oblyn Terminal

**Your terminal, the same on every machine.**

## Why it exists

A terminal should have the features you need and look good the moment it's installed. You shouldn't have to dig
through config files on every machine to get there.

On a new machine, the terminal is whatever the OS ships with. There's no autocomplete, no suggestions from your
history, an unfamiliar colour scheme and a bare prompt. Getting back to normal means installing a shell plugin, a
prompt, a theme and a font, then going through each one's config. On the next machine you do it all again.

Oblyn Terminal ends that. Install one package, and the features and the look are already there. Nothing needs
configuring to get a good terminal. Settings exist only for changing what you don't like.

Oblyn's editor already had a terminal that worked like this. Oblyn Terminal makes it an app of its own.

## Who it's for

Developers who move between machines (a new laptop, a work PC, a friend's computer, a fresh install) and want their
terminal to feel the same on each one, including machines that are old or slow.

## Product decisions

When a feature request conflicts with one of these, the decision wins unless it's changed here first.

### 1. Everything works out of the box

The features people install separately elsewhere come built in, and none of them need setting up:

- **Completions:** press Tab to get a menu of commands, subcommands, options, files and git branches. Fig's specs
  for about 1,500 commands ship inside the binary.
- **Suggestions:** the rest of a matching command from your history appears in grey after the cursor.
- **Prompt:** `➜ folder [branch]`, drawn by the app's own shell integration, with nothing to install.
- **Look:** a good colour scheme and a bundled font (JetBrains Mono), so it looks right on a bare machine.

Your own `.bashrc`, `.zshrc` or PowerShell profile still loads. You add to your setup rather than replace it, and
`terminal.prompt: "shell"` gives you your own prompt back.

### 2. Fast and light on low-end PCs, without compromise

This is the one non-negotiable. It has to feel instant on a dual-core machine with 4 GB of RAM and integrated
graphics, not just on a new one.

- Startup, typing and scrolling stay fast on slow machines. Measure on modest hardware, not just a development
  workstation.
- Nothing runs while you're idle: no polling and no animations.
- It's native code (Rust and GTK 4). There's no bundled browser and no JavaScript runtime.
- New dependencies need a reason. Prefer a little of our own code over a large crate.

Measured on 2026-11-26: the first frame appears 170 ms after launch, and idle CPU is 0%. The memory target is still
being worked out; see the design doc.

### 3. Every setting lives in settings.json

Every option is a key in one file: `~/.config/oblyn-terminal/settings.json` on Linux and
`%APPDATA%\oblyn-terminal\settings.json` on Windows. You can keep it in your dotfiles and carry it between
machines.

- Changes apply as soon as you save the file.
- Key names follow Oblyn's, and VS Code's where VS Code has the same option.
- Unknown keys are ignored, and so are values of the wrong type. If the file has a syntax error, the last good
  settings stay in effect.
- There's no Settings window in v1. Ctrl+, opens the file.

### 4. A terminal, not an editor

Oblyn Terminal does terminal work: tabs, splits, find, links, copy and paste, and zoom. It leaves out the editor,
projects, git panels, extensions, dev-server detection and notifications. Those belong in Oblyn.

### 5. Linux and Windows first, then macOS

Linux and Windows share one codebase: Rust crates under a GTK 4 window. macOS comes later; Oblyn's Mac terminal is
written in Swift, so it's a separate piece of work.

## What it is not (v1)

- An editor or an IDE.
- Self-updating. On Linux you install a newer package over the old one.
- Customizable keybindings. The keys are fixed and listed in the README.
- A light theme. v1 ships Oblyn's two dark themes.

## Open questions

- **Licence:** most of the code copied from Oblyn was written by Haseeb, and Oblyn says "All rights reserved". This
  needs agreement before builds are published.
- **Memory budget:** a GTK 4 app can't fit in 60 MB of resident memory on a typical machine. Either restate the
  target or switch the drawing layer and measure again. The details are in
  `docs/superpowers/specs/2026-11-26-oblyn-terminal-design.md`.
