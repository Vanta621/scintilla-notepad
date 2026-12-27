use super::*;
use gpui::{point, px};

#[gpui::test]
fn find_field_accepts_typed_input(cx: &mut gpui::TestAppContext) {
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(std::env::temp_dir()),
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
    let (root, cx) = cx.add_window_view(|_window, cx| RootView::new(cx, shared, spec));
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    // The app's 50 ms tick loop drives pending-focus handling; run it
    // the way the real window does before typing.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    let bounds = cx.read_entity(&root, |view, cx| view.find_field.read(cx).last_bounds);
    let bounds = bounds.expect("find field should be painted after open");
    assert!(
        bounds.size.width > px(0.0) && bounds.size.height > px(0.0),
        "find field bounds must be clickable, got {bounds:?}"
    );
    cx.simulate_input("needle");
    let text = cx.read_entity(&root, |view, cx| view.find_field.read(cx).text());
    assert_eq!(text, "needle");
}

#[gpui::test]
fn goto_field_accepts_typed_input_and_escape_closes(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "escape",
            crate::ui::BackToEditor,
            None,
        )]);
    });
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_goto(window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    let bounds = cx.read_entity(&root, |view, cx| view.goto_field.read(cx).last_bounds);
    let bounds = bounds.expect("goto field should be painted after open");
    assert!(
        bounds.size.width > px(0.0) && bounds.size.height > px(0.0),
        "goto field bounds must be clickable, got {bounds:?}"
    );
    cx.simulate_input("12");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.goto_field.read(cx).text()),
        "12"
    );
    cx.simulate_keystrokes("escape");
    assert!(!cx.read_entity(&root, |view, _cx| view.goto_open));
}

#[gpui::test]
fn goto_field_is_numeric_and_arrows_step_lines(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("down", crate::ui::FindNext, Some("TextField")),
            gpui::KeyBinding::new("up", crate::ui::FindPrevious, Some("TextField")),
        ]);
    });
    let (root, cx) = setup_root_view_with_text(cx, "l0\nl1\nl2\nl3\n".to_owned());
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_goto(window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    cx.simulate_input("a1b2");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.goto_field.read(cx).text()),
        "12",
        "goto field must strip non-digit input"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.goto_field.read(cx).text()),
        "5",
        "up steps to the clamped last line in a 5-line document"
    );
    assert_eq!(
        cx.read_entity(&root, |view, _cx| {
            view.tabs[view.active]
                .buffer
                .line_of_char_pub(view.tabs[view.active].buffer.cursor())
        }),
        4
    );
    assert!(
        cx.read_entity(&root, |view, _cx| view.goto_open),
        "stepping keeps the popover open"
    );
}

#[gpui::test]
fn outside_click_dismisses_find_popover(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    assert!(cx.read_entity(&root, |view, _cx| view.find_open));
    cx.simulate_mouse_down(
        point(px(100.0), px(300.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert!(
        !cx.read_entity(&root, |view, _cx| view.find_open),
        "clicking outside the find popover must dismiss it"
    );
}

#[gpui::test]
fn click_find_field_focuses_it_for_typing(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.tick(window, cx);
            // Steal focus back to the editor, as a click in the document
            // would, then prove clicking the field re-focuses it.
            let fh = view.focus_handle.clone();
            window.focus(&fh, cx);
        });
    });
    let bounds = cx
        .read_entity(&root, |view, cx| view.find_field.read(cx).last_bounds)
        .expect("find field should be painted after open");
    let center = point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_input("Z");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.find_field.read(cx).text()),
        "Z"
    );
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.tabs[view.active].buffer.text()),
        "hello needle world",
        "typing after clicking the field must not edit the document"
    );
}

#[gpui::test]
fn find_matches_track_query_after_fast_typing(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    // All six characters land before the background search for the
    // first prefix can complete. The stale result must be discarded
    // and recomputed for the final query, not cached as current.
    cx.simulate_input("needle");
    let (matches, cached) = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].find_matches.clone(),
            view.find_cached_query.clone(),
        )
    });
    assert_eq!(matches, vec![(6, 12)]);
    assert_eq!(cached, "needle");
}

#[gpui::test]
fn find_step_keeps_focus_in_field(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("down", crate::ui::FindNext, Some("TextField")),
            gpui::KeyBinding::new("up", crate::ui::FindPrevious, Some("TextField")),
        ]);
    });
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    cx.simulate_input("needle");
    cx.simulate_keystrokes("down");
    let (field_focused, editor_focused, selection) = cx.update(|window, cx| {
        let (ff, ef) = root.read_with(cx, |v, cx| {
            (
                v.find_field.read(cx).focus_handle_clone(),
                v.focus_handle.clone(),
            )
        });
        let sel = root.read_with(cx, |v, _cx| v.tabs[v.active].buffer.selection());
        (ff.is_focused(window), ef.is_focused(window), sel)
    });
    assert!(
        field_focused,
        "find field keeps focus while stepping matches"
    );
    assert!(
        !editor_focused,
        "document caret must be absent during find stepping"
    );
    assert_eq!(selection, (6, 12));
}

#[gpui::test]
fn goto_field_arrows_do_not_open_find(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "down",
            crate::ui::FindNext,
            Some("TextField"),
        )]);
    });
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_goto(window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    cx.simulate_keystrokes("down");
    assert!(!cx.read_entity(&root, |view, _cx| view.find_open));
    assert!(cx.read_entity(&root, |view, _cx| view.goto_open));
}

#[gpui::test]
fn text_field_undo_redo_via_keyboard(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("ctrl-z", crate::ui::UndoEdit, Some("TextField")),
            gpui::KeyBinding::new("ctrl-y", crate::ui::RedoEdit, Some("TextField")),
        ]);
    });
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.open_find(false, window, cx));
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.tick(window, cx));
    });
    cx.simulate_input("ab");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.find_field.read(cx).text()),
        "ab"
    );
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.find_field.read(cx).text()),
        "",
        "ctrl-z in the field undoes the field edit"
    );
    cx.simulate_keystrokes("ctrl-y");
    assert_eq!(
        cx.read_entity(&root, |view, cx| view.find_field.read(cx).text()),
        "ab"
    );
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.tabs[view.active].buffer.text()),
        "hello needle world",
        "field undo/redo must not touch the document"
    );
}
