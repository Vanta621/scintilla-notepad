<p align="center">
  <img src="assets/scintilla-logo.png" alt="Scintilla Notepad logo" width="96">
</p>

<h1 align="center">Scintilla Notepad</h1>

<p align="center">
  A fast, native Windows Notepad replacement written in Rust and GPUI.<br>
  One native binary with detachable tabs, floating Find/Replace with regex, offline Windows spell check and auto-correct, printing, and automatic session restore. Zero network calls, zero telemetry, no background daemon.
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/hero-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/hero-light.png">
    <img alt="Scintilla Notepad — Scintilla theme with top tabs and floating Find" src="docs/screenshots/hero-light.png" width="880">
  </picture>
</p>

<table>
  <tr>
    <td align="center" width="50%">
      <img alt="Lagoon Dark with left sidebar and line numbers" src="docs/screenshots/lagoon-sidebar.png" width="440"><br>
      <sub><b>Lagoon Dark</b> — resizable sidebar with live previews &amp; line-number gutter</sub>
    </td>
    <td align="center" width="50%">
      <img alt="System Light palette with live Windows accent" src="docs/screenshots/system-light.png" width="440"><br>
      <sub><b>System Light</b> — Windows 11 Notepad-style surfaces &amp; live Windows accent</sub>
    </td>
  </tr>
</table>

## Highlights

- **Fast, large-file-friendly editor:** Ropey-backed text buffer with
  parallel multi-core UTF-8 loading (`>= 16 MiB`), `O(1)`/`O(log N)`
  structural-sharing undo and delete, zero-copy in-app clipboard,
  viewport-local layout and painting, word wrap or horizontal scrolling,
  optional line-number gutter and current-line highlight, native IME
  composition (CJK, dead keys, emoji picker), zoom (`50%`–`400%`),
  overwrite mode (`Ins`), and classic Notepad `F5` time/date insert.
- **Two tab layouts & detachable tabs:** Classic **top tab strip** by
  default (drag to reorder with a landing-line indicator, edge
  auto-scroll, and styled drag previews; drag out to detach into a new
  window or drop onto another Scintilla window to attach; middle-click
  to close; smooth wheel scrolling with edge fades and overflow
  chevrons) or a **resizable left sidebar** (double-click edge to reset,
  pull-and-release to collapse or reopen) with live two-line document
  previews and zero-jump consecutive tab closing.
- **Floating Find & Replace (`Ctrl+F` / `Ctrl+H`):** Match counter,
  `Aa Case`, `W Word`, `.* Regex` (with `$1` capture-group replacement
  and live pattern validation), `↻ Wrap`, Replace, and Replace All.
- **Spell Check & Auto-Correct (offline):** Powered by Windows' built-in
  dictionaries with live language switching, layered with local checks
  for repeated words (`the the`), double-cap typos (`THis`), lowercase
  sentence starts, and spacing issues. Automatically skips code/config
  files, URLs, emails, paths, code identifiers, and ALL-CAPS acronyms.
  Click any flagged word for an inline suggestion popover (or right-click
  for the full menu). **Auto-Correct** (gated on Spell Check) fixes
  typos, double-caps, standalone `i`, and sentence starts at word
  boundaries with single-step `Ctrl+Z` undo.
- **Four palettes, four modes:** Choose **System** (default — Windows 11
  Notepad-style surfaces with your live Windows accent color),
  **Scintilla** (warm paper / obsidian), **Lagoon**
  (cool oceanic), or **Rose** (soft blush / rosewood) across **System**,
  **Light**, **Dark**, and **OLED** (true-black OLED available on
  Scintilla, Lagoon, and Rose).
- **Encoding & session fidelity:** Detects and preserves `UTF-8`,
  `UTF-8 with BOM`, `UTF-16 LE`, `UTF-16 BE`, and `Windows-1252` (used
  for text files that are not valid UTF-8; binaries are refused) with
  `CRLF` or `LF` line endings,
  atomic crash-safe saves that refuse rather than substitute characters,
  external-edit detection, and automatic session restore across restarts.
- **Native printing (`Ctrl+P`):** Windows Print and Page Setup dialogs
  with classic Notepad header/footer codes (`&f`, `&p`, `&d`, `&t`,
  `&l`/`&c`/`&r`, `&&`).

## Requirements

- Windows 10 or 11
- Rust stable **1.100.1** (pinned in `rust-toolchain.toml`)

## Build & Run

```sh
cargo run --release
```

Or run the built binary directly from `target\release\scintilla-notepad.exe`:

```sh
scintilla-notepad.exe file1.txt file2.md      # open files (tabs or window, per Settings)
scintilla-notepad.exe --new-window file.txt   # open in a new window
scintilla-notepad.exe --config-dir <path>     # use a separate settings/session folder
scintilla-notepad.exe -- --weird-name.txt     # "--" ends option parsing
```

Settings and session state are stored in `%APPDATA%\Scintilla\`
(overridable via `--config-dir` or `SCINTILLA_CONFIG_DIR`).

## Install as your default editor (optional)

Installs to `%LOCALAPPDATA%\Programs\Scintilla\` for your Windows user
account with no administrator prompt required, and registers Scintilla
for **Open with** and **Default apps** (`.txt`, `.log`, `.md`, `.ini`,
`.cfg`, `.json`, `.toml`, `.csv`, `.yml`, `.yaml`, `.xml`, `.rs`) plus a
Start Menu shortcut.

**One click:** build `target\dist\scintilla-setup.exe`, then run it. It
installs or upgrades for the current user, lists Scintilla under
**Settings → Apps → Installed apps**, and leaves an `uninstall.exe`
beside the app.

```powershell
.\scripts\build-setup.ps1                # build the installer
target\dist\scintilla-setup.exe /S       # install without dialogs
```

**From a checkout,** the scripts do the same:

```powershell
.\scripts\install-user.ps1 -Build        # build, install, and register
.\scripts\install-user.ps1 -BinaryOnly   # rebuild and update the binary in place
.\scripts\uninstall-user.ps1             # remove the app and file registrations
```

Then select **Scintilla** in Windows **Settings → Apps → Default apps**
(or right-click a file → **Open with → Always**). Uninstalling preserves
your settings and sessions in `%APPDATA%\Scintilla`.

## Shortcuts

| Keys | Action |
|---|---|
| `Ctrl+N` / `Ctrl+T` | New tab |
| `Ctrl+Shift+N` | New window |
| `Ctrl+Shift+T` | Reopen closed tab |
| `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` / `Ctrl+Alt+S` | Open / Save / Save As / Save All |
| `Ctrl+P` | Print |
| `Ctrl+W` / `Ctrl+Q` | Close tab / Exit |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Ctrl+1..9` | Switch tabs |
| `Ctrl+B` | Collapse or expand sidebar (when sidebar layout is active) |
| `Ctrl+Alt+T` | Toggle Always on Top |
| `Alt+Z` | Toggle word wrap |
| `Tab` / `Shift+Tab` | Indent / outdent selected lines |
| `Alt+Up` / `Alt+Down` | Move line(s) up / down |
| `Ctrl+D` | Duplicate line or selection |
| `Alt+F` / `Alt+E` / `Alt+V` | File / Edit / View menus |
| `Ctrl+F` / `Ctrl+H` / `Ctrl+G` | Find / Replace / Go to Line |
| `F3` / `Shift+F3` | Find next / previous |
| `F5` | Insert time/date |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |
| `Ctrl+Z` / `Ctrl+Y` (or `Ctrl+Shift+Z`) | Undo / redo |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` / `Ctrl+A` | Cut / Copy / Paste / Select All |
| `Ctrl+Shift+C` | Copy file path |
| `Insert` | Toggle overwrite mode |

Right-click a tab for **New tab**, **Close tab**, **Close other tabs**
and **Close tabs to the right** (**below** in the sidebar). Closing
several unsaved tabs, or a window that has to ask, asks about each one
by name. Cancelling a Save dialog skips just that tab; **Cancel** on the
question stops there.

Standard Windows navigation also works throughout: `Ctrl+Left/Right` by
word, `Ctrl+Up/Down` by paragraph, `Ctrl+Home/End` to document edges,
`Ctrl+Backspace/Delete` by word, and `Ctrl+Shift+Backspace/Delete` to
line edges (`Shift` extends selection).

## Development & Design

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

For architecture details, deliberate trade-offs, and Windows
registration internals, see [docs/DESIGN.md](docs/DESIGN.md).

## License

MIT — see [LICENSE](LICENSE). © 2026 Vanta621.
