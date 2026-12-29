//! GPUI views: shared app state, actions, editor element, text fields,
//! and the root window view.

pub mod editor;
pub mod fonts;
pub mod render;
pub mod root_view;
pub mod settings;
pub mod text_field;
pub mod tooltip;

use std::sync::{Arc, Mutex, MutexGuard};

use gpui::{WeakEntity, actions};

use crate::ipc::IpcRequest;
use crate::session::{RecentState, SessionStore, Settings};
use crate::spellcheck::SpellService;

actions!(
    scintilla,
    [
        NewTab,
        NewWindow,
        OpenFile,
        SaveFile,
        SaveAsFile,
        SaveAllFiles,
        CloseTab,
        ExitApp,
        UndoEdit,
        RedoEdit,
        CutEdit,
        CopyEdit,
        PasteEdit,
        DeleteEdit,
        SelectAllEdit,
        FindOpen,
        FindNext,
        FindPrevious,
        ReplaceOpen,
        GoToLine,
        TimeDateInsert,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleWrap,
        ToggleLineNumbers,
        ToggleCurrentLineHighlight,
        ToggleAlwaysOnTop,
        ToggleStatusBar,
        ToggleSidebar,
        NextTab,
        PreviousTab,
        Tab1,
        Tab2,
        Tab3,
        Tab4,
        Tab5,
        Tab6,
        Tab7,
        Tab8,
        Tab9,
        BackToEditor,
        ConfirmSave,
        SubmitField,
        Newline,
        InsertTab,
        DedentLines,
        MoveLineUp,
        MoveLineDown,
        DuplicateLine,
        OpenFileMenu,
        OpenEditMenu,
        OpenViewMenu,
        Backspace,
        DeleteForward,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        Home,
        End,
        SelectHome,
        SelectEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        WordBackspace,
        WordDeleteForward,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        ParagraphUp,
        ParagraphDown,
        ScreenTop,
        ScreenBottom,
        SelectScreenTop,
        SelectScreenBottom,
        CopyFilePath,
        ReopenClosedTab,
        SelectParagraphUp,
        SelectParagraphDown,
        DeleteToLineStart,
        DeleteToLineEnd,
        ToggleOverwrite,
        PrintDocument,
        PageSetup,
    ]
);

/// Cross-window tab drag state tracked while a tab drag is in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveTabDrag {
    pub source_window_id: gpui::WindowId,
    pub tab_id: u64,
}

/// State shared by every window in the single owning process.
pub struct Shared {
    pub store: SessionStore,
    pub settings: Settings,
    pub recent: RecentState,
    pub spell: Option<SpellService>,
    pub ipc_rx: Option<std::sync::mpsc::Receiver<IpcRequest>>,
    pub roots: Vec<WeakEntity<root_view::RootView>>,
    pub window_handles: Vec<gpui::WindowHandle<root_view::RootView>>,
    pub spell_inbox: Vec<crate::spellcheck::SpellResult>,
    pub next_spell_gen: u64,
    pub spell_languages: Vec<String>,
    pub spell_active_language: Option<String>,
    pub font_families: Option<Vec<String>>,
    pub fonts_loading: bool,
    pub next_tab_id: u64,
    /// Fallback bounds + maximized state preserved from a restored
    /// session whose pristine-empty windows were dropped on a
    /// cold-start file open.
    pub fallback_bounds: Option<(gpui::Bounds<gpui::Pixels>, bool)>,
    /// Active tab drag initiated in one of our windows, cleared on drop,
    /// cancel, or window deactivation.
    pub active_tab_drag: Option<ActiveTabDrag>,
    /// System clipboard and the in-app copy, shared by every window.
    pub clipboard: Arc<crate::clipboard::ClipboardHub>,
    /// Bumped by `AccentWatcher` whenever the live Windows accent changes.
    pub accent_generation: Arc<std::sync::atomic::AtomicU64>,
}

impl Shared {
    pub fn new(
        store: SessionStore,
        settings: Settings,
        recent: RecentState,
        spell: Option<SpellService>,
        ipc_rx: Option<std::sync::mpsc::Receiver<IpcRequest>>,
    ) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            store,
            settings,
            recent,
            spell,
            ipc_rx,
            roots: Vec::new(),
            window_handles: Vec::new(),
            spell_inbox: Vec::new(),
            next_spell_gen: 1,
            spell_languages: Vec::new(),
            spell_active_language: None,
            font_families: None,
            fonts_loading: false,
            next_tab_id: 1,
            fallback_bounds: None,
            active_tab_drag: None,
            clipboard: crate::clipboard::ClipboardHub::system(),
            accent_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }))
    }

    /// Installed families once the background enumeration has finished;
    /// reliable defaults until then (never enumerate on the UI thread).
    pub fn font_families(&self) -> Vec<String> {
        self.font_families.clone().unwrap_or_else(|| {
            fonts::DEFAULT_FAMILIES
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        })
    }
}

pub type SharedHandle = Arc<Mutex<Shared>>;

/// Lock the shared app state, recovering if a previous holder panicked
/// while holding it (see session::lock_recovering).
pub fn lock_shared(shared: &SharedHandle) -> MutexGuard<'_, Shared> {
    crate::session::lock_recovering(shared)
}
