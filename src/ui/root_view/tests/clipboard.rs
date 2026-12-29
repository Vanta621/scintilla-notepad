use std::sync::Arc;

use super::*;
use crate::clipboard::ClipboardHub;
use crate::clipboard::mock::MockClipboard;
use crate::ui::{CutEdit, PasteEdit, lock_shared};

/// Long enough to take the background path both ways.
const LARGE_CHARS: usize = BACKGROUND;
const BACKGROUND: usize = super::super::clipboard::BACKGROUND_CLIPBOARD_BYTES;

fn with_mock(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
) -> Arc<MockClipboard> {
    let os = Arc::new(MockClipboard::default());
    let hub = ClipboardHub::new(os.clone());
    cx.read_entity(root, |v, _| lock_shared(&v.shared).clipboard = hub);
    os
}

fn focus_editor(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        let focus = root.read(cx).focus_handle.clone();
        window.focus(&focus, cx);
    });
    draw_root(root, cx);
}

fn select(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, to: usize) {
    cx.update(|_w, cx| {
        root.update(cx, |v, _| v.tabs[0].buffer.set_selection(0, to));
    });
}

fn text(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> String {
    cx.read_entity(root, |v, _| v.tabs[0].buffer.snapshot().to_string())
}

fn banner(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> String {
    cx.read_entity(root, |v, _| match &v.banner {
        Some(Banner::Error(message)) => message.clone(),
        _ => String::new(),
    })
}

#[gpui::test]
fn menus_ask_whether_paste_is_possible_without_reading(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    os.copied_elsewhere("waiting");

    for kind in [MenuKind::File, MenuKind::View] {
        cx.update(|_w, cx| root.update(cx, |v, _| v.open_menu = Some(kind)));
        draw_root(&root, cx);
    }
    assert_eq!(
        os.state().availability_checks,
        0,
        "no Paste, so no question"
    );

    cx.update(|_w, cx| root.update(cx, |v, _| v.open_menu = Some(MenuKind::Edit)));
    draw_root(&root, cx);
    cx.update(|_w, cx| {
        root.update(cx, |v, cx| {
            v.open_menu = None;
            cx.notify();
        });
    });
    draw_root(&root, cx);
    right_click(cx, gpui::point(gpui::px(400.0), gpui::px(300.0)));
    draw_root(&root, cx);

    let state = os.state();
    assert!(state.availability_checks >= 2, "Edit and context menus ask");
    assert_eq!(state.opens, 0, "the clipboard was never opened");
}

#[gpui::test]
fn cut_keeps_the_selection_when_the_clipboard_is_held(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    os.state().busy_opens = u32::MAX;
    focus_editor(&root, cx);
    select(&root, cx, 5);
    cx.dispatch_action(CutEdit);
    assert_eq!(text(&root, cx), "hello needle world");
    let selection = cx.read_entity(&root, |v, _| v.tabs[0].buffer.selection());
    assert_eq!(selection, (0, 5));
    assert!(banner(&root, cx).starts_with("Nothing was cut"));
}

#[gpui::test]
fn cut_keeps_the_selection_when_the_copy_does_not_fit(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    os.state().refuse_alloc = true;
    focus_editor(&root, cx);
    select(&root, cx, 5);
    cx.dispatch_action(CutEdit);
    assert_eq!(text(&root, cx), "hello needle world");
    assert!(banner(&root, cx).contains("not enough free memory"));
}

#[gpui::test]
fn cut_removes_the_selection_once_it_is_on_the_clipboard(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    focus_editor(&root, cx);
    select(&root, cx, 6);
    cx.dispatch_action(CutEdit);
    assert_eq!(text(&root, cx), "needle world");
    assert_eq!(os.text().as_deref(), Some("hello "));
}

#[gpui::test]
fn a_large_cut_survives_a_failed_background_write(cx: &mut gpui::TestAppContext) {
    let original = "0123456789abcde\n".repeat(LARGE_CHARS / 16 + 1);
    let (root, cx) = setup_root_view_with_text(cx, original.clone());
    let os = with_mock(&root, cx);
    os.state().fail_set = true;
    focus_editor(&root, cx);
    select(&root, cx, original.len());
    cx.dispatch_action(CutEdit);
    cx.run_until_parked();
    assert_eq!(text(&root, cx), "", "the text is held, so it was removed");
    assert!(banner(&root, cx).contains("paste inside Scintilla only"));
    cx.dispatch_action(PasteEdit);
    assert_eq!(text(&root, cx), original);
}

#[gpui::test]
fn a_second_window_pastes_the_copy_without_reading_it(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    let shared = cx.read_entity(&root, |v, _| v.shared.clone());
    let second = cx.add_window(|_window, cx| {
        let spec = RootView::fresh_untitled_spec(&shared, Some(cx));
        RootView::new(cx, shared.clone(), spec)
    });
    select(&root, cx, 5);
    cx.update(|_w, cx| {
        root.update(cx, |v, cx| assert!(v.copy_selection(CopyIntent::Copy, cx)));
    });
    let opens = os.state().opens;
    let pasted = second
        .update(cx, |v, window, cx| {
            v.paste_into_document(window, cx);
            v.tabs[0].buffer.snapshot().to_string()
        })
        .expect("second window");
    assert_eq!(pasted, "hello");
    assert_eq!(os.state().opens, opens, "shared in memory");
}

#[gpui::test]
fn a_large_paste_lands_where_it_was_asked_for(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    let big = "x".repeat(LARGE_CHARS);
    os.copied_elsewhere(&big);
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.tabs[0].buffer.set_selection(0, 0);
            v.paste_into_document(window, cx);
            assert_eq!(v.clipboard_activity(), Some(Transfer::Pasting(0)));
            v.tabs[0].buffer.set_selection(5, 5);
        });
    });
    cx.run_until_parked();
    assert_eq!(text(&root, cx), format!("{big}hello needle world"));
}

#[gpui::test]
fn progress_in_the_status_bar_moves_nothing(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    draw_root(&root, cx);
    let idle = cx.debug_bounds("status-zoom").expect("zoom drawn");
    os.copied_elsewhere(&"x".repeat(LARGE_CHARS));
    cx.update(|window, cx| {
        root.update(cx, |v, cx| v.paste_into_document(window, cx));
        window.draw(cx).clear(cx);
    });
    let busy = cx.read_entity(&root, |v, _| v.clipboard_activity());
    assert!(matches!(busy, Some(Transfer::Pasting(_))), "{busy:?}");
    assert_eq!(cx.debug_bounds("status-zoom"), Some(idle));
}

#[gpui::test]
fn a_large_paste_is_dropped_when_the_text_changed_meanwhile(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    os.copied_elsewhere(&"x".repeat(LARGE_CHARS));
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.paste_into_document(window, cx);
            v.tabs[0].buffer.insert_text("typed ");
            v.after_edit(window, cx, "typed ");
        });
    });
    cx.run_until_parked();
    assert_eq!(text(&root, cx), "typed hello needle world");
    assert!(banner(&root, cx).contains("not applied"));
}

#[gpui::test]
fn a_paste_that_does_not_fit_is_refused(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let os = with_mock(&root, cx);
    os.copied_elsewhere("outside");
    os.state().refuse_rope = true;
    cx.update(|window, cx| {
        root.update(cx, |v, cx| v.paste_into_document(window, cx));
    });
    assert_eq!(text(&root, cx), "hello needle world");
    assert!(banner(&root, cx).starts_with("Could not paste"));
}

#[gpui::test]
fn a_launch_during_the_closing_copy_opens_a_window(cx: &mut gpui::TestAppContext) {
    let (send, receive) = std::sync::mpsc::channel();
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(std::env::temp_dir()),
        crate::session::Settings::default(),
        crate::session::RecentState::default(),
        None,
        Some(receive),
    );
    cx.update(|cx| quit_after_last_window(cx, &shared));
    let spec = RootView::fresh_untitled_spec(&shared, None);
    let only = cx.add_window(|_window, cx| RootView::new(cx, shared.clone(), spec));
    let hub = lock_shared(&shared).clipboard.clone();
    // Registered and never run: a copy that is still going.
    let _pending = hub.begin_write("still copying".into());
    only.update(cx, |_v, window, _cx| window.remove_window())
        .expect("close");
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "the only window closed");
    send.send(crate::ipc::IpcRequest {
        files: Vec::new(),
        force_new_window: false,
        activate_only: true,
    })
    .expect("send");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "the launch got its window");
}
