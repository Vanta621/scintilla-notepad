use super::*;
use gpui::{Modifiers, MouseButton, point, px};

/// `debug_bounds` wants a `'static` name; the tab ids are only known here.
fn bounds_of(cx: &mut gpui::VisualTestContext, selector: String) -> gpui::Bounds<gpui::Pixels> {
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not painted"))
}

fn set_layout(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, sidebar: bool) {
    root.update(cx, |view, cx| {
        view.update_settings(cx, |s| s.top_tab_bar = !sidebar);
    });
}

/// `count` clean tabs; the last is active.
fn clean_tabs(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
    count: usize,
) -> Vec<u64> {
    let ids = root.update(cx, |view, cx| {
        while view.tabs.len() < count {
            view.new_tab(cx);
        }
        view.tabs.iter().map(|t| t.id).collect()
    });
    draw_root(root, cx);
    ids
}

fn dirty(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, index: usize) {
    root.update(cx, |view, _cx| {
        view.tabs[index].buffer.insert_text("unsaved ");
        view.tabs[index].refresh_dirty();
    });
}

fn right_click_tab(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
    sidebar: bool,
    id: u64,
) {
    let kind = if sidebar { "tab-row" } else { "top-tab" };
    draw_root(root, cx);
    let at = bounds_of(cx, format!("{kind}-{id}")).center();
    right_click(cx, at);
    draw_root(root, cx);
}

fn choose(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, row: &str) {
    let at = bounds_of(cx, row.to_owned()).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    draw_root(root, cx);
}

fn ids(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> Vec<u64> {
    cx.read_entity(root, |view, _cx| view.tabs.iter().map(|t| t.id).collect())
}

fn menu_target(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> Option<u64> {
    cx.read_entity(root, |view, _cx| view.tab_menu.map(|m| m.tab_id))
}

fn active_id(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> u64 {
    cx.read_entity(root, |view, _cx| view.tabs[view.active].id)
}

#[gpui::test]
fn right_click_targets_a_tab_without_activating_it(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let tabs = clean_tabs(&root, cx, 3);
    for sidebar in [false, true] {
        set_layout(&root, cx, sidebar);
        // Leftwards: the menu opens down and right of the pointer.
        for id in [tabs[1], tabs[0]] {
            right_click_tab(&root, cx, sidebar, id);
            assert_eq!(menu_target(&root, cx), Some(id), "sidebar {sidebar}");
            assert_eq!(active_id(&root, cx), tabs[2]);
        }
        let is_sidebar = cx.read_entity(&root, |view, _cx| view.tab_menu.map(|m| m.is_sidebar));
        assert_eq!(is_sidebar, Some(sidebar));
    }
}

#[gpui::test]
fn labels_and_disabled_rows_follow_layout_and_position(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let entries = |cx: &mut gpui::VisualTestContext, id: u64, is_sidebar: bool| {
        cx.read_entity(&root, |view, _cx| {
            view.tab_menu_entries(TabContextMenu {
                tab_id: id,
                pos: point(px(0.0), px(0.0)),
                is_sidebar,
            })
            .map(|e| (e.label, e.enabled))
        })
    };
    let only = ids(&root, cx)[0];
    assert_eq!(
        entries(cx, only, false),
        [
            ("New tab", true),
            ("Close tab", true),
            ("Close other tabs", false),
            ("Close tabs to the right", false),
        ]
    );
    assert_eq!(entries(cx, only, true)[3], ("Close tabs below", false));

    let tabs = clean_tabs(&root, cx, 3);
    for (id, others, after) in [(tabs[0], true, true), (tabs[2], true, false)] {
        for (is_sidebar, label) in [
            (false, "Close tabs to the right"),
            (true, "Close tabs below"),
        ] {
            let shown = entries(cx, id, is_sidebar);
            assert_eq!(shown[2].1, others);
            assert_eq!(shown[3], (label, after));
        }
    }
}

#[gpui::test]
fn each_row_closes_exactly_its_tabs(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    for sidebar in [false, true] {
        set_layout(&root, cx, sidebar);
        let tabs = clean_tabs(&root, cx, 4);

        right_click_tab(&root, cx, sidebar, tabs[0]);
        choose(&root, cx, "tab-menu-close");
        assert_eq!(ids(&root, cx), &tabs[1..]);
        assert_eq!(active_id(&root, cx), tabs[3], "the active tab stays");
        assert_eq!(menu_target(&root, cx), None);

        right_click_tab(&root, cx, sidebar, tabs[1]);
        choose(&root, cx, "tab-menu-close-after");
        assert_eq!(ids(&root, cx), [tabs[1]]);

        let tabs = clean_tabs(&root, cx, 4);
        right_click_tab(&root, cx, sidebar, tabs[2]);
        choose(&root, cx, "tab-menu-close-others");
        assert_eq!(ids(&root, cx), [tabs[2]]);

        right_click_tab(&root, cx, sidebar, tabs[2]);
        // A disabled row does nothing.
        choose(&root, cx, "tab-menu-close-others");
        assert_eq!(ids(&root, cx), [tabs[2]]);
        choose(&root, cx, "tab-menu-new");
        assert_eq!(ids(&root, cx).len(), 2);
    }
}

#[gpui::test]
fn clean_targets_close_at_once_and_unsaved_ones_are_asked_in_turn(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let tabs = clean_tabs(&root, cx, 4);
    dirty(&root, cx, 1);
    dirty(&root, cx, 3);
    let asked = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&root, |view, _cx| {
            view.pending_confirm
                .map(|id| (id, view.tabs[view.active].id, view.confirm_message(id)))
        })
    };
    let name = |cx: &mut gpui::VisualTestContext, id: u64| {
        cx.read_entity(&root, |view, _cx| {
            let tab = view.tabs.iter().find(|t| t.id == id).expect("tab");
            format!("Save changes to {}?", tab.display_name())
        })
    };

    right_click_tab(&root, cx, false, tabs[0]);
    choose(&root, cx, "tab-menu-close-after");
    assert_eq!(ids(&root, cx), [tabs[0], tabs[1], tabs[3]]);
    let first = name(cx, tabs[1]);
    assert_eq!(asked(cx), Some((tabs[1], tabs[1], first)));
    let dialog_has_focus = cx.update(|window, cx| root.read(cx).confirm_focus.is_focused(window));
    assert!(dialog_has_focus, "Enter must answer the dialog");

    choose(&root, cx, "confirm-dont-save");
    let second = name(cx, tabs[3]);
    assert_eq!(asked(cx), Some((tabs[3], tabs[3], second)));

    choose(&root, cx, "confirm-dont-save");
    assert_eq!(asked(cx), None);
    assert_eq!(ids(&root, cx), [tabs[0]]);
    let editor_has_focus = cx.update(|window, cx| root.read(cx).focus_handle.is_focused(window));
    assert!(editor_has_focus, "the keyboard goes back to the text");
}

#[gpui::test]
fn bulk_closes_leave_no_sidebar_padding(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    set_layout(&root, cx, true);
    let pad = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&root, |view, _cx| view.sidebar_close_pad)
    };

    // Closing one tab keeps the next close button under the pointer.
    let tabs = clean_tabs(&root, cx, 5);
    cx.update(|window, cx| root.update(cx, |v, cx| v.close_tab_by_id(tabs[4], window, cx)));
    assert!(pad(cx) > 0.0);

    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.close_tabs_by_ids(vec![tabs[2], tabs[3]], window, cx)
        })
    });
    assert_eq!(pad(cx), 0.0);

    // Don't Save.
    let tabs = clean_tabs(&root, cx, 4);
    dirty(&root, cx, 2);
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.close_tabs_by_ids(vec![tabs[2], tabs[3]], window, cx);
            v.confirm_dont_save(window, cx);
        })
    });
    assert_eq!(ids(&root, cx), &tabs[..2]);
    assert_eq!(pad(cx), 0.0);

    // Save.
    let tabs = clean_tabs(&root, cx, 4);
    dirty(&root, cx, 2);
    let path = std::env::temp_dir().join(format!("scintilla-bulk-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&path);
    root.update(cx, |v, _cx| v.tabs[2].path = Some(path.clone()));
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.close_tabs_by_ids(vec![tabs[2], tabs[3]], window, cx);
            v.confirm_save(cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(ids(&root, cx), &tabs[..2]);
    assert_eq!(pad(cx), 0.0);
    assert!(path.is_file(), "the unsaved tab was written first");
    let _ = std::fs::remove_file(&path);
}

#[gpui::test]
fn the_tab_menu_goes_away_on_every_dismissal(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("escape", crate::ui::BackToEditor, None),
            gpui::KeyBinding::new("alt-f", crate::ui::OpenFileMenu, None),
        ]);
    });
    let (root, cx) = setup_root_view(cx);
    let tabs = clean_tabs(&root, cx, 3);
    let open = |cx: &mut gpui::VisualTestContext| {
        right_click_tab(&root, cx, false, tabs[0]);
        assert_eq!(menu_target(&root, cx), Some(tabs[0]));
    };
    let gone = |cx: &mut gpui::VisualTestContext, how: &str| {
        assert_eq!(menu_target(&root, cx), None, "{how}");
    };
    cx.update(|window, cx| {
        let focus = root.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
    });

    open(cx);
    let before = cx.read_entity(&root, |v, _cx| v.tabs[v.active].buffer.text());
    cx.simulate_input("x");
    let after = cx.read_entity(&root, |v, _cx| v.tabs[v.active].buffer.text());
    assert_eq!(after, before, "typing does not edit behind the menu");
    cx.simulate_keystrokes("escape");
    gone(cx, "Escape");

    open(cx);
    let editor = cx.read_entity(&root, |v, _cx| v.layout.as_ref().expect("laid out").bounds);
    cx.simulate_click(
        point(editor.right() - px(20.0), editor.bottom() - px(20.0)),
        Modifiers::default(),
    );
    gone(cx, "a click outside");

    open(cx);
    right_click(
        cx,
        point(editor.right() - px(20.0), editor.bottom() - px(20.0)),
    );
    gone(cx, "the editor's own menu");
    assert!(cx.read_entity(&root, |v, _cx| v.context_menu.is_some()));
    open(cx);
    assert!(
        cx.read_entity(&root, |v, _cx| v.context_menu.is_none()),
        "and the reverse"
    );

    cx.simulate_keystrokes("alt-f");
    gone(cx, "another menu");
    open(cx);
    assert!(cx.read_entity(&root, |v, _cx| v.open_menu.is_none()));

    // Above the menu, which opened at the middle of the tab to the left.
    let chip = bounds_of(cx, format!("top-tab-{}", tabs[1]));
    let chip = point(chip.center().x, chip.top() + px(3.0));
    cx.simulate_mouse_down(chip, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        chip + point(px(40.0), px(0.0)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    gone(cx, "a tab drag");
    cx.simulate_mouse_up(chip, MouseButton::Left, Modifiers::default());

    open(cx);
    cx.update(|window, cx| root.update(cx, |v, cx| v.open_settings(window, cx)));
    gone(cx, "leaving the editor");
    root.update(cx, |v, _cx| v.stage = Stage::Editor);

    open(cx);
    root.update(cx, |v, cx| v.set_active_tab(1, cx));
    gone(cx, "switching tabs");

    open(cx);
    assert!(root.update(cx, |v, _cx| v.take_tab_for_transfer(tabs[2]).is_some()));
    gone(cx, "a transfer");

    open(cx);
    cx.update(|window, cx| root.update(cx, |v, cx| v.close_tab_by_id(tabs[1], window, cx)));
    gone(cx, "a close");
}

#[gpui::test]
fn the_tab_menu_stays_inside_the_window(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let tabs = ids(&root, cx);
    let viewport = cx.update(|window, _cx| window.viewport_size());
    let corner = point(viewport.width - px(2.0), viewport.height - px(2.0));
    root.update(cx, |v, cx| v.open_tab_menu(tabs[0], corner, false, cx));
    draw_root(&root, cx);
    let menu = bounds_of(cx, "tab-menu".to_owned());
    assert!(menu.right() <= viewport.width, "{menu:?} in {viewport:?}");
    assert!(menu.bottom() <= viewport.height, "{menu:?} in {viewport:?}");
}
