use super::*;
use gpui::{point, px};

#[gpui::test]
fn right_click_past_eol_keeps_selection_and_targets_no_word(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            view.tabs[view.active].buffer.set_selection(0, 3);
        });
    });
    draw_root(&root, cx);
    let (bounds, row_top, row_width, line_height) = cx.read_entity(&root, |view, _cx| {
        let layout = view.layout.as_ref().expect("editor laid out");
        (
            layout.bounds,
            layout.rows[0].top,
            layout.rows[0].shaped.width(),
            layout.line_height,
        )
    });
    let row_y = bounds.top() + row_top + px(f32::from(line_height) / 2.0);
    // Past the shaped width of the line: clamped end-of-line, not a hit.
    right_click(cx, point(bounds.left() + row_width + px(40.0), row_y));
    let (selection, target, menu_open) = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].buffer.selection(),
            view.context_menu.as_ref().and_then(|m| m.spell_target),
            view.context_menu.is_some(),
        )
    });
    assert_eq!(selection, (0, 3), "right click must not move the selection");
    assert!(target.is_none());
    assert!(menu_open, "right click still opens the menu");

    // A real hit on ordinary (non-misspelled) text keeps the selection too.
    let word_x = cx.read_entity(&root, |view, _cx| {
        let layout = view.layout.as_ref().expect("layout");
        let row = &layout.rows[0];
        let byte = crate::ui::editor::byte_index_of_char(&row.shaped.text, 7);
        row.shaped.x_for_index(byte)
    });
    right_click(cx, point(bounds.left() + word_x + px(1.0), row_y));
    let (selection, target) = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].buffer.selection(),
            view.context_menu.as_ref().and_then(|m| m.spell_target),
        )
    });
    assert_eq!(selection, (0, 3));
    assert!(target.is_none());
}

#[gpui::test]
fn right_click_below_last_line_targets_no_word(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            view.tabs[view.active].buffer.set_selection(0, 3);
        });
    });
    draw_root(&root, cx);
    let (bounds, last_bottom, line_height) = cx.read_entity(&root, |view, _cx| {
        let layout = view.layout.as_ref().expect("editor laid out");
        let last = layout.rows.last().expect("a painted row");
        (
            layout.bounds,
            last.top + layout.line_height,
            layout.line_height,
        )
    });
    right_click(
        cx,
        point(
            bounds.left() + px(10.0),
            bounds.top() + last_bottom + px(f32::from(line_height) / 2.0),
        ),
    );
    let (selection, target) = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].buffer.selection(),
            view.context_menu.as_ref().and_then(|m| m.spell_target),
        )
    });
    assert_eq!(selection, (0, 3));
    assert!(target.is_none());
}

#[gpui::test]
fn right_click_on_misspelled_word_targets_span_and_escape_leaves_state(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "escape",
            crate::ui::BackToEditor,
            None,
        )]);
    });
    let (root, cx) = setup_root_view_with_text(cx, "don't stop".to_owned());
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            let tab = &mut view.tabs[view.active];
            // ISpellChecker flags the whole word, apostrophe included,
            // while word_range_at would split it at the apostrophe.
            tab.spell_infos = vec![crate::spellcheck::SpellErrorInfo {
                start_utf16: 0,
                len_utf16: 5,
                action: crate::spellcheck::CorrectiveAction::GetSuggestions,
                replacement: Some("do not".to_owned()),
                word: "don't".to_owned(),
                kind: crate::spellcheck::SpellIssueKind::Misspelling,
            }];
            tab.spell_rev = tab.rev;
            tab.buffer.set_selection(0, 5);
        });
    });
    draw_root(&root, cx);
    let (bounds, row_top, apostrophe_x, line_height) = cx.read_entity(&root, |view, _cx| {
        let layout = view.layout.as_ref().expect("editor laid out");
        let row = &layout.rows[0];
        let byte = crate::ui::editor::byte_index_of_char(&row.shaped.text, 3);
        (
            layout.bounds,
            row.top,
            row.shaped.x_for_index(byte),
            layout.line_height,
        )
    });
    right_click(
        cx,
        point(
            bounds.left() + apostrophe_x + px(1.0),
            bounds.top() + row_top + px(f32::from(line_height) / 2.0),
        ),
    );
    let (selection, target, misspelled, suggestions) = cx.read_entity(&root, |view, _cx| {
        let menu = view.context_menu.as_ref().expect("context menu");
        (
            view.tabs[view.active].buffer.selection(),
            menu.spell_target,
            menu.misspelled,
            menu.suggestions.clone(),
        )
    });
    assert_eq!(selection, (0, 5), "right click must not move the selection");
    let target = target.expect("the containing spell span is the target");
    assert_eq!(target.char_range, (0, 5));
    assert!(misspelled);
    assert_eq!(suggestions, vec!["do not".to_owned()]);

    cx.simulate_keystrokes("escape");
    let (menu_open, text, selection) = cx.read_entity(&root, |view, _cx| {
        (
            view.context_menu.is_some(),
            view.tabs[view.active].buffer.text(),
            view.tabs[view.active].buffer.selection(),
        )
    });
    assert!(!menu_open);
    assert_eq!(text, "don't stop");
    assert_eq!(selection, (0, 5));
}

#[gpui::test]
fn switching_tabs_dismisses_context_menu_and_invalidates_target(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            let tab = &view.tabs[view.active];
            let target = SpellTarget {
                tab_id: tab.id,
                buffer_rev: tab.buffer.version(),
                char_range: (0, 3),
            };
            let menu = || ContextMenu {
                pos: point(px(10.0), px(10.0)),
                suggestions: Vec::new(),
                spell_target: Some(target),
                word: "hel".to_owned(),
                misspelled: true,
                issue_kind: crate::spellcheck::SpellIssueKind::Misspelling,
                issue_action: crate::spellcheck::CorrectiveAction::GetSuggestions,
                spell_only: false,
            };
            view.context_menu = Some(menu());
            view.set_active_tab(0, cx);
            assert!(view.context_menu.is_none(), "activation dismisses");

            view.context_menu = Some(menu());
            view.new_tab(cx);
            assert!(
                view.context_menu.is_none(),
                "a keyboard or IPC tab switch dismisses"
            );
            assert_eq!(
                view.live_spell_target(target),
                None,
                "the old tab's offsets must never resolve in the new tab"
            );
        });
    });
}

#[gpui::test]
fn edit_commands_blocked_while_menu_open(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-z",
            crate::ui::UndoEdit,
            Some("Editor"),
        )]);
    });
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
    });
    cx.simulate_input("X");
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.tabs[view.active].buffer.text()),
        "Xhello needle world"
    );
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| view.open_menu = Some(MenuKind::Edit));
    });
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.tabs[view.active].buffer.text()),
        "Xhello needle world",
        "ctrl-z must not edit the document behind the open menu"
    );
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| view.open_menu = None);
    });
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.tabs[view.active].buffer.text()),
        "hello needle world"
    );
}

#[test]
fn select_all_enabled_only_with_text() {
    let init = |text: &str| TabInit {
        path: None,
        text: text.into(),
        saved_text: text.into(),
        encoding: Encoding::Utf8,
        eol: LineEnding::Crlf,
        saved_encoding: Encoding::Utf8,
        saved_eol: LineEnding::Crlf,
        cursor: 0,
        scroll_line: 0,
        disk_modified: None,
        disk_len: 0,
    };
    let empty = RootView::build_tab(1, init(""));
    let filled = RootView::build_tab(2, init("x"));
    assert!(!RootView::select_all_enabled(Some(&empty)));
    assert!(RootView::select_all_enabled(Some(&filled)));
    assert!(!RootView::select_all_enabled(None));
}
