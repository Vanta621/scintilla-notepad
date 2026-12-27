# Scintilla Notepad — Design Notes & Architecture

This document records deliberate engineering trade-offs, architecture
boundaries, and Windows integration details.

## Deliberate trade-offs

- **Saves replace the file atomically rather than writing in place.**
  Saving writes a unique temp file beside the target, syncs it, then
  renames over the destination with brief retries for Windows sharing
  locks. The rename replaces the directory entry, so hardlinked names
  diverge, custom destination ACLs are not preserved, a symbolic link at
  the destination is replaced rather than followed, and a locked target
  fails the save cleanly. Accepted in exchange for crash safety (a
  failed save never leaves a half-written file) and exact encoding/EOL
  preservation.
- **Session snapshots skip clean file-backed tabs.**
  After a ~600 ms idle debounce, dirty and untitled buffers that changed
  since their last write are written to slot files under
  `%APPDATA%\Scintilla\session/`. Clean file-backed tabs manifest with
  no slot and restore from disk (an empty placeholder keeps slot
  alignment, and stale slot files are ignored). Large unsaved buffers
  throttle snapshot frequency to at most once per second per 4 MiB, and
  never more than a minute apart.
- **Very long lines are displayed in pieces.**
  Lines over 8,192 characters are split across multiple visual rows even
  with word wrap off because shaping cost scales with line length. The
  underlying text is untouched.
- **Opening files preserves the session without duplicates.**
  Launching with file arguments restores the remembered session first;
  pristine empty untitled tabs are dropped when file windows open
  (untitled tabs with text are kept). A file already open in any window
  activates that tab instead of opening a second copy.
- **`.LOG` timestamp append follows classic Notepad.**
  When a file's first line is exactly `.LOG`, opening it appends a
  timestamp line. Session restore reloads the baseline without appending
  a fresh timestamp (`load_file_for_restore`), so restored tabs are not
  marked dirty.
- **Encodings are a closed set.**
  Only UTF-8, UTF-8 with BOM, and UTF-16 LE/BE are loaded and saved.
  Legacy ANSI/Windows-1252 files return a clear load error rather than
  guessing.
- **Spell check scans a bounded window around the viewport.**
  Only the active tab is scanned, from 50 lines above the viewport to
  end of file (up to 200,000 characters), on a background COM worker
  thread to keep typing latency flat.
- **Auto-Correct merges into word-level undo.**
  Typing coalesces by word; an auto-correction at a word boundary joins
  that word's undo step so one `Ctrl+Z` reverts the correction and word
  together.
- **Printing uses Win32 GDI.**
  Print layout wraps on grapheme clusters using the printer's own text
  extents; glyph shaping is handled by the printer driver (color emoji
  print monochrome or as fallback glyphs, and complex scripts depend on
  driver Uniscribe support). Page Setup margins and orientation are
  remembered; actual paper/orientation come from the Print dialog.

## Windows installation & IPC details

- **Single-instance IPC:** the first launch owns a user-scoped named
  pipe (`\\.\pipe\scintilla-notepad-v1-<user>`) and hosts every window
  in one GPUI process. Subsequent launches forward file arguments over
  the pipe and exit.
- **User-scoped registration (`scripts/install-user.ps1`):**
  - Copies `scintilla-notepad.exe` to `%LOCALAPPDATA%\Programs\Scintilla\`.
  - Writes only under `HKCU`: `Applications\scintilla-notepad.exe`, a
    `Scintilla.TextFile` ProgID, `OpenWithProgids` for `.txt`, `.log`,
    `.md`, `.ini`, `.cfg`, `.json`, `.toml`, `.csv`, `.yml`, `.yaml`,
    `.xml`, and `.rs`, Default-apps `Capabilities`, `App Paths`, and a
    Start Menu shortcut.
  - The Rust binary itself never writes to the registry.
  - `-BinaryOnly` swaps the executable and preserves the previous build
    as `scintilla-notepad.previous.exe`. Both install and uninstall
    scripts support `-WhatIf`.

## Architecture

Headless logic is separated from GPUI views and unit-tested without a
window:

- `src/buffer/` — ropey buffer, selection physics, soft wrap, grapheme
  snapping, grouped undo, previews, word count, and long-line display
  splitting.
- `src/file_io.rs` — load/save fidelity and atomic saves; `src/codec.rs`
  — streaming decode/encode; `src/memory.rs` — available-memory check
  (1.25× file size + 256 MiB reserve for files ≥ 64 MiB).
- `src/session.rs` — settings, recents, and the session cache;
  `src/search.rs` — find/replace; `src/spellcheck.rs` — Windows COM
  `ISpellChecker` worker, multi-language support, local writing checks,
  and word-boundary auto-correct; `src/ipc.rs` — named-pipe framing and
  transport; `src/cancel.rs` — cancellation flags for background jobs.
- `src/printing/` — pure print layout plus the isolated Win32
  dialog/GDI worker (`win32.rs` isolates the `unsafe` code).
- `src/theme.rs` — Scintilla, Lagoon, and System palettes across Light,
  Dark, OLED, and System modes, including live Win32 registry accent
  reads for the Windows 11 Notepad System palette.
- `src/ui/` — window and file orchestration (`root_view/`), editor
  element and IME (`editor/`), text fields (`text_field/`), settings
  stage (`settings/`), tooltips (`tooltip.rs`), font enumeration
  (`fonts.rs`), and rendering (`render/`: chrome, tabs, menus, overlays,
  pointer, actions). Bundled typefaces live in `assets/fonts/`.

## Dependencies & licensing

`gpui = "=0.3.0"` and `gpui_platform = "=0.3.0"` come directly from
crates.io with no git, path, or vendored dependencies. Every dependency
compiled into the Windows binary is permissively licensed
(MIT/Apache-2.0 duals, BSD, Zlib, Unlicense, Unicode-3.0).
