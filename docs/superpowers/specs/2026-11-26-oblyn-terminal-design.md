# Oblyn Terminal — design

Date: 2026-11-26
Source project: `~/Documents/Code/oblyn-native` (Oblyn editor)
New project: `~/Documents/Code/oblyn-terminal/app`

## Why

On a new machine the terminal is whatever the OS ships: no autocomplete, no history suggestions, a different
colour scheme, a different prompt. Fixing that means installing and configuring several tools on every machine.
Oblyn's editor already has a terminal that does all of this with nothing to install. This project lifts that
terminal out into its own app: install one package and the terminal works the way the user likes.

## Goals

- One install gives you: autocomplete as you type (commands, subcommands, options, files, git branches), grey
  history suggestions after the cursor, a good default colour scheme, and Oblyn's prompt (`➜ folder [branch]`),
  for bash, zsh and PowerShell, with the user's own rc files still loaded.
- Linux (x86_64) and Windows now. macOS later (the Mac terminal is Swift; it is not part of this project).
- Fast and light on low-end PCs. This is the one non-negotiable.

## Non-goals (v1)

- Anything editor-shaped: files, projects rail, git panels, extensions, TypeScript, Markdown.
- macOS.
- Self-update. The Linux packages update by installing a newer one, as Oblyn's do today.
- Dev-server port detection, activity notifications and the command-status rail (Oblyn features that only make
  sense next to projects).

## Anti-goals (it fails even if it works)

- Startup or typing that feels slow on a dual-core / 4 GB / integrated-GPU machine.
- Memory that grows while idle, or any polling or animation while idle.
- The user having to install a font, shell plugin or config file before it looks and behaves right.

## Constraints

- Linux: GTK 4.14+ (Ubuntu 24.04, Fedora 40, Debian 13 or newer). Any GPU wgpu can reach (Vulkan, or OpenGL
  through `wgpu::Backends::all()`).
- Windows: 10 1809+ (ConPTY), DX12 first and then any wgpu backend, the same as Oblyn's `oblyn-render` does today.
- Performance budget (my call; measure on the low-end machine before v1 ships): cold start to first prompt under
  500 ms, about 60 MB RSS or less with one tab open, 0% CPU while idle.
- New dependencies need a reason (Oblyn's product rule 1 carries over).

## Approaches considered

1. **Copy the Rust terminal and trim it (chosen).** Copy `oblyn-terminal`, `oblyn-complete` and `oblyn-render`
   into a new workspace. Keep only the part of `oblyn-editor` the terminal uses. Write a new, small GTK 4 shell
   around them. This reuses all the code that already works on Linux and Windows, including ConPTY and the
   PowerShell hooks, and is the least new code.
2. **Same, but let GTK draw the text instead of wgpu.** Smaller binary and no dependency on wgpu, glyphon or ash,
   but it means rewriting the drawing code, and very large outputs scroll more slowly. Kept as the fallback if
   wgpu turns out to be a problem on low-end machines: only the drawing layer changes.
3. **A setup script for the machine's existing terminal.** The least code, but it doesn't really fix Windows and
   still depends on each machine's terminal. Dropped.

The user chose approach 1.

## Design

### Workspace layout

```
app/
  Cargo.toml              workspace; release profile copied from oblyn-native (lto, codegen-units=1, strip)
  crates/
    oblyn-frame/          new: the shared types trimmed from oblyn-editor (see below)
    oblyn-terminal/       copied; depends on oblyn-frame instead of oblyn-editor
    oblyn-complete/       copied; Fig specs moved into crates/oblyn-complete/specs/
    oblyn-render/         copied; depends on oblyn-frame instead of oblyn-editor
  apps/
    gtk/                  new GTK 4 shell (library crate), shared by both platforms
    linux/                thin binary + .deb/.rpm/tar.gz packaging (adapted from oblyn-native/apps/linux)
    windows/              thin binary + installer/zip packaging (adapted from oblyn-native/apps/windows)
  themes/                 the bundled theme JSON files the terminal ships
```

### `oblyn-frame` (trimmed from `oblyn-editor`)

The terminal and the renderer use these from `oblyn-editor`: `Color`, `Font`, `Frame`, `Rect`, `TextItem`,
`TerminalColors`, `Theme` (with `Theme::from_json`), and a re-export of `cosmic_text`. Move those into
`oblyn-frame` and leave the rest behind: ropey, tree-sitter and its dozen grammars, folding, conflicts, the editor
view. `Theme` keeps only what the terminal and the shell's chrome need (terminal colours, background, foreground,
selection, cursor, find match colours). The builder decides exactly which fields survive.

### Copied crates

- `oblyn-terminal`: copied as is apart from the `oblyn-editor` → `oblyn-frame` import. Keep its integration
  scripts (bash, zsh, PowerShell), links, and the `status` module where the shell uses it. Environment variable
  names (`OBLYN_PROMPT`, `OBLYN_ZDOTDIR`, …) and the OSC 6973 codes stay the same.
- `oblyn-complete`: copied. Its `build.rs` now reads `specs/` inside the crate instead of
  `../../apps/macos/...`. Copy the `.deflate` spec files from
  `oblyn-native/apps/macos/App/Sources/Oblyn/Resources/Completions/`.
- `oblyn-render`: copied apart from the import change. Its only test (`draws_an_editor_frame`) builds a full
  `oblyn_editor::Editor` and loads themes from `apps/macos/...`. Rewrite it to draw a terminal frame from the new
  `themes/` folder.
- `Theme::from_json` needs `defaults.json` and `strip_jsonc` from `oblyn-native/apps/macos/App/Sources/Oblyn/Resources/Themes/`.
  Copy them into `themes/` with the theme files.
- Their existing tests come along and must pass.

### The GTK shell (`apps/gtk`), new code

Written fresh, borrowing from `oblyn-native/apps/gtk` where it fits:

- **Window:** one window with a tab bar. Tabs show the title the program sets, or else the shell's folder.
  New window, new tab and close tab work. Closing the last tab closes the window.
- **Splits:** split right and split down inside a tab, with focus moving between panes.
- **Terminal widget:** adapted from `terminal_area.rs` and `gpu_frame.rs`. Remove the project, rail,
  startup-setup and status-reporting hooks.
- **Completions:** adapted from `completion.rs`: the popup menu and the grey suggestion, with the same accept keys.
  History is kept in the app's data dir (`terminal-history.json`).
- **Find in terminal:** adapted from `terminal_find.rs`.
- **Links:** Ctrl+click opens URLs with the system handler, and files and folders with the default app.
- **Copy and paste:** Ctrl+Shift+C / Ctrl+Shift+V, and copy on select is off. Right-click menu with Copy, Paste,
  Split, Find.
- **Zoom:** Ctrl+= / Ctrl+- / Ctrl+0 and Ctrl+scroll.
- **Keybindings:** fixed defaults in v1, written down in the README. Customizable keybindings are not in v1.

### Settings

- One file: `~/.config/oblyn-terminal/settings.json` on Linux, `%APPDATA%\oblyn-terminal\settings.json` on
  Windows. JSON with comments, applied live when the file is saved. Unknown keys are ignored. A file with a
  syntax error keeps the last good settings. These rules are Oblyn's product rule 2, and the reader and writer
  can be adapted from `apps/gtk/src/settings.rs`.
- No Settings window in v1. A menu item / shortcut opens the file in the system's text editor.
- Keys, with the same names as Oblyn's: `terminal.fontFamily`, `terminal.fontSize`, `terminal.lineHeight`,
  `terminal.completions`, `terminal.autosuggestions`, `terminal.completionAcceptKey`,
  `terminal.suggestionAcceptKey`, `terminal.prompt`, `terminal.shell`, `terminal.shellIntegration`,
  `terminal.scrollback`, `workbench.colorTheme`, `window.zoom`.
- Default shell: `$SHELL` on Linux. On Windows, `pwsh` if it's on PATH, otherwise Windows PowerShell.

### Look

- Bundle Oblyn's two themes (`apps/gtk/src/themes.rs`, `BUNDLED`: "Solarized Osaka" and "Oblyn", both dark).
  The default is "Solarized Osaka", as in Oblyn (settings.rs and themes.rs both fall back to it). The GTK
  `style.css` palette is built from it, so `ui_css` needs no overrides for the default. No light theme in v1
  (the user's decision).
- Bundle one monospace font so the prompt's `➜` and box-drawing characters look right on a bare machine (my call:
  JetBrains Mono, OFL licensed, regular + bold, about 0.5 MB). `terminal.fontFamily` overrides it, and system
  fonts are still used as fallback.
- GTK chrome (tab bar, popups) uses CSS derived from the theme, as `themes.rs` `ui_css` does today.

### Packaging

- Linux: .deb, .rpm and tar.gz, adapted from `oblyn-native/apps/linux/scripts/package.sh`, with a new app ID,
  desktop file and icon. Package dependencies: `libgtk-4-1 (>= 4.14)` and `libvulkan1`. No webkit and no git
  (the prompt reads the branch without git and runs `git status` only when git is installed).
- Windows: installer + zip, adapted from `oblyn-native/apps/windows`, with GTK's DLLs bundled as Oblyn does.
- Binary name: `oblyn-terminal`.

### Performance gate (my call)

Measure startup, RSS and idle CPU on the low-end machine as soon as one terminal draws in a window, before
building tabs, splits, settings or packaging. If it's over budget and the cause is wgpu, switch the drawing layer
to approach 2 then, before building the rest. v1 does not ship over budget.

**Measured 2026-11-26** (release build, Intel Alder Lake + NVIDIA laptop, Pop!_OS, not a low-end machine):

| | startup to first frame | RSS | private memory |
|---|---|---|---|
| Empty GTK 4 window (`examples/baseline.rs`) | | 144 MB | 39 MB |
| GTK + wgpu + fonts | | 195 MB | 65 MB |
| Oblyn Terminal, 1 tab | 170 ms | 237 MB | 104 MB |
| Oblyn Terminal, 3 tabs + 2 splits | | 244 MB | 110 MB |

Idle CPU: 0 ticks over 0.9 s. Startup and idle meet the budget. Memory does not, and the 60 MB RSS figure can't be
met by any GTK 4 app on this machine: an empty window is 144 MB, mostly shared driver libraries (Mesa's LLVM, the
NVIDIA GL libraries). wgpu adds about 26 MB of private memory and the terminal about 39 MB more. Each extra terminal
costs about 1.5 MB. Whether to switch the drawing layer is the user's decision (see Open items).

### Verification

- Crate tests from oblyn-native pass in the new workspace.
- New tests for the settings reader (comments, bad JSON keeps last good, unknown keys ignored).
- By hand on Linux and Windows: completions, suggestions, prompt, themes, splits, find, links.
- Measure startup, RSS and idle CPU against the budget on the lowest-spec machine available.

## Open items for the user

- **Memory budget:** see the measurements under Performance gate. The 60 MB RSS target was my call and doesn't hold
  for GTK 4. Either restate the target (for example private memory) or try approach 2 and measure again.

- **Licence:** most of the copied code was written by Haseeb, and Oblyn's packaging says "All rights reserved."
  Get agreement before publishing builds.
- **Name and app ID:** this design uses "Oblyn Terminal" / `oblyn-terminal`. The app ID will be under the user's
  own domain, not `dev.haseeb`.

## Left to the builder

- Which `Theme` fields survive in `oblyn-frame`.
- The exact theme list.
- Internal structure of the GTK shell.
- How tabs and splits are drawn, kept close to Oblyn's GTK look.
