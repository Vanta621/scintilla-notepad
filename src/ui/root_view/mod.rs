//! Root window view: tabs, actions, file operations, session/IPC
//! plumbing. Rendering lives in `super::render`.

mod clipboard;
mod close;
mod find_goto;
mod printing;
mod scroll;
mod session_tick;
mod tab_menu;
mod tabs_io;
mod track_hold;
mod window_open;

pub(crate) use clipboard::{CopyIntent, Transfer};
pub use window_open::{
    open_app_window, open_app_window_with_tab, open_window_from_paths,
    open_window_from_paths_with_warning, quit_after_last_window,
};

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Font, FontStyle, FontWeight, Point,
    SharedString, Window, WindowHandle, prelude::*,
};

use ropey::Rope;

use crate::buffer::EditorBuffer;
use crate::cancel::CancelOnDrop;
use crate::file_io::{Encoding, LineEnding};
use crate::search::FindOptions;
use crate::spellcheck::SpellErrorInfo;
use crate::theme::Palette;

use super::SharedHandle;
use super::editor::{EditorCache, EditorLayout, ScrollbarAxis};
use super::settings::scrollbar::{SettingsScrollbarDrag, SettingsScrollbarTarget};
use super::text_field::TextField;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarDrag {
    pub axis: ScrollbarAxis,
    pub grab_offset_px: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoscrollTarget {
    Editor,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiddleAutoscroll {
    /// Which stage surface this autoscroll session drives.
    pub target: AutoscrollTarget,
    /// Window-space anchor point where middle-click started.
    pub anchor: Point<gpui::Pixels>,
    /// Latest window-space cursor position.
    pub cursor: Point<gpui::Pixels>,
    /// True once pointer moved past the deadzone while middle button was held
    /// (hold-to-pan exits on middle release; quick click locks until click/Esc).
    pub dragged: bool,
    /// Timestamp of last frame step for frame-rate-independent scroll speed.
    pub last_step: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarResizeDrag {
    pub start_width: f32,
    pub start_x: f32,
    pub prev_x: f32,
    pub armed_collapse: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabDropTarget {
    pub tab_id: u64,
    pub after: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SidebarDrag {
    Resize(SidebarResizeDrag),
    PullOpen,
}

/// What a [`CloseWalk`] is closing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseScope {
    /// Chosen tabs, each closed as soon as it is decided.
    Tabs { several: bool },
    /// The whole window: nothing goes until every tab is decided.
    Window,
}

/// A close being decided one unsaved tab at a time.
#[derive(Clone, Debug)]
pub struct CloseWalk {
    pub scope: CloseScope,
    /// Unsaved tabs not yet decided; the front one is asked about or saving.
    pub waiting: std::collections::VecDeque<u64>,
    /// Window close: tabs answered Don't Save, with the buffer version
    /// given up. They stay on screen until the window goes.
    pub discarded: Vec<(u64, u64)>,
}

/// One queued save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveRequest {
    pub tab_id: u64,
    /// Ask where to save even when the tab has a path.
    pub force_dialog: bool,
    /// The close walk is waiting on this one.
    pub closing: bool,
}

/// What closing a window must do to the persisted session. Pure
/// decision (see `decide_close`); the fourth variant keeps
/// "last window, remember off, clean" (clear) distinct from
/// "secondary window, clean" (touch nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Last window with remember-session on: persist silently, never prompt.
    CloseAndSaveSession,
    /// Last window with remember-session off and nothing unsaved: clear.
    CloseAndClearSession,
    /// Secondary window with nothing unsaved: close, touch no session.
    CloseWithoutSessionWrite,
    /// Show the Save / Don't Save / Cancel modal.
    PromptSave,
}

/// Notepad-accurate close decision. `window_count` is
/// `cx.windows().len()` in the single owning process (secondary
/// launches forward over IPC and exit, so every Scintilla window is
/// counted) and includes the window being closed.
pub fn decide_close(window_count: usize, remember_session: bool, has_unsaved: bool) -> CloseAction {
    if window_count > 1 {
        return if has_unsaved {
            CloseAction::PromptSave
        } else {
            CloseAction::CloseWithoutSessionWrite
        };
    }
    if remember_session {
        CloseAction::CloseAndSaveSession
    } else if has_unsaved {
        CloseAction::PromptSave
    } else {
        CloseAction::CloseAndClearSession
    }
}

pub(super) struct SaveJob {
    pub(super) tab_id: u64,
    pub(super) path: PathBuf,
    pub(super) text: Rope,
    /// Buffer version `text` was taken at.
    pub(super) version: u64,
    pub(super) encoding: Encoding,
    pub(super) eol: LineEnding,
}

/// A queued save paused because its target changed on disk since this
/// tab last loaded or saved it. The user picks Overwrite, Reload or
/// Save As; nothing is written while this is pending.
#[derive(Clone)]
pub struct SaveConflict {
    pub tab_id: u64,
    pub path: PathBuf,
}

pub(super) struct SaveOutcome {
    pub(super) tab_id: u64,
    pub(super) path: PathBuf,
    pub(super) version: u64,
    pub(super) encoding: Encoding,
    pub(super) eol: LineEnding,
    pub(super) result: Result<(Option<SystemTime>, u64), String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Editor,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    File,
    Edit,
    View,
}

impl MenuKind {
    /// Index into `RootView::menu_button_bounds`.
    pub fn idx(self) -> usize {
        match self {
            MenuKind::File => 0,
            MenuKind::Edit => 1,
            MenuKind::View => 2,
        }
    }
}

/// Identity of every dismissible overlay, so an outside-click close and
/// the trigger's own click can be told apart in the same mouse press.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OverlayId {
    Menu(MenuKind),
    FontPopover,
    StylePopover,
    LanguagePopover,
    StatusEncoding,
    StatusEol,
}

/// Status-bar items that open a small chooser above themselves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StatusMenuKind {
    Encoding,
    Eol,
}

impl StatusMenuKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Encoding => "status-encoding",
            Self::Eol => "status-eol",
        }
    }

    pub fn overlay_id(self) -> OverlayId {
        match self {
            Self::Encoding => OverlayId::StatusEncoding,
            Self::Eol => OverlayId::StatusEol,
        }
    }
}

/// Field to focus once a just-opened find/goto popover has mounted
/// and registered its text-input handler. Set on open, consumed by
/// the tick loop's post-mount focus pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PendingFieldFocus {
    Find,
    Goto,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsPopover {
    Font,
    Style,
    Language,
}

pub enum Banner {
    Error(String),
    ExternalChanged { path: PathBuf },
}

/// The misspelled word a context menu was opened on. The tab id and
/// buffer version pin the char range, so a click can never apply stale
/// offsets after a tab switch or an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpellTarget {
    pub tab_id: u64,
    pub buffer_rev: u64,
    pub char_range: (usize, usize),
}

pub struct ContextMenu {
    pub pos: Point<gpui::Pixels>,
    pub suggestions: Vec<String>,
    pub spell_target: Option<SpellTarget>,
    pub word: String,
    pub misspelled: bool,
    pub issue_kind: crate::spellcheck::SpellIssueKind,
    pub issue_action: crate::spellcheck::CorrectiveAction,
    /// True when opened by left-clicking a flagged word (shows only the
    /// Windows-style spell suggestion popover, without Cut/Copy/Paste, and
    /// dismisses automatically on typing).
    pub spell_only: bool,
}

/// Right-click menu of one tab, in whichever strip it was opened from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabContextMenu {
    pub tab_id: u64,
    pub pos: Point<gpui::Pixels>,
    pub is_sidebar: bool,
}

/// Asks where to save, given a proposed name; `None` when the user cancels.
/// A field so tests never open the system dialog.
pub(crate) type SaveDialog = std::rc::Rc<dyn Fn(&str) -> Option<PathBuf>>;

pub struct TabInit {
    pub path: Option<PathBuf>,
    pub text: Rope,
    pub saved_text: Rope,
    pub encoding: Encoding,
    pub eol: LineEnding,
    pub saved_encoding: Encoding,
    pub saved_eol: LineEnding,
    pub cursor: usize,
    pub scroll_line: usize,
    pub disk_modified: Option<SystemTime>,
    pub disk_len: u64,
}

pub struct WindowSpec {
    pub tabs: Vec<TabInit>,
    pub active: usize,
    pub sidebar_collapsed: bool,
    pub zoom: f32,
    pub bounds: Option<Bounds<gpui::Pixels>>,
    pub maximized: bool,
    pub initial_error: Option<String>,
}

impl WindowSpec {
    /// Append a file loaded from disk as a tab and activate it. Used
    /// when a cold CLI launch merges into a restored window
    /// ("Open in new tab").
    pub fn push_loaded_file(&mut self, path: PathBuf, loaded: crate::file_io::LoadedFile) {
        self.tabs.push(RootView::tab_init_from_loaded(path, loaded));
        self.active = self.tabs.len() - 1;
    }
}

pub struct Tab {
    pub id: u64,
    pub buffer: EditorBuffer,
    pub path: Option<PathBuf>,
    pub encoding: Encoding,
    pub eol: LineEnding,
    /// Buffer version id at last save/load; dirty is version
    /// mismatch (O(1)), except the pristine-empty-untitled case.
    pub saved_version: u64,
    /// Background word count of a large document, while it runs.
    pub word_job: Option<CancelOnDrop>,
    pub saved_encoding: Encoding,
    pub saved_eol: LineEnding,
    pub disk_modified: Option<SystemTime>,
    pub disk_len: u64,
    /// First visible display line (see `buffer::display_lines`).
    pub scroll_line: usize,
    /// Visual rows to skip from the first segment of `scroll_line`
    /// (word-wrap scrolling inside one logical line).
    pub scroll_row_skip: usize,
    /// Sub-row vertical pixel offset in `[0.0, line_height)` for smooth
    /// trackpad/wheel scrolling.
    pub scroll_y_px: f32,
    pub scroll_x: f32,
    pub rev: u64,
    pub dirty: bool,
    /// In-memory cache of the derived untitled display title keyed on
    /// `buffer.version()`. Never persisted in the session manifest.
    untitled_display_title_cache: RefCell<Option<(u64, Option<SharedString>)>>,
    pub spell_rev: u64,
    pub spell_infos: Vec<SpellErrorInfo>,
    /// Document char ranges + issue kind for underlining (filled from spell_infos).
    pub spell_errors: Vec<(usize, usize, crate::spellcheck::SpellIssueKind)>,
    pub spell_gen: u64,
    pub spell_base_utf16: usize,
    pub find_matches: Vec<(usize, usize)>,
    pub find_current: Option<usize>,
    pub find_rev: u64,
}

impl Tab {
    fn derived_untitled_display_title(&self) -> Option<SharedString> {
        let version = self.buffer.version();
        if let Some((cached_version, title)) = self.untitled_display_title_cache.borrow().as_ref()
            && *cached_version == version
        {
            return title.clone();
        }
        let derived = self.buffer.untitled_display_title().map(SharedString::from);
        *self.untitled_display_title_cache.borrow_mut() = Some((version, derived.clone()));
        derived
    }

    pub fn display_name(&self) -> SharedString {
        if let Some(p) = &self.path {
            p.file_name()
                .map(|n| SharedString::from(n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| SharedString::new_static("Untitled"))
        } else {
            self.derived_untitled_display_title()
                .unwrap_or_else(|| SharedString::new_static("Untitled"))
        }
    }

    /// Default filename for the Save As dialog: saved tabs keep their actual
    /// filename; untitled tabs with a filename-safe derived stem pre-fill
    /// `<stem>.txt`; otherwise keep the existing "Untitled" default.
    pub fn save_dialog_filename(&self) -> String {
        if self.path.is_some() {
            return self.display_name().to_string();
        }
        match self.buffer.untitled_save_filename() {
            Some(stem) => format!("{stem}.txt"),
            None => "Untitled".to_owned(),
        }
    }

    /// Whether this tab holds unsaved work. An untitled tab with an
    /// empty buffer (never typed, or typed then emptied) has nothing
    /// to save, even if its EOL was toggled; any text in an untitled
    /// tab, or a modified saved file, counts.
    pub fn has_unsaved_changes(&self) -> bool {
        if self.path.is_none() && self.buffer.is_empty() {
            return false;
        }
        self.buffer.version() != self.saved_version
            || self.encoding != self.saved_encoding
            || self.eol != self.saved_eol
    }

    pub fn refresh_dirty(&mut self) {
        self.dirty = self.has_unsaved_changes();
    }
}

pub struct RootView {
    pub shared: SharedHandle,
    pub focus_handle: FocusHandle,
    pub tabs: Vec<Tab>,
    /// Snapshots of closed tabs for Ctrl+Shift+T (most recent last).
    pub closed_tabs: Vec<TabInit>,
    pub active: usize,
    pub sidebar_collapsed: bool,
    pub sidebar_width: f32,
    pub sidebar_drag: Option<SidebarDrag>,
    pub tab_strip_bounds: Option<Bounds<gpui::Pixels>>,
    /// Insertion line indicator target while dragging a tab inside this window.
    pub tab_drop_target: Option<TabDropTarget>,
    pub font_size_slider_bounds: Option<Bounds<gpui::Pixels>>,
    pub font_size_dragging: bool,
    pub settings_scrollbar_bounds: [Option<Bounds<gpui::Pixels>>; SettingsScrollbarTarget::COUNT],
    pub settings_scrollbar_drag: Option<SettingsScrollbarDrag>,
    pub settings_scrollbar_hover: Option<SettingsScrollbarTarget>,
    /// Two-step inline confirmation for "Reset all settings".
    pub settings_reset_armed: bool,
    /// A large paste being read in the background.
    pub(crate) paste_job: Option<clipboard::PasteJob>,
    paste_serial: u64,
    /// The clipboard note last drawn, so the tick redraws only on change.
    shown_activity: Option<Transfer>,
    pub always_on_top: bool,
    pub zoom: f32,
    pub stage: Stage,
    pub open_menu: Option<MenuKind>,
    pub recent_sub_open: bool,
    /// Set when an outside-click handler closed an overlay during the
    /// press; the trigger's click (or middle-click autoscroll) consumes it
    /// only for the matching button and press position, and mouse-up clears it.
    pub overlay_out_close: Option<(OverlayId, gpui::MouseButton, Point<gpui::Pixels>)>,
    pub settings_popover: Option<SettingsPopover>,
    pub license_open: bool,
    pub find_open: bool,
    pub replace_open: bool,
    pub goto_open: bool,
    pub find_opts: FindOptions,
    pub find_field: Entity<TextField>,
    pub replace_field: Entity<TextField>,
    pub goto_field: Entity<TextField>,
    pub find_cached_query: String,
    pub palette: Palette,
    pub layout: Option<EditorLayout>,
    pub editor_cache: RefCell<EditorCache>,
    pub is_selecting: bool,
    pub drag_autoscroll_animating: bool,
    pub drag_autoscroll_last_step: Option<Instant>,
    pub drag_autoscroll_edge_since: Option<Instant>,
    /// System caret blink half-period (`None` = steady caret).
    pub(crate) caret_blink_period: Option<std::time::Duration>,
    pub(crate) caret_blink_since: Instant,
    pub(crate) caret_blink_anchor: (u64, u64, usize, (usize, usize), bool),
    pub(crate) caret_visible: bool,
    pub scrollbar_drag: Option<ScrollbarDrag>,
    /// The pointer is over this bar's strip (not necessarily on its thumb).
    pub scrollbar_hover: Option<ScrollbarAxis>,
    /// The button is held on a scrollbar track, paging.
    pub(crate) track_hold: Option<track_hold::TrackHold>,
    pub middle_autoscroll: Option<MiddleAutoscroll>,
    pub middle_autoscroll_animating: bool,
    /// Word range selected by a double-click, while dragging extends
    /// it word-wise. Cleared on mouse-up.
    pub drag_word: Option<(usize, usize)>,
    pub banner: Option<Banner>,
    pub context_menu: Option<ContextMenu>,
    pub tab_menu: Option<TabContextMenu>,
    pub(crate) save_dialog: SaveDialog,
    /// The next Save As dialog waits for the frame that shows its tab.
    pub(crate) save_waits_for_paint: bool,
    pub force_close: bool,
    pub session_dirty_at: Option<Instant>,
    /// First time the session became dirty since the last save, so nonstop
    /// typing cannot defer autosave past `SNAPSHOT_MAX_IDLE_WAIT`.
    pub session_first_dirty_at: Option<Instant>,
    /// Earliest time to retry after a failed background session save.
    pub session_retry_after: Option<Instant>,
    /// When the session cache was last written from this window.
    pub session_saved_at: Option<Instant>,
    pub next_external_check: Instant,
    pub external_reload_in_flight: bool,
    pub bounds_rect: Option<[f32; 4]>,
    pub maximized: bool,
    pub pending_suggest_word: Option<String>,
    pub window_handle: Option<WindowHandle<RootView>>,
    /// Raw OS window handle (Win32 HWND) captured on open for Z-order
    /// cross-window tab drop hit-testing without borrowing other windows.
    pub hwnd_raw: Option<isize>,
    pub tabs_scroll_handle: gpui::ScrollHandle,
    /// Target offset for smooth tab-strip / sidebar scrolling.
    pub(crate) tabs_scroll_target: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) tabs_scroll_animating: bool,
    /// Temporary trailing spacer in the sidebar tab list that absorbs the
    /// height of closed tabs while the pointer stays in the sidebar, so
    /// closing a tab near the bottom never clamps `offset.y` upward and
    /// shifts the tab above into the cursor.
    pub(crate) sidebar_close_pad: f32,
    /// OS light/dark appearance of this window; `ThemeKind::System`
    /// resolves against it and the observer below keeps it current.
    pub appearance: gpui::WindowAppearance,
    /// Shared generation counter bumped by `AccentWatcher` on Windows accent
    /// registry changes; checked lock-free on each tick.
    pub(crate) accent_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) seen_accent_gen: u64,
    _appearance_sub: Option<gpui::Subscription>,
    /// Closes transient menus when the window loses activation.
    _activation_sub: Option<gpui::Subscription>,
    /// Which status-bar chooser (encoding / line ending) is open.
    pub status_menu: Option<StatusMenuKind>,
    pub status_encoding_bounds: Option<Bounds<gpui::Pixels>>,
    pub status_eol_bounds: Option<Bounds<gpui::Pixels>>,
    pub settings_scroll_handle: gpui::ScrollHandle,
    pub font_list_scroll_handle: gpui::ScrollHandle,
    pub lang_list_scroll_handle: gpui::ScrollHandle,
    /// Painted bounds of the Font Family/Style rows, captured each frame
    /// so their popovers attach beneath the trigger instead of the window
    /// origin.
    pub font_family_row_bounds: Option<Bounds<gpui::Pixels>>,
    pub font_style_row_bounds: Option<Bounds<gpui::Pixels>>,
    pub spell_language_row_bounds: Option<Bounds<gpui::Pixels>>,
    /// One-shot: scroll the selected family into view the first frame the
    /// Family popover is open.
    pub font_popover_scrolled: bool,
    pub license_scroll_handle: gpui::ScrollHandle,
    pub context_menu_scroll_handle: gpui::ScrollHandle,
    /// Painted bounds of the File/Edit/View buttons, captured by a
    /// bounds-canvas each frame; the open menu attaches to these.
    pub menu_button_bounds: [Option<Bounds<gpui::Pixels>>; 3],
    /// Painted bounds of the Recent Files submenu row, captured the
    /// same way; the submenu attaches to these.
    pub recent_row_bounds: Option<Bounds<gpui::Pixels>>,
    pub save_queue: std::collections::VecDeque<SaveRequest>,
    pub save_in_flight: bool,
    /// Closing tabs or the window, one unsaved tab at a time.
    pub close_walk: Option<CloseWalk>,
    pub(super) save_batch_errors: Vec<String>,
    /// Set while a save waits for the external-change decision.
    pub pending_save_conflict: Option<SaveConflict>,
    /// Tab id the user answered Overwrite for, so its queued save skips
    /// the on-disk check exactly once.
    pub save_conflict_confirmed: Option<u64>,
    /// The queued save whose conflict prompt asked for a reload; the
    /// queue resumes when the load lands.
    pub(crate) reload_for: Option<SaveRequest>,
    /// Re-entrancy guard: one print/page-setup dialog per window at a
    /// time (the dialog is modal to this window).
    pub print_dialog_open: bool,
    /// Worker result channel, drained by the 50 ms tick.
    pub print_rx: Option<std::sync::mpsc::Receiver<crate::printing::PrintTaskResult>>,
    /// In-app confirm modal target; `Some` while the modal is shown and
    /// doubles as the re-entrancy guard for close requests.
    pub pending_confirm: Option<u64>,
    pub confirm_focus: FocusHandle,
    /// Background search in progress; replacing it cancels the old one.
    pub find_job: Option<find_goto::FindJob>,
    pub find_generation: u64,
    /// Step or replace waiting for that search to finish.
    pub pending_find: Option<find_goto::PendingFind>,
    pub replace_all_job: Option<CancelOnDrop>,
    pub screenshot_done: bool,
    pub pending_field_focus: Option<PendingFieldFocus>,
    /// Kept alive so query changes on the find field trigger an
    /// immediate recompute instead of waiting for the tick poll.
    pub _field_observers: Vec<gpui::Subscription>,
    /// Last known pointer position, for drag-select edge auto-scroll.
    pub pointer_pos: Option<Point<gpui::Pixels>>,
}

impl RootView {
    pub fn new(cx: &mut Context<Self>, shared: SharedHandle, spec: WindowSpec) -> Self {
        let mut tabs = Vec::new();
        let base_id = {
            let mut s = crate::ui::lock_shared(&shared);
            let base = s.next_tab_id;
            s.next_tab_id += spec.tabs.len().max(1) as u64;
            base
        };
        for (offset, init) in spec.tabs.into_iter().enumerate() {
            tabs.push(Self::build_tab(base_id + offset as u64, init));
        }
        Self::new_with_live_tabs(
            cx,
            shared,
            tabs,
            spec.active,
            spec.sidebar_collapsed,
            spec.zoom,
            spec.bounds,
            spec.maximized,
            spec.initial_error,
        )
    }

    /// Construct a `RootView` directly from already-live `Tab` values (used
    /// when detaching a tab into a new window: zero-copy, preserving full
    /// `EditorBuffer`, undo history, dirty state, and scroll position).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_live_tabs(
        cx: &mut Context<Self>,
        shared: SharedHandle,
        mut tabs: Vec<Tab>,
        active: usize,
        sidebar_collapsed: bool,
        zoom: f32,
        bounds: Option<Bounds<gpui::Pixels>>,
        maximized: bool,
        initial_error: Option<String>,
    ) -> Self {
        let (settings, accent_generation) = {
            let s = crate::ui::lock_shared(&shared);
            (
                s.settings.clone(),
                std::sync::Arc::clone(&s.accent_generation),
            )
        };
        let seen_accent_gen = accent_generation.load(std::sync::atomic::Ordering::Acquire);
        if tabs.is_empty() {
            tabs.push(Self::make_untitled_tab(&shared));
        }
        let active = active.min(tabs.len() - 1);
        let banner = initial_error.map(Banner::Error);
        let find_field = cx.new(|cx| TextField::new(cx.focus_handle(), "Find"));
        let replace_field = cx.new(|cx| TextField::new(cx.focus_handle(), "Replace"));
        let goto_field = cx.new(|cx| TextField::new(cx.focus_handle(), "Line"));
        goto_field.update(cx, |f, _cx| f.set_numeric_only(true));
        let find_observer = cx.observe(&find_field, |view, _field, cx| {
            cx.notify();
            if view.find_open || view.replace_open {
                view.maybe_recompute_find_async(cx);
            }
        });
        let replace_observer = cx.observe(&replace_field, |_view, _field, cx| {
            cx.notify();
        });
        let goto_observer = cx.observe(&goto_field, |_view, _field, cx| {
            cx.notify();
        });
        let view = Self {
            shared,
            focus_handle: cx.focus_handle(),
            confirm_focus: cx.focus_handle(),
            tabs,
            closed_tabs: Vec::new(),
            active,
            sidebar_collapsed,
            sidebar_width: settings.sidebar_width.clamp(
                crate::session::SIDEBAR_WIDTH_MIN,
                crate::session::SIDEBAR_WIDTH_MAX,
            ),
            sidebar_drag: None,
            tab_strip_bounds: None,
            tab_drop_target: None,
            font_size_slider_bounds: None,
            font_size_dragging: false,
            settings_scrollbar_bounds: [None; SettingsScrollbarTarget::COUNT],
            settings_scrollbar_drag: None,
            settings_scrollbar_hover: None,
            settings_reset_armed: false,
            paste_job: None,
            paste_serial: 0,
            shown_activity: None,
            always_on_top: false,
            zoom: zoom.clamp(0.5, 4.0),
            stage: Stage::Editor,
            open_menu: None,
            recent_sub_open: false,
            overlay_out_close: None,
            settings_popover: None,
            license_open: false,
            find_open: false,
            replace_open: false,
            goto_open: false,
            find_opts: FindOptions {
                wrap_around: true,
                ..Default::default()
            },
            find_field,
            replace_field,
            goto_field,
            find_cached_query: String::new(),
            palette: Palette::for_settings(
                settings.theme_style,
                settings.theme,
                gpui::WindowAppearance::default(),
            ),
            layout: None,
            editor_cache: RefCell::new(EditorCache::default()),
            is_selecting: false,
            drag_autoscroll_animating: false,
            drag_autoscroll_last_step: None,
            drag_autoscroll_edge_since: None,
            caret_blink_period: crate::ui::editor::system_caret_blink_period(),
            caret_blink_since: Instant::now(),
            caret_blink_anchor: (0, 0, 0, (0, 0), false),
            caret_visible: true,
            scrollbar_drag: None,
            scrollbar_hover: None,
            track_hold: None,
            middle_autoscroll: None,
            middle_autoscroll_animating: false,
            drag_word: None,
            banner,
            context_menu: None,
            tab_menu: None,
            save_dialog: std::rc::Rc::new(tabs_io::system_save_dialog),
            save_waits_for_paint: false,
            force_close: false,
            session_dirty_at: None,
            session_first_dirty_at: None,
            session_retry_after: None,
            session_saved_at: None,
            next_external_check: Instant::now(),
            external_reload_in_flight: false,
            bounds_rect: bounds.map(|b| {
                [
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                ]
            }),
            maximized,
            pending_suggest_word: None,
            window_handle: None,
            hwnd_raw: None,
            tabs_scroll_handle: gpui::ScrollHandle::new(),
            tabs_scroll_target: None,
            tabs_scroll_animating: false,
            sidebar_close_pad: 0.0,
            appearance: gpui::WindowAppearance::default(),
            accent_generation,
            seen_accent_gen,
            _appearance_sub: None,
            _activation_sub: None,
            status_menu: None,
            status_encoding_bounds: None,
            status_eol_bounds: None,
            settings_scroll_handle: gpui::ScrollHandle::new(),
            font_list_scroll_handle: gpui::ScrollHandle::new(),
            lang_list_scroll_handle: gpui::ScrollHandle::new(),
            font_family_row_bounds: None,
            font_style_row_bounds: None,
            spell_language_row_bounds: None,
            font_popover_scrolled: false,
            license_scroll_handle: gpui::ScrollHandle::new(),
            context_menu_scroll_handle: gpui::ScrollHandle::new(),
            menu_button_bounds: [None; 3],
            recent_row_bounds: None,
            save_queue: std::collections::VecDeque::new(),
            save_in_flight: false,
            close_walk: None,
            save_batch_errors: Vec::new(),
            pending_save_conflict: None,
            save_conflict_confirmed: None,
            reload_for: None,
            print_dialog_open: false,
            print_rx: None,
            pending_confirm: None,
            find_job: None,
            find_generation: 0,
            pending_find: None,
            replace_all_job: None,
            screenshot_done: false,
            pending_field_focus: None,
            _field_observers: vec![find_observer, replace_observer, goto_observer],
            pointer_pos: None,
        };
        // Restore the remembered tab visibly even when it sits far down
        // the list: the handle keeps this request until the strip lays
        // the item out on its first prepaint.
        view.tabs_scroll_handle.scroll_to_item(active);
        view
    }

    pub(super) fn build_tab(id: u64, init: TabInit) -> Tab {
        // A freshly loaded file shares one rope for both, so only a
        // restored tab pays for the comparison.
        let clean = init.saved_text.is_instance(&init.text) || init.saved_text == init.text;
        let mut buffer = EditorBuffer::from_rope(init.text);
        buffer.collapse(init.cursor);
        // The saved baseline is the loaded/saved content, not the
        // initial buffer: a restored untitled tab (saved_text="")
        // holding snapshot text must read dirty even before any
        // edit, exactly as the old text comparison did. u64::MAX
        // can never be allocated by alloc_version in a session.
        let saved_version = if clean { buffer.version() } else { u64::MAX };
        let mut tab = Tab {
            id,
            buffer,
            path: init.path,
            encoding: init.encoding,
            eol: init.eol,
            saved_version,
            word_job: None,
            saved_encoding: init.saved_encoding,
            saved_eol: init.saved_eol,
            disk_modified: init.disk_modified,
            disk_len: init.disk_len,
            scroll_line: init.scroll_line,
            scroll_row_skip: 0,
            scroll_y_px: 0.0,
            scroll_x: 0.0,
            rev: 0,
            dirty: false,
            untitled_display_title_cache: RefCell::new(None),
            spell_rev: u64::MAX,
            spell_infos: Vec::new(),
            spell_errors: Vec::new(),
            spell_gen: 0,
            spell_base_utf16: 0,
            find_matches: Vec::new(),
            find_current: None,
            find_rev: u64::MAX,
        };
        tab.refresh_dirty();
        tab
    }

    pub(super) fn make_untitled_tab(shared: &SharedHandle) -> Tab {
        let (id, encoding, eol) = {
            let mut s = crate::ui::lock_shared(shared);
            let id = s.next_tab_id;
            s.next_tab_id += 1;
            (id, s.settings.default_encoding, s.settings.default_eol)
        };
        Self::build_tab(
            id,
            TabInit {
                path: None,
                text: Rope::new(),
                saved_text: Rope::new(),
                encoding,
                eol,
                saved_encoding: encoding,
                saved_eol: eol,
                cursor: 0,
                scroll_line: 0,
                disk_modified: None,
                disk_len: 0,
            },
        )
    }

    pub fn fresh_untitled_spec(shared: &SharedHandle, cx: Option<&App>) -> WindowSpec {
        let (bounds, maximized) = cx.map_or((None, false), |cx| {
            window_open::last_window_bounds(shared, cx)
        });
        let (encoding, eol) = {
            let s = crate::ui::lock_shared(shared);
            (s.settings.default_encoding, s.settings.default_eol)
        };
        WindowSpec {
            tabs: vec![TabInit {
                path: None,
                text: Rope::new(),
                saved_text: Rope::new(),
                encoding,
                eol,
                saved_encoding: encoding,
                saved_eol: eol,
                cursor: 0,
                scroll_line: 0,
                disk_modified: None,
                disk_len: 0,
            }],
            active: 0,
            sidebar_collapsed: false,
            zoom: 1.0,
            bounds,
            maximized,
            initial_error: None,
        }
        .with_shared_counter(shared)
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    /// Make `index` active, keep it visible in whichever tab surface is
    /// rendered, and persist the selection. Callers that may not change
    /// the active tab guard on `self.active` first.
    pub(crate) fn set_active_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        // The menu's spell target belongs to the tab that was active
        // when it opened; a switch (keyboard included) invalidates it.
        self.context_menu = None;
        self.tab_menu = None;
        self.scroll_active_tab_into_view();
        self.mark_session_dirty();
        cx.notify();
    }

    /// The live char range of a context-menu spell target, only when it
    /// still refers to the active tab at the same buffer version.
    pub(crate) fn live_spell_target(&self, target: SpellTarget) -> Option<(usize, usize)> {
        let tab = self.active_tab()?;
        (tab.id == target.tab_id && tab.buffer.version() == target.buffer_rev)
            .then_some(target.char_range)
    }

    /// Select All only has something to act on when the buffer is not empty.
    pub(crate) fn select_all_enabled(tab: Option<&Tab>) -> bool {
        tab.is_some_and(|t| !t.buffer.is_empty())
    }

    /// Ask the tab strips to bring the active tab into view on the next
    /// prepaint. `ScrollHandle::scroll_to_item` scrolls minimally, so an
    /// already visible item does not move (manual scrolling is not
    /// fought when the active tab did not change).
    pub(crate) fn scroll_active_tab_into_view(&self) {
        self.tabs_scroll_handle.scroll_to_item(self.active);
    }

    /// Smoothly animate the top tab strip (horizontal) or sidebar tab list
    /// (vertical) toward a new scroll target using vsync-locked exponential
    /// easing via `window.on_next_frame`.
    pub(crate) fn smooth_scroll_tabs(
        &mut self,
        delta_x: gpui::Pixels,
        delta_y: gpui::Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.tabs_scroll_handle.offset();
        let max = self.tabs_scroll_handle.max_offset();
        let base = self.tabs_scroll_target.unwrap_or(cur);
        let next = gpui::point(
            (base.x + delta_x).clamp(-max.x, gpui::px(0.0)),
            (base.y + delta_y).clamp(-max.y, gpui::px(0.0)),
        );
        if f32::from(next.x - cur.x).abs() < 0.25 && f32::from(next.y - cur.y).abs() < 0.25 {
            self.tabs_scroll_target = None;
            return;
        }
        self.tabs_scroll_target = Some(next);
        if !self.tabs_scroll_animating {
            self.tabs_scroll_animating = true;
            self.schedule_tabs_scroll_frame(window, cx);
        }
    }

    fn schedule_tabs_scroll_frame(&self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let Some(entity) = weak.upgrade() else {
                return;
            };
            let keep_going = entity.update(cx, |v, cx| {
                let Some(target) = v.tabs_scroll_target else {
                    v.tabs_scroll_animating = false;
                    return false;
                };
                let cur = v.tabs_scroll_handle.offset();
                let max = v.tabs_scroll_handle.max_offset();
                let clamped = gpui::point(
                    target.x.clamp(-max.x, gpui::px(0.0)),
                    target.y.clamp(-max.y, gpui::px(0.0)),
                );
                let dx = f32::from(clamped.x - cur.x);
                let dy = f32::from(clamped.y - cur.y);
                if dx.abs() < 0.5 && dy.abs() < 0.5 {
                    v.tabs_scroll_handle.set_offset(clamped);
                    v.tabs_scroll_target = None;
                    v.tabs_scroll_animating = false;
                    cx.notify();
                    return false;
                }
                let next = gpui::point(cur.x + gpui::px(dx * 0.22), cur.y + gpui::px(dy * 0.22));
                v.tabs_scroll_handle.set_offset(next);
                cx.notify();
                true
            });
            if keep_going {
                entity.update(cx, |v, cx| v.schedule_tabs_scroll_frame(window, cx));
            }
        });
    }

    pub fn settings(&self) -> crate::session::Settings {
        crate::ui::lock_shared(&self.shared).settings.clone()
    }

    pub fn line_numbers(&self) -> bool {
        self.settings().line_numbers
    }

    pub fn highlight_current_line(&self) -> bool {
        self.settings().highlight_current_line
    }

    pub fn toggle_always_on_top(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.always_on_top = !self.always_on_top;
        set_window_topmost(window, self.always_on_top);
        cx.notify();
    }

    /// Recompute this window's palette from shared settings and its own
    /// OS appearance (which decides `ThemeKind::System`).
    pub(crate) fn refresh_palette(&mut self) {
        let settings = self.settings();
        self.palette = Palette::for_settings(settings.theme_style, settings.theme, self.appearance);
    }

    pub(crate) fn sync_palette(&mut self, cx: &mut Context<Self>) {
        self.refresh_palette();
        cx.notify();
    }

    /// Track the OS light/dark switch while the theme follows the system.
    pub(crate) fn sync_system_appearance(
        &mut self,
        appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        if self.appearance == appearance {
            return;
        }
        self.appearance = appearance;
        if self.settings().theme == crate::theme::ThemeKind::System {
            self.sync_palette(cx);
        }
    }

    pub fn word_wrap(&self) -> bool {
        self.settings().word_wrap
    }

    pub fn font_size_px(&self) -> f32 {
        crate::session::font_size_px(self.settings().font_size, self.zoom)
    }

    pub fn editor_font(&self) -> Font {
        let s = self.settings();
        let bold = s.font_style.contains("Bold");
        let italic = s.font_style.contains("Italic");
        Font {
            family: SharedString::from(s.font_family),
            features: Default::default(),
            fallbacks: None,
            weight: if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }

    pub(crate) fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut crate::session::Settings),
    ) {
        let my_id = cx.entity_id();
        let roots = {
            let mut s = crate::ui::lock_shared(&self.shared);
            f(&mut s.settings);
            s.roots.clone()
        };
        self.refresh_palette();
        // Persist settings asynchronously and serialize writes so toggles
        // never stall the UI thread on disk I/O. Failures surface in the
        // same banner as file and print errors.
        static SETTINGS_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let shared = self.shared.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    let _guard = crate::session::lock_recovering(&SETTINGS_WRITE_LOCK);
                    let (store, settings) = {
                        let s = crate::ui::lock_shared(&shared);
                        (s.store.clone(), s.settings.clone())
                    };
                    store.save_settings(&settings)
                })
                .await;
            if let Err(e) = result {
                async_cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |v, cx| {
                            v.banner = Some(Banner::Error(format!("Could not save settings: {e}")));
                            cx.notify();
                        });
                    }
                });
            }
        })
        .detach();
        for weak in roots {
            if weak.entity_id() == my_id {
                continue;
            }
            // Each window resolves `System` against its own display's
            // appearance, so the shared settings are re-read per view.
            let _ = weak.update(cx, |other, other_cx| {
                other.sync_palette(other_cx);
            });
        }
    }

    pub(crate) fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_wrap = !self.settings().word_wrap;
        let keep_caret = self.is_caret_visible_in_layout();
        self.update_settings(cx, |s| s.word_wrap = new_wrap);
        self.adjust_scroll_for_wrap_toggle(new_wrap);
        if keep_caret {
            self.reveal_caret(window, cx);
        }
        cx.notify();
    }

    pub(super) fn add_recent(&self, cx: &mut Context<Self>, path: &Path) {
        let (store, recent) = {
            let mut s = crate::ui::lock_shared(&self.shared);
            if !s.settings.recent_enabled {
                return;
            }
            s.recent.push(path, 10);
            (s.store.clone(), s.recent.clone())
        };
        let generation = store.claim_recent_generation();
        cx.background_executor()
            .spawn(async move {
                let _ = store.save_recent_generation(generation, &recent);
            })
            .detach();
    }

    pub(crate) fn mark_session_dirty(&mut self) {
        let now = Instant::now();
        self.session_first_dirty_at.get_or_insert(now);
        self.session_dirty_at = Some(now);
    }

    pub(crate) fn set_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(0.5, 4.0);
        self.reset_scroll_row_skip();
        self.clamp_scroll(Some(window), cx);
        self.mark_session_dirty();
        cx.notify();
    }

    pub fn overlay_click_consumed(&mut self, id: OverlayId, e: &gpui::ClickEvent) -> bool {
        if let gpui::ClickEvent::Mouse(m) = e
            && self.overlay_out_close == Some((id, m.down.button, m.down.position))
        {
            self.overlay_out_close = None;
            return true;
        }
        self.overlay_out_close = None;
        false
    }

    /// Single guard for document-mutating edit commands: blocked
    /// while the confirm modal, a menu, or the context menu is up,
    /// or outside the editor stage. Menu-item clicks clear their
    /// overlay before dispatching, so they pass this guard.
    pub(crate) fn has_blocking_context_menu(&self) -> bool {
        self.tab_menu.is_some() || self.context_menu.as_ref().is_some_and(|m| !m.spell_only)
    }

    pub(crate) fn edit_blocked(&self) -> bool {
        self.pending_confirm.is_some()
            || self.open_menu.is_some()
            || self.has_blocking_context_menu()
            || self.stage != Stage::Editor
    }

    pub fn restore_editor_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The confirm dialog keeps the focus it took, so Enter still answers it.
        if self.pending_confirm.is_none()
            && self.stage == Stage::Editor
            && !self.find_open
            && !self.goto_open
        {
            let fh = self.focus_handle.clone();
            window.focus(&fh, cx);
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.settings().top_tab_bar {
            // Ctrl+B only operates when the sidebar tab layout is active.
            return;
        }
        self.sidebar_collapsed = !self.sidebar_collapsed;
        let collapsed = self.sidebar_collapsed;
        self.update_settings(cx, |s| s.sidebar_collapsed = collapsed);
        self.mark_session_dirty();
        cx.notify();
    }

    pub fn insert_time_date(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = local_time_date_string();
        if let Some(tab) = self.active_tab_mut() {
            tab.buffer.insert_text(&text);
        }
        self.after_edit(window, cx, &text);
    }
}

#[derive(Clone, Copy)]
pub enum Nav {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    DocStart,
    DocEnd,
    ParagraphUp,
    ParagraphDown,
    ScreenTop,
    ScreenBottom,
}

pub fn local_time_date_string() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime has no preconditions and returns a plain struct.
        unsafe {
            let t = GetLocalTime();
            let hour12 = match t.wHour % 12 {
                0 => 12,
                h => h,
            };
            let ampm = if t.wHour < 12 { "AM" } else { "PM" };
            return format!(
                "{}:{:02} {} {}/{}/{}",
                hour12, t.wMinute, ampm, t.wMonth, t.wDay, t.wYear
            );
        }
    }
    #[allow(unreachable_code)]
    String::new()
}

pub fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Set or clear the Win32 `WS_EX_TOPMOST` flag for `window`.
pub fn set_window_topmost(window: &Window, on_top: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
        };
        if let Ok(handle) = <Window as HasWindowHandle>::window_handle(window)
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
            let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            // SAFETY: `hwnd` comes from the live GPUI `Window` on the UI
            // thread for the duration of this synchronous Win32 call;
            // `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE` touches only
            // Z-order and cannot invalidate geometry or focus.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(insert_after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, on_top);
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
