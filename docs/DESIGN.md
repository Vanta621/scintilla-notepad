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
- **Session snapshots are copy-on-write, generation-guarded, and skip
  clean file-backed tabs.**
  After a ~600 ms idle debounce (capped by a 5 s maximum continuous-edit
  wait so nonstop typing cannot starve autosave), dirty and untitled
  buffers write to fresh unique `slot-*.txt` files under
  `%APPDATA%\Scintilla\session/` while unchanged buffers reuse their
  existing slot via `Rope::is_instance`. `manifest.json` commits
  atomically before unreferenced slots are pruned; clean file-backed
  tabs manifest with no slot and restore from disk. Large unsaved
  buffers throttle snapshot frequency to at most once per second per
  4 MiB (capped at 60 s), and failed background saves stay dirty and
  retry after 5 s. Monotonic save generations prevent stale in-flight
  writes from resurrecting closed work: `clear_session` holds the slot
  lock through deletion, advances the generation, and deletes
  `manifest.json` first. Discarding unsaved changes ("Don't save" on a
  tab or non-last window) synchronously commits a newer generation
  excluding the discarded content before closing, keeping the tab or
  window open with an error banner if that write fails; closing a clean
  tab or clean non-last window never blocks on disk failure and instead
  hands the error and retry timer to a surviving window.
- **Session restore protects unreadable slots from pruning.**
  Only `ErrorKind::NotFound` on `manifest.json` is treated as "no
  session". Transient read or decode failures on `manifest.json` or any
  referenced slot retry briefly, copy `session/` to a backup directory
  before any subsequent save can prune it, and surface a startup warning
  banner. Any file that still fails to copy is recorded in
  `protected-slots.json` and skipped during pruning and `clear_session`
  until backed up or restored; if `protected-slots.json` itself cannot
  be read or written, pruning is skipped (and pending-protected updates
  refuse to overwrite `manifest.json`) rather than silently dropping
  files.
- **Large-file fast paths avoid redundant copies and OOM aborts.**
  UTF-8 files `>= 16 MiB` decode in parallel 1 MiB chunks (`src/codec.rs`).
  Deletes and undo snapshots lean on `ropey` structural sharing rather
  than flat `String` copies. The scrollbar of a large wrapped document
  is placed in logical lines, over the total less the lines that fill the
  last screen, in `f64`.
- **The document clipboard is our own (`src/clipboard/`).** Copy counts
  the exact UTF-16 length, checks memory against it, and streams the rope
  into one `CF_UNICODETEXT` block; paste counts the exact UTF-8 length
  for the same check, then decodes the block into a rope. From 4 MiB both
  run off the UI thread and report progress in the status bar (a corner
  note when the bar is off). A shared zero-copy `Rope`,
  keyed by the clipboard sequence number read *after* closing (Windows
  bumps it again on close), lets every window paste without a read. Cut
  removes text only once a small write succeeded, or once a large one is
  held in that shared copy. A background write is abandoned if the
  clipboard changed meanwhile, and the app finishes it before quitting.
  `win32.rs` holds the only clipboard `unsafe`; tests use an in-memory
  clipboard. Text fields and Copy File Path still use GPUI's clipboard.
- **Cross-window tab transfer moves live state in-process.**
  Detaching a tab into a new window or dropping it onto another Scintilla
  window transfers the live `Tab` zero-copy inside the single GPUI
  process — preserving buffer, undo stack, cursor, scroll, and dirty
  state without touching disk. Transfers are refused while a save modal,
  conflict prompt, or async save job is active on that tab. Closing the
  last tab closes a secondary window, while closing the last tab in the
  final remaining window opens a fresh Untitled tab (matching Windows 11
  Notepad).
- **Unsaved tabs are decided one at a time.**
  Closing several tabs, or a window that must ask, walks the unsaved
  ones: each is brought on screen and asked about by name. Clean tabs
  of a tab close go at once; a window close removes nothing until every
  tab is answered, so Cancel loses nothing, including what was already
  answered Don't Save. Cancel or Esc on the question stops the walk.
- **Declining a save is quiet; failing one is reported.**
  Cancelling the Save As dialog or the changed-on-disk prompt drops that
  tab only. A tab close and Save All go on to the next; a window close
  cannot finish without the tab, so it stops. A failed save is shown,
  summarised as first and count, and follows the same rule. Because the
  system dialog blocks the window, it opens only after the frame showing
  its tab has been painted.
- **A tab's context menu acts on that tab, not the active one.**
  Its clean targets close in one session write.
- **Very long lines are displayed in pieces.**
  Lines over 8,192 characters are split across multiple visual rows even
  with word wrap off because shaping cost scales with line length. The
  underlying text is untouched.
- **Opening files preserves the session without duplicates.**
  Launching with file arguments restores the remembered session first;
  pristine empty untitled tabs are dropped when file windows open
  (untitled tabs with text are kept, and any startup session-restore
  warning is carried over to a surviving window). A file already open in
  any window activates that tab instead of opening a second copy.
- **`.LOG` timestamp append follows classic Notepad.**
  When a file's first line is exactly `.LOG`, opening it appends a
  timestamp line. Session restore reloads the baseline without appending
  a fresh timestamp (`load_file_for_restore`), so restored tabs are not
  marked dirty.
- **Encodings are a closed set (D7).**
  UTF-8, UTF-8 with BOM, UTF-16 LE/BE and Windows-1252. The contract:
  - A stated encoding is never second-guessed. A BOM states one, and so
    does a caller that declares one: bytes that do not fit it are an
    error naming it.
  - With no BOM and nothing declared, the file is read as UTF-8 (in
    parallel from 16 MiB). If it is not valid UTF-8, it is read again
    from the start as Windows-1252, and the status bar says so.
  - Windows-1252 follows WHATWG, the five unassigned bytes keeping their
    C1 controls, so all 256 bytes survive a round trip. As in every
    encoding, line breaks are written back in one style.
  - A save never substitutes. A character Windows-1252 cannot hold
    refuses the save, names it with its line and column, and leaves the
    file on disk as it was.
  - ASCII is the same bytes in both, so a tab held as Windows-1252 stays
    so when a reload or session restore finds only ASCII. A Windows-1252
    file that also happens to be valid UTF-8 outside ASCII opens as
    UTF-8; detection cannot know better.
  - Every byte sequence is valid Windows-1252, so the automatic fallback
    refuses a file that holds a NUL byte: it is binary, and normalising
    its line breaks on save would corrupt it. A declared Windows-1252
    still takes all 256 bytes. NULs in valid UTF-8 are unaffected.
- **Spell check scans a bounded window around the viewport.**
  Only the active tab is scanned, from 50 lines above the viewport to
  end of file (up to 200,000 characters), on a background COM worker
  thread to keep typing latency flat.
- **Auto-Correct merges into word-level undo.**
  Typing coalesces by word; an auto-correction at a word boundary joins
  that word's undo step so one `Ctrl+Z` reverts the correction and word
  together.
- **Settings and popover scrollbars use Capture-phase pointer listeners.**
  The shared `canvas` vertical scrollbar (`src/ui/settings/scrollbar.rs`)
  reads `ScrollHandle` bounds and max offset during paint for frame-1
  accuracy and routes active drags through `Window::on_mouse_event` at
  `DispatchPhase::Capture`, because GPUI's `div().on_mouse_move` is
  bubble+hovered-gated and drops drags inside `.occlude()` popovers or
  past the window's right edge.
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
  - The application itself never writes to the registry.
  - `-BinaryOnly` swaps the executable and preserves the previous build
    as `scintilla-notepad.previous.exe`. Both install and uninstall
    scripts support `-WhatIf`.
- **Setup program (`setup/`):** a separate crate that depends only on
  `windows`, with the same per-user registrations as the script plus the
  `Uninstall\Scintilla` entry for Settings → Apps.
  - `scripts/build-setup.ps1` builds both programs and has the setup
    program append the application and a checksummed footer to a copy of
    itself (`target/dist/scintilla-setup.exe`). Packing is a separate
    step because Cargo cannot order one binary's build after another's.
  - The part before the application is installed as `uninstall.exe`. A
    running program cannot delete itself, so it leaves a windowless `cmd`
    behind that removes it after it exits, with the paths passed as
    environment variables.
  - It never elevates (`asInvoker`), never touches `UserChoice` and
    never redirects `notepad.exe`. Uninstall removes only the files it
    installed and keeps `%APPDATA%\Scintilla` unless asked.
  - `/S` installs or uninstalls without dialogs (exit 2 if Scintilla is
    running); `--wipe-data` also removes settings and sessions.
    `--test-root <folder>` confines everything to that folder and a key
    under `HKCU\Software\ScintillaTest`, which is how the tests run.

## Architecture

Headless logic is separated from GPUI views and unit-tested without a
window:

- `src/buffer/` — ropey buffer, selection physics, soft wrap, grapheme
  snapping, grouped undo, previews, word count, and long-line display
  splitting.
- `src/file_io.rs` — load/save fidelity and atomic saves; `src/codec.rs`
  — streaming decode/encode plus parallel chunked UTF-8 decode
  (`>= 16 MiB`); `src/memory.rs` — available-memory check (1.25× file
  size + 256 MiB reserve for files `>= 64 MiB`).
- `src/session.rs` — settings (including per-section resets and
  `TooltipMode`), recents, and the copy-on-write session store
  (generation guards, backup recovery, and `protected-slots.json`);
  `src/search.rs` — find/replace; `src/spellcheck.rs` — Windows COM
  `ISpellChecker` worker, multi-language support, local writing checks,
  and word-boundary auto-correct; `src/ipc.rs` — named-pipe framing and
  transport; `src/cancel.rs` — cancellation flags for background jobs.
- `src/printing/` — pure print layout plus the isolated Win32
  dialog/GDI worker (`win32.rs` isolates printing's `unsafe` code).
- `src/theme.rs` — Scintilla, Lagoon, Rose, and System palettes across Light,
  Dark, OLED, and System modes, including live Win32 registry accent
  reads for the Windows 11 Notepad System palette.
- `src/ui/` — window, session-tick, tab transfer, and file orchestration
  (`root_view/`: `tabs_io.rs`, `session_tick.rs`, `window_open.rs`,
  `scroll.rs`, `find_goto.rs`, `printing.rs`), editor element and IME
  (`editor/`), text fields (`text_field/`), settings stage (`settings/`:
  `mod.rs`, `widgets.rs`, `scrollbar.rs`, `license.rs`), tooltips
  (`tooltip.rs`), font enumeration (`fonts.rs`), and rendering
  (`render/`: chrome, tabs, menus, overlays, pointer, actions). Bundled
  typefaces live in `assets/fonts/`.
- `docs/spec/` — TLA+ formal specification of the session state machine
  (`SessionModel.tla` plus `check1.cfg`–`check3.cfg`), model-checked
  under TLC for discarded-tab non-resurrection, unsaved-disk-text
  preservation, and eventual save across crashes and I/O failures.

## Dependencies & licensing

`gpui = "=0.3.0"` and `gpui_platform = "=0.3.0"` come directly from
crates.io with no git, path, or vendored dependencies. Every dependency
compiled into the Windows binary is permissively licensed
(MIT/Apache-2.0 duals, BSD, Zlib, Unlicense, Unicode-3.0).
