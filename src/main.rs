#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

//! Scintilla Notepad — a plain-text Windows notepad replacement.
//! Single owning GPUI process; secondary launches forward over a named
//! pipe. See README.md for the full picture.

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use gpui::{App, KeyBinding};
use gpui_platform::application;
use ropey::Rope;
use scintilla_notepad::file_io;
use scintilla_notepad::file_io::{Encoding, LineEnding};
use scintilla_notepad::ipc::{
    InstanceOwnership, IpcRequest, Ownership, acquire_ownership, current_pipe_name, serve, try_send,
};
use scintilla_notepad::session::{
    OpenMode, RecentState, SessionLoadResult, SessionStore, TabSnap, WindowSnap, resolve_config_dir,
};
use scintilla_notepad::spellcheck::SpellService;
use scintilla_notepad::ui::root_view::{
    RootView, TabInit, WindowSpec, open_app_window, open_window_from_paths_with_warning,
    quit_after_last_window,
};
use scintilla_notepad::ui::*;

struct Cli {
    config_dir: Option<PathBuf>,
    new_window: bool,
    files: Vec<PathBuf>,
}

fn print_usage() {
    const USAGE: &str = "scintilla-notepad — plain-text notepad (Rust + GPUI)\n\nUsage: scintilla-notepad [--new-window] [--config-dir <path>] [file...]\n\nState lives in %APPDATA%\\Scintilla (settings, recents, session cache).\n--config-dir <path> or $SCINTILLA_CONFIG_DIR overrides it (tests).\n";
    #[cfg(windows)]
    write_usage_to_console(USAGE);
    #[cfg(not(windows))]
    print!("{USAGE}");
}

#[cfg(windows)]
fn write_usage_to_console(text: &str) {
    use windows::Win32::Storage::FileSystem::WriteFile;
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
        WriteConsoleW,
    };
    // SAFETY: the std handle belongs to the caller (pipe, file, or an
    // inherited console); writing to it synchronously is the ordinary
    // stdout path. The attach fallback below associates this process
    // with the parent console (or a fresh one via AllocConsole); that
    // handle is owned by the console subsystem and must not be closed,
    // and the wide buffer lives for the synchronous WriteConsoleW call.
    unsafe {
        if let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE)
            && !handle.is_invalid()
        {
            let mut written = 0u32;
            if WriteFile(handle, Some(text.as_bytes()), Some(&mut written), None).is_ok()
                && written as usize == text.len()
            {
                return;
            }
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            let _ = AllocConsole();
        }
        let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) else {
            return;
        };
        if handle.is_invalid() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut written = 0u32;
        let _ = WriteConsoleW(handle, &wide, Some(&mut written), None);
    }
}

/// Show a startup failure where a release GUI launch can see it: the
/// Windows subsystem binary has no console, so `eprintln!` alone would
/// vanish. Also kept on stderr for console launches and non-Windows builds.
fn report_startup_error(message: &str) {
    eprintln!("{message}");
    #[cfg(windows)]
    show_error_dialog("Scintilla Notepad", message);
}

#[cfg(windows)]
fn show_error_dialog(caption: &str, message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TASKMODAL, MessageBoxW,
    };
    use windows::core::PCWSTR;

    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let text = wide(message);
    let title = wide(caption);
    // SAFETY: both UTF-16 buffers are NUL-terminated and live in this
    // stack frame for the duration of the synchronous MessageBoxW call;
    // no owner window exists yet during startup.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TASKMODAL,
        );
    }
}

fn parse_cli() -> Cli {
    parse_cli_from(std::env::args().skip(1))
}

fn parse_cli_from(args: impl IntoIterator<Item = String>) -> Cli {
    let mut cli = Cli {
        config_dir: None,
        new_window: false,
        files: Vec::new(),
    };
    let mut args = args.into_iter().peekable();
    let mut end_of_options = false;
    while let Some(arg) = args.next() {
        if end_of_options {
            cli.files.push(PathBuf::from(arg));
            continue;
        }
        if arg == "--" {
            // Everything after this is a path, even "--foo".
            end_of_options = true;
        } else if arg == "--help" || arg == "-h" {
            print_usage();
            std::process::exit(0);
        } else if arg == "--new-window" {
            cli.new_window = true;
        } else if arg == "--config-dir" {
            // Only consume a value that is not itself a flag, so
            // "--config-dir --new-window" keeps the flag meaningful.
            match args.peek() {
                Some(value) if !value.starts_with("--") => {
                    cli.config_dir = args.next().map(PathBuf::from);
                }
                _ => {}
            }
        } else if let Some(v) = arg.strip_prefix("--config-dir=") {
            cli.config_dir = Some(PathBuf::from(v));
        } else if arg.starts_with("--") {
            // Unknown flag: ignore (Notepad-like tolerance).
            continue;
        } else {
            cli.files.push(PathBuf::from(arg));
        }
    }
    cli
}

/// Resolve relative CLI paths against the launching process's working
/// directory. This also runs in the secondary instance before paths cross
/// the pipe, because the primary has a different CWD. No canonicalization:
/// nonexistent paths still work and no verbatim prefix is introduced.
fn absolutize_paths(cwd: &Path, files: &mut [PathBuf]) {
    for file in files {
        if file.is_relative() {
            *file = cwd.join(&*file);
        }
    }
}

/// Hand foreground permission to the process that will actually open the
/// files; Windows otherwise only flashes the taskbar button.
fn grant_foreground_permission() {
    #[cfg(windows)]
    {
        // SAFETY: ASFW_ANY grants the next process that asks; failure
        // (e.g. a locked workstation) is harmless and ignored.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
            );
        }
    }
}

fn tab_init_from_snap(snap: &TabSnap, snapshot_text: Rope) -> TabInit {
    let encoding = Encoding::from_label_pub(&snap.encoding).unwrap_or(Encoding::Utf8);
    let eol = LineEnding::from_label(&snap.eol).unwrap_or(LineEnding::Crlf);
    let (saved_text, saved_encoding, saved_eol, disk_modified, disk_len) = match &snap.path {
        // Restore reads the baseline without a fresh .LOG timestamp: the
        // snapshot already holds the one appended when the tab opened.
        Some(path) => {
            match file_io::load_file_for_restore(path).map(|loaded| loaded.keeping(encoding)) {
                Ok(loaded) => (
                    loaded.text,
                    loaded.encoding,
                    loaded.eol,
                    loaded.modified,
                    loaded.len,
                ),
                Err(_) => (Rope::new(), encoding, eol, None, 0),
            }
        }
        None => (Rope::new(), encoding, eol, None, 0),
    };
    TabInit {
        path: snap.path.clone(),
        text: snapshot_text,
        saved_text,
        encoding,
        eol,
        saved_encoding,
        saved_eol,
        cursor: snap.cursor,
        scroll_line: snap.scroll_line,
        disk_modified,
        disk_len,
    }
}

/// Where cold-launch CLI files go when a remembered session is restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColdFileRoute {
    /// Add them as tabs of the last restored window.
    MergeIntoRestored,
    /// Give them their own window (explicit --new-window / NewWindow).
    NewWindow,
}

fn cold_file_route(
    has_restored_specs: bool,
    force_new_window: bool,
    open_mode: OpenMode,
) -> ColdFileRoute {
    if has_restored_specs && !force_new_window && open_mode == OpenMode::NewTab {
        ColdFileRoute::MergeIntoRestored
    } else {
        ColdFileRoute::NewWindow
    }
}

/// Append loaded CLI files to `spec`, activating the last one that
/// merged. Failures are summarized as "<first> (+N more)".
fn merge_files_into_spec(
    spec: &mut WindowSpec,
    loaded: Vec<(PathBuf, std::io::Result<file_io::LoadedFile>)>,
) -> (usize, Option<String>) {
    let mut merged = 0usize;
    let mut errors: Vec<String> = Vec::new();
    for (path, result) in loaded {
        match result {
            Ok(file) => {
                spec.push_loaded_file(path, file);
                merged += 1;
            }
            Err(e) => errors.push(format!("Could not open {}: {e}", path.display())),
        }
    }
    if merged > 0 {
        spec.active = spec.tabs.len() - 1;
    }
    let error = errors.split_first().map(|(first, rest)| {
        if rest.is_empty() {
            first.clone()
        } else {
            format!("{first} (+{} more)", rest.len())
        }
    });
    (merged, error)
}

fn specs_from_session_checked(store: &SessionStore) -> (Vec<WindowSpec>, Option<String>) {
    let (manifest, slots, mut warning) = match store.load_session_checked() {
        SessionLoadResult::Empty => return (Vec::new(), None),
        SessionLoadResult::Failed { warning } => return (Vec::new(), Some(warning)),
        SessionLoadResult::Loaded {
            manifest,
            slots,
            warning,
        } => (manifest, slots, warning),
    };
    let mut slot_iter = slots.into_iter();
    let mut specs = Vec::new();
    for window in &manifest.windows {
        let mut tabs = Vec::new();
        for tab in &window.tabs {
            let slot = slot_iter.next().flatten();
            // Restore from snapshot whenever the slot file was read (even if
            // 0 bytes — an intentionally emptied dirty file). Clean tabs
            // (`snapshot_file: None`) or missing/unreadable slots fall back
            // to disk content.
            let mut init = tab_init_from_snap(tab, slot.clone().unwrap_or_default());
            if slot.is_none() && init.path.is_some() {
                init.text = init.saved_text.clone();
            }
            tabs.push(init);
        }
        if tabs.is_empty() {
            continue;
        }
        specs.push(WindowSpec {
            tabs,
            active: window.active.min(tabs_len(window)),
            sidebar_collapsed: window.sidebar_collapsed,
            zoom: if window.zoom > 0.0 { window.zoom } else { 1.0 },
            bounds: window.bounds.map(|[x, y, w, h]| gpui::Bounds {
                origin: gpui::point(gpui::px(x), gpui::px(y)),
                size: gpui::size(gpui::px(w), gpui::px(h)),
            }),
            maximized: window.maximized,
            initial_error: warning.take(),
        });
    }
    (specs, warning)
}

#[cfg(test)]
fn specs_from_session(store: &SessionStore) -> Vec<WindowSpec> {
    specs_from_session_checked(store).0
}

/// Drop restored windows that hold only pristine empty untitled tabs when
/// CLI files are being opened, while carrying over any restore warning from
/// dropped windows (or a failed manifest load) to a surviving window — or
/// returning it so the newly opened CLI file window can show it.
fn prune_empty_restored_specs(
    specs: &mut Vec<WindowSpec>,
    mut pending_warning: Option<String>,
) -> Option<String> {
    for spec in specs.iter_mut() {
        spec.tabs.retain(|tab| {
            tab.path.is_some() || tab.text.len_bytes() > 0 || tab.saved_text.len_bytes() > 0
        });
        spec.active = spec.active.min(spec.tabs.len().saturating_sub(1));
    }
    specs.retain_mut(|spec| {
        if spec.tabs.is_empty() {
            if pending_warning.is_none() {
                pending_warning = spec.initial_error.take();
            }
            false
        } else {
            true
        }
    });
    if let Some(first) = specs.first_mut()
        && first.initial_error.is_none()
        && let Some(warning) = pending_warning.take()
    {
        first.initial_error = Some(warning);
    }
    pending_warning
}

fn tabs_len(window: &WindowSnap) -> usize {
    window.tabs.len().saturating_sub(1)
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        // Global / app-level.
        KeyBinding::new("ctrl-n", NewTab, None),
        KeyBinding::new("ctrl-t", NewTab, None),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, None),
        KeyBinding::new("ctrl-shift-n", NewWindow, None),
        KeyBinding::new("ctrl-o", OpenFile, None),
        KeyBinding::new("ctrl-s", SaveFile, None),
        KeyBinding::new("ctrl-p", PrintDocument, None),
        KeyBinding::new("ctrl-shift-s", SaveAsFile, None),
        KeyBinding::new("ctrl-alt-s", SaveAllFiles, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
        KeyBinding::new("ctrl-q", ExitApp, None),
        KeyBinding::new("alt-f", OpenFileMenu, None),
        KeyBinding::new("alt-e", OpenEditMenu, None),
        KeyBinding::new("alt-v", OpenViewMenu, None),
        KeyBinding::new("ctrl-b", ToggleSidebar, None),
        KeyBinding::new("ctrl-f", FindOpen, None),
        KeyBinding::new("ctrl-h", ReplaceOpen, None),
        KeyBinding::new("ctrl-g", GoToLine, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new("f5", TimeDateInsert, None),
        KeyBinding::new("ctrl-shift-c", CopyFilePath, None),
        KeyBinding::new("alt-z", ToggleWrap, None),
        KeyBinding::new("ctrl-alt-t", ToggleAlwaysOnTop, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-shift-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("ctrl-1", Tab1, None),
        KeyBinding::new("ctrl-2", Tab2, None),
        KeyBinding::new("ctrl-3", Tab3, None),
        KeyBinding::new("ctrl-4", Tab4, None),
        KeyBinding::new("ctrl-5", Tab5, None),
        KeyBinding::new("ctrl-6", Tab6, None),
        KeyBinding::new("ctrl-7", Tab7, None),
        KeyBinding::new("ctrl-8", Tab8, None),
        KeyBinding::new("ctrl-9", Tab9, None),
        KeyBinding::new("escape", BackToEditor, None),
        KeyBinding::new("enter", ConfirmSave, Some("ConfirmDialog")),
        // Editor movement/editing.
        KeyBinding::new("left", Left, Some("Editor")),
        KeyBinding::new("right", Right, Some("Editor")),
        KeyBinding::new("up", Up, Some("Editor")),
        KeyBinding::new("down", Down, Some("Editor")),
        KeyBinding::new("ctrl-up", ParagraphUp, Some("Editor")),
        KeyBinding::new("ctrl-down", ParagraphDown, Some("Editor")),
        KeyBinding::new("ctrl-shift-up", SelectParagraphUp, Some("Editor")),
        KeyBinding::new("ctrl-shift-down", SelectParagraphDown, Some("Editor")),
        KeyBinding::new("insert", ToggleOverwrite, Some("Editor")),
        KeyBinding::new("shift-left", SelectLeft, Some("Editor")),
        KeyBinding::new("shift-right", SelectRight, Some("Editor")),
        KeyBinding::new("shift-up", SelectUp, Some("Editor")),
        KeyBinding::new("shift-down", SelectDown, Some("Editor")),
        KeyBinding::new("home", Home, Some("Editor")),
        KeyBinding::new("end", End, Some("Editor")),
        KeyBinding::new("shift-home", SelectHome, Some("Editor")),
        KeyBinding::new("shift-end", SelectEnd, Some("Editor")),
        KeyBinding::new("pageup", PageUp, Some("Editor")),
        KeyBinding::new("pagedown", PageDown, Some("Editor")),
        KeyBinding::new("shift-pageup", SelectPageUp, Some("Editor")),
        KeyBinding::new("shift-pagedown", SelectPageDown, Some("Editor")),
        KeyBinding::new("ctrl-left", WordLeft, Some("Editor")),
        KeyBinding::new("ctrl-right", WordRight, Some("Editor")),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("Editor")),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("Editor")),
        KeyBinding::new("ctrl-pageup", ScreenTop, Some("Editor")),
        KeyBinding::new("ctrl-pagedown", ScreenBottom, Some("Editor")),
        KeyBinding::new("ctrl-shift-pageup", SelectScreenTop, Some("Editor")),
        KeyBinding::new("ctrl-shift-pagedown", SelectScreenBottom, Some("Editor")),
        KeyBinding::new("ctrl-home", DocStart, Some("Editor")),
        KeyBinding::new("ctrl-end", DocEnd, Some("Editor")),
        KeyBinding::new("ctrl-shift-home", SelectDocStart, Some("Editor")),
        KeyBinding::new("ctrl-shift-end", SelectDocEnd, Some("Editor")),
        KeyBinding::new("enter", Newline, Some("Editor")),
        KeyBinding::new("shift-enter", Newline, Some("Editor")),
        KeyBinding::new("tab", InsertTab, Some("Editor")),
        KeyBinding::new("shift-tab", DedentLines, Some("Editor")),
        KeyBinding::new("alt-up", MoveLineUp, Some("Editor")),
        KeyBinding::new("alt-down", MoveLineDown, Some("Editor")),
        KeyBinding::new("ctrl-d", DuplicateLine, Some("Editor")),
        KeyBinding::new("backspace", Backspace, Some("Editor")),
        KeyBinding::new("shift-backspace", Backspace, Some("Editor")),
        KeyBinding::new("ctrl-backspace", WordBackspace, Some("Editor")),
        KeyBinding::new("ctrl-shift-backspace", DeleteToLineStart, Some("Editor")),
        KeyBinding::new("delete", DeleteForward, Some("Editor")),
        KeyBinding::new("ctrl-delete", WordDeleteForward, Some("Editor")),
        KeyBinding::new("ctrl-shift-delete", DeleteToLineEnd, Some("Editor")),
        KeyBinding::new("ctrl-z", UndoEdit, Some("Editor")),
        KeyBinding::new("alt-backspace", UndoEdit, Some("Editor")),
        KeyBinding::new("ctrl-y", RedoEdit, Some("Editor")),
        KeyBinding::new("ctrl-shift-z", RedoEdit, Some("Editor")),
        KeyBinding::new("ctrl-x", CutEdit, Some("Editor")),
        KeyBinding::new("ctrl-c", CopyEdit, Some("Editor")),
        KeyBinding::new("ctrl-v", PasteEdit, Some("Editor")),
        KeyBinding::new("ctrl-a", SelectAllEdit, Some("Editor")),
        KeyBinding::new("enter", SubmitField, Some("TextField")),
        // Text field editing.
        KeyBinding::new("backspace", Backspace, Some("TextField")),
        KeyBinding::new("shift-backspace", Backspace, Some("TextField")),
        KeyBinding::new("delete", DeleteForward, Some("TextField")),
        KeyBinding::new("left", Left, Some("TextField")),
        KeyBinding::new("right", Right, Some("TextField")),
        KeyBinding::new("shift-left", SelectLeft, Some("TextField")),
        KeyBinding::new("shift-right", SelectRight, Some("TextField")),
        KeyBinding::new("home", Home, Some("TextField")),
        KeyBinding::new("end", End, Some("TextField")),
        KeyBinding::new("ctrl-left", WordLeft, Some("TextField")),
        KeyBinding::new("ctrl-right", WordRight, Some("TextField")),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("TextField")),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("TextField")),
        KeyBinding::new("ctrl-backspace", WordBackspace, Some("TextField")),
        KeyBinding::new("ctrl-delete", WordDeleteForward, Some("TextField")),
        KeyBinding::new("shift-home", SelectHome, Some("TextField")),
        KeyBinding::new("shift-end", SelectEnd, Some("TextField")),
        KeyBinding::new("ctrl-home", Home, Some("TextField")),
        KeyBinding::new("ctrl-end", End, Some("TextField")),
        KeyBinding::new("ctrl-a", SelectAllEdit, Some("TextField")),
        KeyBinding::new("ctrl-c", CopyEdit, Some("TextField")),
        KeyBinding::new("ctrl-x", CutEdit, Some("TextField")),
        KeyBinding::new("ctrl-v", PasteEdit, Some("TextField")),
        KeyBinding::new("ctrl-z", UndoEdit, Some("TextField")),
        KeyBinding::new("alt-backspace", UndoEdit, Some("TextField")),
        KeyBinding::new("ctrl-y", RedoEdit, Some("TextField")),
        KeyBinding::new("ctrl-shift-z", RedoEdit, Some("TextField")),
        // Arrow-key match stepping while a find field owns focus
        // (goto field ignores these in act_find_next/prev).
        KeyBinding::new("down", FindNext, Some("TextField")),
        KeyBinding::new("up", FindPrevious, Some("TextField")),
    ]);
    cx.on_action(|_: &ExitApp, cx| {
        // Per-window Exit is handled in the view; this is a fallback quit
        // for the unbound case.
        cx.quit();
    });
}

enum PrimaryStart {
    Primary(Option<InstanceOwnership>),
    Secondary,
}

/// Forward to the owning instance for up to ~3 s. Returns true when delivered.
fn forward_request(pipe_name: &str, request: &IpcRequest) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if try_send(pipe_name, request) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Claim single-instance ownership. Secondary means the caller must exit
/// without showing UI (a live primary owns the mutex; the request was
/// forwarded, or the primary was still alive when the budget ran out).
/// Re-checks the mutex between forward attempts in case the primary died.
fn acquire_primary_ownership(pipe_name: &str, request: &IpcRequest) -> PrimaryStart {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match acquire_ownership() {
            Ownership::Owned(guard) => return PrimaryStart::Primary(Some(guard)),
            Ownership::AlreadyOwned => {
                grant_foreground_permission();
                if try_send(pipe_name, request) {
                    return PrimaryStart::Secondary;
                }
                if Instant::now() >= deadline {
                    return PrimaryStart::Secondary;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Ownership::Unavailable(e) => {
                eprintln!(
                    "scintilla-notepad: single-instance mutex unavailable ({e}); continuing without it"
                );
                return PrimaryStart::Primary(None);
            }
        }
    }
}

fn load_bundled_fonts(cx: &mut App) {
    use std::borrow::Cow;
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/DMSans-400.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/DMSans-500.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/DMSans-600.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/Fraunces-500.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/Fraunces-700.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexMono-400.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexMono-500.ttf").as_slice()),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        eprintln!("scintilla-notepad: failed to load bundled fonts: {e}");
    }
}
fn main() {
    let mut cli = parse_cli();
    if let Ok(cwd) = std::env::current_dir() {
        absolutize_paths(&cwd, &mut cli.files);
    }

    // Secondary instance? Forward and exit.
    let pipe_name = current_pipe_name();
    let request = IpcRequest {
        files: cli.files.clone(),
        force_new_window: cli.new_window,
        activate_only: cli.files.is_empty() && !cli.new_window,
    };
    let PrimaryStart::Primary(instance_ownership) = acquire_primary_ownership(&pipe_name, &request)
    else {
        return;
    };
    // Held for the whole process lifetime; dropping it releases ownership.
    let _instance_ownership = instance_ownership;

    // Primary instance.
    let config_dir = resolve_config_dir(cli.config_dir.clone());
    let store = SessionStore::new(config_dir);
    if let Err(e) = store.ensure_dirs() {
        report_startup_error(&format!(
            "Scintilla Notepad could not create its configuration folder:\n{}\n\n{e}",
            store.config_dir.display()
        ));
        std::process::exit(1);
    }
    let settings = store.load_settings();
    let recent = store.load_recent();
    let spell = Some(SpellService::spawn());

    let (ipc_tx, ipc_rx) = channel::<IpcRequest>();
    let _pipe_server = match serve(&pipe_name, ipc_tx) {
        Ok(handle) => Some(handle),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Another instance owns the pipe (raced us, or a non-mutex
            // holder squats the name): forward and exit, never run as a
            // second primary sharing the session store.
            let _ = forward_request(&pipe_name, &request);
            return;
        }
        Err(e) => {
            eprintln!("scintilla-notepad: pipe bind failed ({e}); continuing without IPC");
            None
        }
    };

    let shared = Shared::new(store.clone(), settings.clone(), recent, spell, Some(ipc_rx));
    let _accent_watcher = scintilla_notepad::theme::AccentWatcher::spawn();
    if let Some(watcher) = &_accent_watcher {
        scintilla_notepad::ui::lock_shared(&shared).accent_generation = watcher.generation();
    }

    // Initial windows: always restore the remembered session first.
    // Files given on the command line open in an additional window
    // below, never instead of the restored ones -- otherwise the first
    // session tick after launch overwrites the manifest with only the
    // file window and every restored tab disappears.
    let (mut initial_specs, mut pending_warning) = if settings.remember_session {
        specs_from_session_checked(&store)
    } else {
        (Vec::new(), None)
    };
    if let Some(fb) = initial_specs
        .iter()
        .rev()
        .find_map(|spec| spec.bounds.map(|b| (b, spec.maximized)))
    {
        scintilla_notepad::ui::lock_shared(&shared).fallback_bounds = Some(fb);
    }
    if initial_specs.is_empty() && cli.files.is_empty() {
        let mut fresh = RootView::fresh_untitled_spec(&shared, None);
        fresh.initial_error = pending_warning.take();
        initial_specs = vec![fresh];
    } else if let Some(first) = initial_specs.first_mut()
        && first.initial_error.is_none()
        && let Some(warning) = pending_warning.take()
    {
        first.initial_error = Some(warning);
    }
    if !cli.files.is_empty() {
        // A restored window holding only pristine empty untitled tabs
        // is noise next to the file window being opened; drop it, but
        // carry any restore warning onto a window that stays.
        pending_warning = prune_empty_restored_specs(&mut initial_specs, pending_warning);
    }

    // Files already open in the restored session must not be opened
    // a second time; focus the restored tab instead.
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let requested: std::collections::HashSet<PathBuf> =
        cli.files.iter().map(|p| canonical(p)).collect();
    let restored: std::collections::HashSet<PathBuf> = initial_specs
        .iter()
        .flat_map(|spec| spec.tabs.iter())
        .filter_map(|tab| tab.path.as_deref().map(canonical))
        .collect();
    let mut files_to_open: Vec<PathBuf> = Vec::new();
    let mut seen_new: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for file in &cli.files {
        let canon = canonical(file);
        if !restored.contains(&canon) && seen_new.insert(canon) {
            files_to_open.push(file.clone());
        }
    }
    for spec in &mut initial_specs {
        if let Some(idx) = spec.tabs.iter().position(|tab| {
            tab.path
                .as_deref()
                .is_some_and(|p| requested.contains(&canonical(p)))
        }) {
            spec.active = idx;
        }
    }

    // "Open in new tab" must also hold for a cold Open-with launch: merge
    // the files into the restored window instead of opening a second one.
    if cold_file_route(
        !initial_specs.is_empty(),
        cli.new_window,
        settings.open_mode,
    ) == ColdFileRoute::MergeIntoRestored
        && !files_to_open.is_empty()
    {
        let mut recent_save: Option<(SessionStore, RecentState)> = None;
        let loaded: Vec<_> = files_to_open
            .drain(..)
            .map(|file| {
                let result = file_io::load_file(&file);
                if result.is_ok() && settings.recent_enabled {
                    let mut s = scintilla_notepad::ui::lock_shared(&shared);
                    s.recent.push(&file, 10);
                    recent_save = Some((s.store.clone(), s.recent.clone()));
                }
                (file, result)
            })
            .collect();
        if let Some((store, recent)) = recent_save {
            let _ = store.save_recent(&recent);
        }
        if let Some(spec) = initial_specs.last_mut() {
            let (_merged, error) = merge_files_into_spec(spec, loaded);
            if spec.initial_error.is_none() {
                spec.initial_error = error;
            }
        }
    }

    application().run(move |cx: &mut App| {
        load_bundled_fonts(cx);
        bind_keys(cx);
        quit_after_last_window(cx, &shared);
        for spec in initial_specs {
            open_app_window(cx, &shared, spec);
        }
        if !files_to_open.is_empty() {
            // open_window_from_paths_with_warning already opens a new window;
            // --new-window must not add a second, blank one.
            open_window_from_paths_with_warning(&shared, files_to_open, pending_warning, cx);
        }
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use scintilla_notepad::session::SessionManifest;

    #[test]
    fn restored_clean_tab_reads_disk_not_stale_slot() {
        let dir = std::env::temp_dir().join(format!(
            "scintilla-main-test-{}-cleanrestore",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::new(dir.clone());
        store.ensure_dirs().expect("dirs");
        let user_file = dir.join("real.txt");
        std::fs::write(&user_file, "on disk").expect("seed user file");
        std::fs::write(store.session_dir().join("tab-0.txt"), "stale").expect("seed stale slot");
        let manifest = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![TabSnap {
                    path: Some(user_file.clone()),
                    snapshot_file: None,
                    encoding: "UTF-8".to_owned(),
                    eol: "CRLF".to_owned(),
                    cursor: 0,
                    scroll_line: 0,
                }],
                active: 0,
                sidebar_collapsed: false,
                bounds: None,
                maximized: false,
                zoom: 1.0,
            }],
        };
        store
            .save_session(&manifest, &[Rope::new()])
            .expect("save session");
        let specs = specs_from_session(&store);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].tabs.len(), 1);
        assert_eq!(specs[0].tabs[0].path, Some(user_file));
        assert_eq!(
            specs[0].tabs[0].text, "on disk",
            "clean tab restores from the real file, not the stale slot"
        );

        // Intentionally emptied dirty file tab: has a 0-byte snapshot slot,
        // so it must restore empty rather than reverting to disk contents.
        let dirty_empty = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![TabSnap {
                    path: Some(specs[0].tabs[0].path.clone().unwrap()),
                    snapshot_file: Some("tab-0.txt".to_owned()),
                    encoding: "UTF-8".to_owned(),
                    eol: "CRLF".to_owned(),
                    cursor: 0,
                    scroll_line: 0,
                }],
                active: 0,
                sidebar_collapsed: false,
                bounds: None,
                maximized: false,
                zoom: 1.0,
            }],
        };
        store
            .save_session(&dirty_empty, &[Rope::new()])
            .expect("save emptied dirty tab");
        let specs = specs_from_session(&store);
        assert_eq!(
            specs[0].tabs[0].text, "",
            "intentionally emptied dirty file must restore empty"
        );
        assert_eq!(specs[0].tabs[0].saved_text, "on disk");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restored_windows_1252_tabs_stay_windows_1252_and_clean() {
        let dir = std::env::temp_dir().join(format!(
            "scintilla-main-test-{}-cp1252restore",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        for (name, disk, text) in [
            ("ascii.txt", &b"plain"[..], "plain"),
            ("latin.txt", &b"caf\xE9"[..], "café"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, disk).expect("seed");
            let snap = TabSnap {
                path: Some(path),
                snapshot_file: None,
                encoding: "Windows-1252".to_owned(),
                eol: "LF".to_owned(),
                cursor: 0,
                scroll_line: 0,
            };
            let init = tab_init_from_snap(&snap, text.into());
            assert_eq!(init.encoding, Encoding::Windows1252, "{name}");
            assert_eq!(init.saved_encoding, Encoding::Windows1252, "{name}");
            assert_eq!(init.saved_text, text, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_tab_restore_baseline_stays_clean() {
        let dir = std::env::temp_dir().join(format!(
            "scintilla-main-test-{}-logrestore",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("notes.txt");
        let disk = ".LOG\nfirst entry\n";
        std::fs::write(&path, disk).expect("seed log file");
        let snap = TabSnap {
            path: Some(path),
            snapshot_file: Some("tab-0.txt".to_owned()),
            encoding: "UTF-8".to_owned(),
            eol: "CRLF".to_owned(),
            cursor: 0,
            scroll_line: 0,
        };
        let init = tab_init_from_snap(&snap, disk.into());
        assert_eq!(init.text, disk);
        assert_eq!(
            init.saved_text, disk,
            "restore must not append a fresh timestamp to the baseline"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn loaded_file(text: &str) -> file_io::LoadedFile {
        file_io::LoadedFile {
            text: text.into(),
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            modified: None,
            len: text.len() as u64,
        }
    }

    fn one_tab_spec() -> WindowSpec {
        WindowSpec {
            tabs: vec![TabInit {
                path: Some(PathBuf::from(r"C:\restored.txt")),
                text: "restored".into(),
                saved_text: "restored".into(),
                encoding: Encoding::Utf8,
                eol: LineEnding::Crlf,
                saved_encoding: Encoding::Utf8,
                saved_eol: LineEnding::Crlf,
                cursor: 0,
                scroll_line: 0,
                disk_modified: None,
                disk_len: 8,
            }],
            active: 0,
            sidebar_collapsed: false,
            zoom: 1.0,
            bounds: None,
            maximized: false,
            initial_error: None,
        }
    }

    #[test]
    fn cold_launch_routes_by_open_mode_and_new_window() {
        assert_eq!(
            cold_file_route(true, false, OpenMode::NewTab),
            ColdFileRoute::MergeIntoRestored
        );
        assert_eq!(
            cold_file_route(true, false, OpenMode::NewWindow),
            ColdFileRoute::NewWindow
        );
        assert_eq!(
            cold_file_route(true, true, OpenMode::NewTab),
            ColdFileRoute::NewWindow,
            "--new-window wins over the setting"
        );
        assert_eq!(
            cold_file_route(false, false, OpenMode::NewTab),
            ColdFileRoute::NewWindow,
            "nothing restored: the file window is the only one"
        );
    }

    #[test]
    fn cold_launch_new_tab_merges_into_restored_spec_and_activates() {
        let mut spec = one_tab_spec();
        let (merged, error) = merge_files_into_spec(
            &mut spec,
            vec![
                (PathBuf::from(r"C:\a.txt"), Ok(loaded_file("alpha"))),
                (PathBuf::from(r"C:\b.md"), Ok(loaded_file("beta"))),
            ],
        );
        assert_eq!(merged, 2);
        assert!(error.is_none());
        assert_eq!(spec.tabs.len(), 3);
        assert_eq!(spec.active, 2, "the last merged file is active");
        assert_eq!(spec.tabs[1].path.as_deref(), Some(Path::new(r"C:\a.txt")));
        assert_eq!(spec.tabs[2].text, "beta");
    }

    #[test]
    fn cold_launch_merge_summarizes_batch_errors() {
        let mut spec = one_tab_spec();
        let (merged, error) = merge_files_into_spec(
            &mut spec,
            vec![
                (PathBuf::from(r"C:\ok.txt"), Ok(loaded_file("ok"))),
                (
                    PathBuf::from(r"C:\missing.txt"),
                    Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "not found",
                    )),
                ),
                (
                    PathBuf::from(r"C:\locked.txt"),
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "denied",
                    )),
                ),
            ],
        );
        assert_eq!(merged, 1);
        assert_eq!(spec.tabs.len(), 2);
        let error = error.expect("errors summarized");
        assert!(error.contains("missing.txt"), "error: {error}");
        assert!(error.contains("(+1 more)"), "error: {error}");
    }

    #[cfg(windows)]
    #[test]
    fn relative_cli_paths_resolve_against_the_launching_cwd() {
        let cwd = Path::new(r"C:\work\project");
        let mut files = vec![
            PathBuf::from("notes.txt"),
            PathBuf::from(r"C:\abs\a.md"),
            PathBuf::from(r".\sub\b.rs"),
        ];
        absolutize_paths(cwd, &mut files);
        assert_eq!(files[0], PathBuf::from(r"C:\work\project\notes.txt"));
        assert_eq!(files[1], PathBuf::from(r"C:\abs\a.md"));
        assert_eq!(
            files[2],
            PathBuf::from(r"C:\work\project\.\sub\b.rs"),
            "no canonicalization: dot segments stay and nonexistent paths survive"
        );
    }

    #[test]
    fn double_dash_ends_option_parsing() {
        let cli = parse_cli_from(["--", "--foo.txt", "--new-window"].map(str::to_owned));
        assert_eq!(
            cli.files,
            vec![PathBuf::from("--foo.txt"), PathBuf::from("--new-window")]
        );
        assert!(!cli.new_window);
        let cli = parse_cli_from(["--new-window", "--", "--help"].map(str::to_owned));
        assert!(cli.new_window);
        assert_eq!(cli.files, vec![PathBuf::from("--help")]);
    }

    #[test]
    fn config_dir_does_not_swallow_a_following_flag() {
        let cli = parse_cli_from(["--config-dir", "--new-window"].map(str::to_owned));
        assert_eq!(cli.config_dir, None);
        assert!(cli.new_window);
        let cli = parse_cli_from(["--config-dir"].map(str::to_owned));
        assert_eq!(cli.config_dir, None);
        let cli = parse_cli_from(["--config-dir", r"C:\cfg", "a.txt"].map(str::to_owned));
        assert_eq!(cli.config_dir, Some(PathBuf::from(r"C:\cfg")));
        assert_eq!(cli.files, vec![PathBuf::from("a.txt")]);
        let cli = parse_cli_from([r"--config-dir=C:\cfg2"].map(str::to_owned));
        assert_eq!(cli.config_dir, Some(PathBuf::from(r"C:\cfg2")));
    }

    #[test]
    fn cli_file_launch_preserves_restore_warning_when_empty_windows_are_dropped() {
        let empty_tab = || TabInit {
            path: None,
            text: Rope::new(),
            saved_text: Rope::new(),
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        };
        let real_tab = TabInit {
            path: Some(PathBuf::from(r"C:\notes.txt")),
            text: Rope::from_str("hello"),
            saved_text: Rope::from_str("hello"),
            ..empty_tab()
        };

        // Case 1: window 0 (empty untitled, carrying warning) is dropped; window 1 stays
        // and must inherit the warning.
        let mut specs = vec![
            WindowSpec {
                tabs: vec![empty_tab()],
                active: 0,
                sidebar_collapsed: false,
                zoom: 1.0,
                bounds: None,
                maximized: false,
                initial_error: Some("Could not restore 1 unsaved tab snapshot.".to_owned()),
            },
            WindowSpec {
                tabs: vec![real_tab],
                active: 0,
                sidebar_collapsed: false,
                zoom: 1.0,
                bounds: None,
                maximized: false,
                initial_error: None,
            },
        ];
        let remaining = prune_empty_restored_specs(&mut specs, None);
        assert_eq!(specs.len(), 1);
        assert_eq!(
            specs[0].initial_error.as_deref(),
            Some("Could not restore 1 unsaved tab snapshot.")
        );
        assert!(remaining.is_none());

        // Case 2: only window is an empty untitled tab carrying the warning -> dropped;
        // warning is returned so the newly opened CLI file window displays it.
        let mut only_empty = vec![WindowSpec {
            tabs: vec![empty_tab()],
            active: 0,
            sidebar_collapsed: false,
            zoom: 1.0,
            bounds: None,
            maximized: false,
            initial_error: Some("Could not restore 1 unsaved tab snapshot.".to_owned()),
        }];
        let carried = prune_empty_restored_specs(&mut only_empty, None);
        assert!(only_empty.is_empty());
        assert_eq!(
            carried.as_deref(),
            Some("Could not restore 1 unsaved tab snapshot.")
        );
    }

    #[gpui::test]
    fn shift_backspace_deletes_in_editor_and_text_field(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        use scintilla_notepad::{session, ui};

        cx.update(bind_keys);
        let shared = ui::Shared::new(
            session::SessionStore::new(std::env::temp_dir()),
            session::Settings::default(),
            session::RecentState::default(),
            None,
            None,
        );
        let mut spec = ui::root_view::RootView::fresh_untitled_spec(&shared, None);
        spec.tabs[0].text = Rope::from_str("hello world");
        spec.tabs[0].saved_text = Rope::from_str("hello world");
        let (root, cx) = cx
            .add_window_view(|_window, cx| ui::root_view::RootView::new(cx, shared.clone(), spec));
        cx.update(|window, cx| {
            let fh = root.read(cx).focus_handle.clone();
            window.focus(&fh, cx);
            root.update(cx, |v, _| v.tabs[0].buffer.set_selection(6, 11));
        });
        cx.simulate_keystrokes("shift-backspace");
        assert_eq!(
            cx.read_entity(&root, |v, _| v.tabs[0].buffer.text()),
            "hello ",
            "shift-backspace must delete a highlighted word in the editor"
        );
        cx.simulate_keystrokes("shift-backspace");
        assert_eq!(
            cx.read_entity(&root, |v, _| v.tabs[0].buffer.text()),
            "hello",
            "shift-backspace must delete backward without a selection"
        );
        cx.simulate_keystrokes("alt-backspace");
        assert_eq!(
            cx.read_entity(&root, |v, _| v.tabs[0].buffer.text()),
            "hello ",
            "alt-backspace must undo in the editor"
        );

        // Same behaviour in a focused TextField (Find box).
        cx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_find(false, window, cx);
                v.find_field
                    .update(cx, |f, cx| f.set_text("needle", window, cx));
                let fh = v.find_field.read(cx).focus_handle_clone();
                window.focus(&fh, cx);
            });
        });
        cx.simulate_keystrokes("shift-backspace");
        assert_eq!(
            cx.read_entity(&root, |v, cx| v.find_field.read(cx).text().to_owned()),
            "needl",
            "shift-backspace must delete in TextField"
        );
        cx.simulate_keystrokes("alt-backspace");
        assert_eq!(
            cx.read_entity(&root, |v, cx| v.find_field.read(cx).text().to_owned()),
            "needle",
            "alt-backspace must undo in TextField"
        );
    }
}
