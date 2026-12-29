//! Closing several unsaved tabs, or a window, one tab at a time. Buttons
//! are clicked where they are painted, and the view has its real window
//! handle, as it does in the running app.

use super::super::tab_menu::TabMenuAction;
use super::save_queue::{banner, script_dialog, temp_dir, three_unsaved, two_conflicted};
use super::*;
use gpui::Modifiers;

fn give_real_handle(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        let handle = window.window_handle().downcast::<RootView>();
        assert!(handle.is_some());
        root.update(cx, |view, _cx| view.window_handle = handle);
    });
}

/// The kept tab, a clean one, then unsaved "alpha" and "bravo".
fn mixed(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> [u64; 4] {
    root.update(cx, |view, cx| {
        view.new_tab(cx);
        for text in ["alpha", "bravo"] {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("new tab");
            tab.buffer.insert_text(text);
            tab.refresh_dirty();
        }
        view.set_active_tab(0, cx);
        std::array::from_fn(|i| view.tabs[i].id)
    })
}

fn close_others(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, keep: u64) {
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.run_tab_menu_action(keep, TabMenuAction::CloseOthers, window, cx)
        })
    });
    draw_root(root, cx);
}

/// Click a button of the confirm dialog.
fn press(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext, button: &'static str) {
    draw_root(root, cx);
    let at = cx.debug_bounds(button).expect("dialog button").center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

/// The tab being asked about, which must be the one on screen.
fn asking(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> Option<u64> {
    cx.read_entity(root, |view, _cx| {
        let asked = view.pending_confirm;
        if let Some(id) = asked {
            assert_eq!(view.tabs[view.active].id, id, "asked about a hidden tab");
        }
        asked
    })
}

fn ids(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> Vec<u64> {
    cx.read_entity(root, |view, _cx| view.tabs.iter().map(|t| t.id).collect())
}

fn idle(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> bool {
    cx.read_entity(root, |view, _cx| {
        view.close_walk.is_none() && view.save_queue.is_empty() && view.pending_confirm.is_none()
    })
}

fn window_count(cx: &mut gpui::VisualTestContext) -> usize {
    cx.cx.update(|cx| cx.windows().len())
}

#[gpui::test]
fn close_others_saves_one_and_discards_the_next(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    let [kept, _clean, alpha, bravo] = mixed(&root, cx);
    let dir = temp_dir("walk-save");
    let asked = script_dialog(&root, cx, dir.clone(), &[]);

    close_others(&root, cx, kept);
    assert_eq!(ids(&root, cx), [kept, alpha, bravo], "the clean tab went");
    assert_eq!(asking(&root, cx), Some(alpha));

    press(&root, cx, "confirm-save");
    assert_eq!(*asked.borrow(), ["alpha.txt"]);
    assert_eq!(ids(&root, cx), [kept, bravo]);
    assert_eq!(asking(&root, cx), Some(bravo));

    press(&root, cx, "confirm-dont-save");
    assert_eq!(ids(&root, cx), [kept]);
    assert!(idle(&root, cx));
    assert_eq!(banner(&root, cx), None);
    assert_eq!(
        std::fs::read_to_string(dir.join("alpha.txt")).expect("saved"),
        "alpha"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a_declined_save_as_keeps_that_tab_and_asks_about_the_next(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let [kept, _clean, alpha, bravo] = mixed(&root, cx);
    script_dialog(&root, cx, temp_dir("walk-declined"), &["alpha.txt"]);

    close_others(&root, cx, kept);
    press(&root, cx, "confirm-save");
    assert_eq!(banner(&root, cx), None);
    assert_eq!(asking(&root, cx), Some(bravo));
    assert_eq!(ids(&root, cx), [kept, alpha, bravo]);

    press(&root, cx, "confirm-dont-save");
    assert_eq!(ids(&root, cx), [kept, alpha]);
    assert_eq!(banner(&root, cx), None);
    assert!(idle(&root, cx));
}

#[gpui::test]
fn cancel_or_escape_stops_the_walk_quietly(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("escape", crate::ui::BackToEditor, None),
            gpui::KeyBinding::new("enter", crate::ui::ConfirmSave, Some("ConfirmDialog")),
        ]);
    });
    let (root, cx) = setup_root_view(cx);
    let [kept, _clean, alpha, bravo] = mixed(&root, cx);
    let asked = script_dialog(&root, cx, temp_dir("walk-cancel"), &["bravo.txt"]);

    close_others(&root, cx, kept);
    press(&root, cx, "confirm-cancel");
    assert!(idle(&root, cx));
    assert_eq!(ids(&root, cx), [kept, alpha, bravo]);
    assert_eq!(banner(&root, cx), None);

    close_others(&root, cx, kept);
    cx.simulate_keystrokes("escape");
    assert!(idle(&root, cx));
    assert_eq!(ids(&root, cx), [kept, alpha, bravo]);

    // A later question still has the keyboard.
    close_others(&root, cx, kept);
    press(&root, cx, "confirm-dont-save");
    draw_root(&root, cx);
    cx.simulate_keystrokes("enter");
    assert_eq!(*asked.borrow(), ["bravo.txt"], "Enter chose Save");
    assert_eq!(ids(&root, cx), [kept, bravo]);
    assert_eq!(banner(&root, cx), None);
}

/// Give a tab a file on disk, as if it had been opened from it.
fn file_backed(view: &mut RootView, index: usize, path: &std::path::Path, text: &str) {
    std::fs::write(path, "seed").expect("seed");
    let loaded = crate::file_io::load_file(path).expect("load");
    let tab = &mut view.tabs[index];
    tab.path = Some(path.to_path_buf());
    tab.disk_modified = loaded.modified;
    tab.disk_len = loaded.len;
    let end = tab.buffer.len_chars();
    tab.buffer.set_selection(0, end);
    tab.buffer.insert_text(text);
    tab.refresh_dirty();
}

#[gpui::test]
fn a_refused_save_is_reported_and_the_walk_goes_on(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let [kept, _clean, alpha, bravo] = mixed(&root, cx);
    let dir = temp_dir("walk-refused");
    let (bad, good) = (dir.join("bad.txt"), dir.join("good.txt"));
    root.update(cx, |view, _cx| {
        file_backed(view, 2, &bad, "日本");
        view.tabs[2].encoding = Encoding::Windows1252;
        file_backed(view, 3, &good, "fine");
    });

    close_others(&root, cx, kept);
    press(&root, cx, "confirm-save");
    let message = banner(&root, cx).expect("the refusal");
    assert!(
        message.contains("bad.txt") && message.contains("UTF-8"),
        "{message}"
    );
    assert_eq!(asking(&root, cx), Some(bravo));

    press(&root, cx, "confirm-save");
    assert_eq!(ids(&root, cx), [kept, alpha]);
    assert_eq!(banner(&root, cx), Some(message));
    assert_eq!(std::fs::read_to_string(&bad).expect("untouched"), "seed");
    assert_eq!(std::fs::read_to_string(&good).expect("saved"), "fine");
    assert!(idle(&root, cx));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Close the window of a session that is not remembered, which must ask.
fn close_window(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    root.update(cx, |view, cx| {
        view.update_settings(cx, |s| s.remember_session = false);
    });
    let may_close =
        cx.update(|window, cx| root.update(cx, |view, cx| view.on_should_close(window, cx)));
    assert!(!may_close);
    draw_root(root, cx);
}

#[gpui::test]
fn a_window_close_saves_one_discards_one_and_goes(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    let ids_before = three_unsaved(&root, cx);
    let dir = temp_dir("walk-window");
    script_dialog(&root, cx, dir.clone(), &[]);

    close_window(&root, cx);
    assert_eq!(asking(&root, cx), Some(ids_before[0]));
    press(&root, cx, "confirm-save");
    assert_eq!(asking(&root, cx), Some(ids_before[1]));
    press(&root, cx, "confirm-dont-save");
    assert_eq!(
        ids(&root, cx),
        ids_before,
        "nothing goes until all are answered"
    );
    assert_eq!(asking(&root, cx), Some(ids_before[2]));
    press(&root, cx, "confirm-dont-save");

    assert_eq!(window_count(cx), 0);
    assert!(dir.join("alpha.txt").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The last answer is a save, so the window is removed after the write
/// lands, from code that has no `Window` in hand.
#[gpui::test]
fn a_window_close_that_ends_in_a_save_goes_without_panicking(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    three_unsaved(&root, cx);
    let dir = temp_dir("walk-window-save");
    script_dialog(&root, cx, dir.clone(), &[]);

    close_window(&root, cx);
    for _ in 0..3 {
        press(&root, cx, "confirm-save");
    }
    assert_eq!(window_count(cx), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn saving_the_last_unsaved_tab_closes_the_window(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    let dir = temp_dir("walk-last");
    script_dialog(&root, cx, dir.clone(), &[]);
    let id = root.update(cx, |view, _cx| {
        view.tabs[0].buffer.insert_text("only ");
        view.tabs[0].refresh_dirty();
        view.tabs[0].id
    });

    cx.update(|window, cx| root.update(cx, |view, cx| view.close_tab_by_id(id, window, cx)));
    press(&root, cx, "confirm-save");
    assert_eq!(window_count(cx), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a_window_close_abandoned_at_any_step_loses_nothing(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    let tabs = three_unsaved(&root, cx);
    let dir = temp_dir("walk-abandon");
    script_dialog(&root, cx, dir.clone(), &["bravo.txt"]);
    let texts = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&root, |view, _cx| {
            view.tabs
                .iter()
                .map(|t| (t.buffer.text(), t.dirty))
                .collect::<Vec<_>>()
        })
    };
    let before = texts(cx);

    // Cancel on the second question, after giving up the first.
    close_window(&root, cx);
    press(&root, cx, "confirm-dont-save");
    press(&root, cx, "confirm-cancel");
    assert!(idle(&root, cx));
    assert_eq!(banner(&root, cx), None);
    assert_eq!(texts(cx), before);

    // Declining the Save As dialog of the second tab does the same.
    close_window(&root, cx);
    press(&root, cx, "confirm-dont-save");
    assert_eq!(asking(&root, cx), Some(tabs[1]));
    press(&root, cx, "confirm-save");
    assert!(idle(&root, cx));
    assert_eq!(banner(&root, cx), None);
    assert_eq!(texts(cx), before);
    assert_eq!(window_count(cx), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a_window_close_stops_on_a_failed_or_outrun_save(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    three_unsaved(&root, cx);
    let dir = temp_dir("walk-stop");
    script_dialog(&root, cx, dir.clone(), &[]);

    root.update(cx, |view, _cx| {
        view.tabs[0].encoding = Encoding::Windows1252
    });
    root.update(cx, |view, _cx| view.tabs[0].buffer.insert_text("漢"));
    close_window(&root, cx);
    press(&root, cx, "confirm-save");
    let message = banner(&root, cx).expect("the refusal");
    assert!(message.contains("Could not save"), "{message}");
    assert!(idle(&root, cx));

    // Typed into after the save was taken: the window stays.
    root.update(cx, |view, _cx| view.tabs[0].encoding = Encoding::Utf8);
    close_window(&root, cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            view.confirm_save(cx);
            view.tabs[0].buffer.insert_text("later ");
            view.tabs[0].refresh_dirty();
        })
    });
    cx.run_until_parked();
    let message = banner(&root, cx).expect("why it stayed");
    assert!(
        message.contains("changed while it was being saved"),
        "{message}"
    );
    assert!(idle(&root, cx));
    assert_eq!(window_count(cx), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn an_older_autosave_cannot_bring_back_what_a_window_close_discarded(
    cx: &mut gpui::TestAppContext,
) {
    let (root, cx) = setup_root_view(cx);
    give_real_handle(&root, cx);
    three_unsaved(&root, cx);
    let dir = temp_dir("walk-race");
    script_dialog(&root, cx, dir.clone(), &[]);
    let (store, generation, manifest, buffers) = cx.update(|_window, cx| {
        let shared = root.read(cx).shared.clone();
        let store = crate::session::SessionStore::new(dir.join("config"));
        {
            let mut s = crate::ui::lock_shared(&shared);
            s.store = store.clone();
            s.roots.push(root.downgrade());
        }
        root.update(cx, |view, cx| {
            let (manifest, buffers) = view.build_session_snapshot(cx);
            let generation = store.claim_save_generation();
            (store.clone(), generation, manifest, buffers)
        })
    });

    cx.update(|_window, cx| root.update(cx, |view, cx| view.begin_window_close(cx)));
    press(&root, cx, "confirm-save");
    press(&root, cx, "confirm-dont-save");
    press(&root, cx, "confirm-dont-save");
    assert_eq!(window_count(cx), 0);

    store
        .save_session_generation(generation, &manifest, &buffers)
        .expect("a stale write is ignored");
    assert!(
        store.load_session().is_none(),
        "the discarded tabs must not return"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a_newer_close_replaces_one_waiting_on_a_conflict(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let dir = temp_dir("walk-replaced");
    let tabs = two_conflicted(&root, cx, &dir);
    let close = |cx: &mut gpui::VisualTestContext, id: u64| {
        cx.update(|window, cx| root.update(cx, |view, cx| view.close_tab_by_id(id, window, cx)));
    };

    close(cx, tabs[0]);
    press(&root, cx, "confirm-save");
    assert!(cx.read_entity(&root, |view, _cx| view.pending_save_conflict.is_some()));

    close(cx, tabs[1]);
    assert!(cx.read_entity(&root, |view, _cx| {
        view.pending_save_conflict.is_none() && view.save_queue.is_empty()
    }));
    assert_eq!(asking(&root, cx), Some(tabs[1]));
    press(&root, cx, "confirm-dont-save");
    assert_eq!(ids(&root, cx), [tabs[0]]);
    assert!(idle(&root, cx));
    let _ = std::fs::remove_dir_all(&dir);
}
