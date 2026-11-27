# Oblyn Terminal

Oblyn's terminal as an app of its own. Install it and the terminal behaves the same on every machine, with nothing
else to set up:

- **Completions**: press Tab to get a menu of commands, subcommands, options, files and git branches (Fig's specs
  for about 1,500 commands are built in). ↑ ↓ move through it, and Tab, → or Enter picks an item.
- **Suggestions**: the rest of a matching command from your history appears in grey after the cursor. → takes it.
- **Prompt**: `➜ folder [branch]`. The arrow turns red after a failed command, and the branch turns yellow when the
  tree has changes. Your own `.bashrc`/`.zshrc` still load. Set `terminal.prompt` to `"shell"` to keep your own
  prompt instead.
- **Look**: the Solarized Osaka theme (or "Oblyn"), with JetBrains Mono bundled.
- Tabs, splits, find, Ctrl+click on links and paths, and zoom.

Works with bash, zsh and PowerShell, on Linux (GTK 4.14 or newer) and Windows 10 or newer.

## Keys

| | |
|---|---|
| New tab / window | Ctrl+Shift+T / Ctrl+Shift+N |
| Split right / down | Ctrl+Shift+D / Ctrl+Shift+E |
| Close pane | Ctrl+Shift+W (or `exit`) |
| Next / previous tab | Ctrl+PageDown / Ctrl+PageUp, Alt+1…9 |
| Move between panes | Ctrl+Alt+arrows |
| Copy / paste | Ctrl+Shift+C / Ctrl+Shift+V (middle click pastes the selection) |
| Find | Ctrl+Shift+F |
| Clear | Ctrl+Shift+K |
| Zoom | Ctrl+= / Ctrl+- / Ctrl+0, or Ctrl+scroll for the font only |
| Settings file | Ctrl+, |

## Settings

Settings live in `~/.config/oblyn-terminal/settings.json` (`%APPDATA%\oblyn-terminal\settings.json` on Windows).
Changes apply as soon as you save the file, and you only need to list the keys you change:

```jsonc
{
  "workbench.colorTheme": "Solarized Osaka",   // or "Oblyn"
  "window.zoom": 100,
  "terminal.fontFamily": "JetBrains Mono",
  "terminal.fontSize": 13.5,
  "terminal.lineHeight": 1.6,                  // under 8: times the font size; otherwise pixels
  "terminal.completions": true,
  "terminal.autosuggestions": true,
  "terminal.completionAcceptKey": "Tab or →",  // "Tab", "→"
  "terminal.suggestionAcceptKey": "→",         // "→ or Tab"
  "terminal.prompt": "oblyn",                  // "shell" keeps your own
  "terminal.shell": "",                        // empty: your login shell; on Windows pwsh, else PowerShell
  "terminal.shellIntegration": true,
  "terminal.scrollback": 5000
}
```

## Building

```sh
cargo test                                   # the shared crates
cargo test -p oblyn-terminal-gtk             # the app's own tests
cargo run -p oblyn-terminal-linux            # run it (Linux: needs libgtk-4-dev)
apps/linux/scripts/package.sh                # .deb, .rpm and .tar.gz in release/linux
apps/windows/scripts/package.sh              # on Windows, from an MSYS2 UCRT64 shell: zip and installer
```

For checking the app without anyone at it, `OBLYN_TERMINAL_SCREENSHOT=out.png` saves the window and quits.
`OBLYN_TERMINAL_TYPE` types text first (end it with `\t` to press Tab), and `OBLYN_TERMINAL_ACTIONS=split-right,new-tab`
runs window actions. `OBLYN_TERMINAL_TRACE=1` prints how long startup takes.

## Layout

- `crates/oblyn-terminal`: the pty, the screen (alacritty_terminal), the shell integration and the prompt.
- `crates/oblyn-complete`: completions and history suggestions, with Fig's specs built in from `specs/`.
- `crates/oblyn-render`: draws frames with wgpu.
- `crates/oblyn-frame`: the colour and frame types the three crates above share.
- `apps/gtk`: the window. `apps/linux` and `apps/windows` hold each platform's `main` and its packaging.

The first three are copied from [Oblyn](https://github.com/SrijanDas/oblyn-native). The design is in
`docs/superpowers/specs/2026-11-26-oblyn-terminal-design.md`.

JetBrains Mono is under the SIL Open Font License (`fonts/OFL.txt`).
