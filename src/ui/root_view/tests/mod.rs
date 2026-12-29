//! RootView tests: shared GPUI harness and helpers, with the cases
//! grouped into focused submodules.

mod clipboard;
mod close_walk;
mod context_menu;
mod find_and_goto;
mod large_documents;
mod save_queue;
mod scroll_and_drag;
mod settings_and_layout;
mod tab_menu;
mod tabs_and_io;
mod track_hold;
mod window_bounds;

use super::*;

fn tab(path: Option<PathBuf>, text: &str) -> Tab {
    let buffer = EditorBuffer::new(text);
    let saved_version = buffer.version();
    Tab {
        id: 1,
        buffer,
        path,
        encoding: Encoding::Utf8,
        eol: LineEnding::Crlf,
        saved_version,
        word_job: None,
        saved_encoding: Encoding::Utf8,
        saved_eol: LineEnding::Crlf,
        disk_modified: None,
        disk_len: 0,
        scroll_line: 0,
        scroll_row_skip: 0,
        scroll_y_px: 0.0,
        scroll_x: 0.0,
        rev: 0,
        dirty: false,
        untitled_display_title_cache: std::cell::RefCell::new(None),
        spell_rev: u64::MAX,
        spell_infos: Vec::new(),
        spell_errors: Vec::new(),
        spell_gen: 0,
        spell_base_utf16: 0,
        find_matches: Vec::new(),
        find_current: None,
        find_rev: u64::MAX,
    }
}

/// A config folder for this test alone. Tests run in parallel, and two
/// writing one session manifest fail each other's writes.
fn own_config_dir() -> PathBuf {
    let test = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .replace(':', "-");
    let dir = std::env::temp_dir().join("scintilla-view-tests").join(test);
    std::fs::create_dir_all(&dir).expect("create the test config folder");
    dir
}

fn setup_root_view(
    cx: &mut gpui::TestAppContext,
) -> (gpui::Entity<RootView>, &mut gpui::VisualTestContext) {
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(own_config_dir()),
        crate::session::Settings::default(),
        crate::session::RecentState::default(),
        None,
        None,
    );
    let spec = WindowSpec {
        tabs: vec![TabInit {
            path: None,
            text: "hello needle world".into(),
            saved_text: "hello needle world".into(),
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        }],
        active: 0,
        sidebar_collapsed: false,
        zoom: 1.0,
        bounds: None,
        maximized: false,
        initial_error: None,
    };
    cx.add_window_view(|_window, cx| RootView::new(cx, shared, spec))
}

fn setup_root_view_with_text(
    cx: &mut gpui::TestAppContext,
    text: String,
) -> (gpui::Entity<RootView>, &mut gpui::VisualTestContext) {
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(own_config_dir()),
        crate::session::Settings::default(),
        crate::session::RecentState::default(),
        None,
        None,
    );
    let spec = WindowSpec {
        tabs: vec![TabInit {
            path: None,
            text: text.as_str().into(),
            saved_text: text.into(),
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        }],
        active: 0,
        sidebar_collapsed: false,
        zoom: 1.0,
        bounds: None,
        maximized: false,
        initial_error: None,
    };
    cx.add_window_view(|_window, cx| RootView::new(cx, shared, spec))
}

fn draw_root(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
        window.draw(cx).clear(cx);
    });
}

fn right_click(cx: &mut gpui::VisualTestContext, position: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_down(
        position,
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        position,
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
}
