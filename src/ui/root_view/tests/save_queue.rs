use super::*;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("scintilla-queue-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    dir
}

/// Replace the Save As dialog: names in `declined` are cancelled, others
/// are saved under `dir`. Returns the names asked for, in order.
pub(super) fn script_dialog(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
    dir: PathBuf,
    declined: &'static [&'static str],
) -> Rc<RefCell<Vec<String>>> {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let log = asked.clone();
    root.update(cx, |view, _cx| {
        view.save_dialog = Rc::new(move |name: &str| {
            log.borrow_mut().push(name.to_owned());
            (!declined.contains(&name)).then(|| dir.join(name))
        });
    });
    asked
}

/// Three unsaved untitled tabs; the last is active.
pub(super) fn three_unsaved(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<u64> {
    root.update(cx, |view, cx| {
        for (i, text) in ["alpha", "bravo", "charlie"].into_iter().enumerate() {
            if i > 0 {
                view.new_tab(cx);
            }
            let tab = &mut view.tabs[i];
            let end = tab.buffer.len_chars();
            tab.buffer.set_selection(0, end);
            tab.buffer.insert_text(text);
            tab.refresh_dirty();
        }
        view.tabs.iter().map(|t| t.id).collect()
    })
}

/// Paint, then deliver the next frame as the platform would.
pub(super) fn next_frame(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    draw_root(root, cx);
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    cx.run_until_parked();
}

pub(super) fn banner(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
) -> Option<String> {
    cx.read_entity(root, |view, _cx| match &view.banner {
        Some(Banner::Error(message)) => Some(message.clone()),
        Some(Banner::ExternalChanged { .. }) => Some("external".to_owned()),
        None => None,
    })
}

pub(super) fn active(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> usize {
    cx.read_entity(root, |view, _cx| view.active)
}

fn queue_is_idle(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> bool {
    cx.read_entity(root, |view, _cx| {
        view.save_queue.is_empty()
            && view.close_walk.is_none()
            && view.pending_save_conflict.is_none()
    })
}

#[gpui::test]
fn save_all_skips_a_declined_tab_quietly_and_shows_each_one(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    three_unsaved(&root, cx);
    let dir = temp_dir("saveall");
    let asked = script_dialog(&root, cx, dir.clone(), &["alpha.txt"]);

    cx.update(|window, cx| root.update(cx, |view, cx| view.save_all(window, cx)));
    assert_eq!(active(&root, cx), 0, "the first tab is shown");
    assert!(asked.borrow().is_empty(), "not asked before it is painted");

    next_frame(&root, cx);
    assert_eq!(*asked.borrow(), ["alpha.txt"]);
    assert_eq!(active(&root, cx), 1, "declined, so on to the next");

    next_frame(&root, cx);
    assert_eq!(*asked.borrow(), ["alpha.txt", "bravo.txt"]);
    assert_eq!(active(&root, cx), 2);

    next_frame(&root, cx);
    assert_eq!(*asked.borrow(), ["alpha.txt", "bravo.txt", "charlie.txt"]);
    assert_eq!(banner(&root, cx), None);
    assert!(queue_is_idle(&root, cx));
    let dirty = cx.read_entity(&root, |view, _cx| {
        view.tabs.iter().map(|t| t.dirty).collect::<Vec<_>>()
    });
    assert_eq!(dirty, [true, false, false]);
    assert_eq!(
        std::fs::read_to_string(dir.join("bravo.txt")).expect("saved"),
        "bravo"
    );
    assert!(!dir.join("alpha.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn saving_the_visible_tab_asks_at_once_and_declining_is_quiet(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    three_unsaved(&root, cx);
    let asked = script_dialog(&root, cx, temp_dir("single"), &["charlie.txt"]);

    cx.update(|window, cx| root.update(cx, |view, cx| view.save_active(window, cx)));
    assert_eq!(*asked.borrow(), ["charlie.txt"]);
    assert_eq!(banner(&root, cx), None);
    assert!(queue_is_idle(&root, cx));
}

#[gpui::test]
fn a_save_from_settings_returns_to_the_editor_before_asking(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    three_unsaved(&root, cx);
    let asked = script_dialog(&root, cx, temp_dir("settings"), &["charlie.txt"]);

    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.open_settings(window, cx);
            view.save_active(window, cx);
        })
    });
    assert!(cx.read_entity(&root, |view, _cx| view.stage == Stage::Editor));
    assert!(asked.borrow().is_empty());
    next_frame(&root, cx);
    assert_eq!(*asked.borrow(), ["charlie.txt"]);
}

/// Two file tabs, both edited here and then changed on disk.
pub(super) fn two_conflicted(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
    dir: &std::path::Path,
) -> Vec<u64> {
    let ids = root.update(cx, |view, cx| {
        view.new_tab(cx);
        for (i, name) in ["one.txt", "two.txt"].into_iter().enumerate() {
            let path = dir.join(name);
            std::fs::write(&path, "seed").expect("seed");
            let loaded = crate::file_io::load_file(&path).expect("load");
            let tab = &mut view.tabs[i];
            tab.path = Some(path);
            tab.disk_modified = loaded.modified;
            tab.disk_len = loaded.len;
            tab.buffer.insert_text("!");
            tab.refresh_dirty();
        }
        view.tabs.iter().map(|t| t.id).collect()
    });
    for name in ["one.txt", "two.txt"] {
        std::fs::write(dir.join(name), "changed elsewhere").expect("external edit");
    }
    ids
}

#[gpui::test]
fn cancelling_a_conflict_moves_to_the_next_tab_without_a_banner(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let dir = temp_dir("conflict");
    let ids = two_conflicted(&root, cx, &dir);
    let asked_about = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&root, |view, _cx| {
            view.pending_save_conflict.as_ref().map(|c| c.tab_id)
        })
    };

    cx.update(|window, cx| root.update(cx, |view, cx| view.save_all(window, cx)));
    assert_eq!((asked_about(cx), active(&root, cx)), (Some(ids[0]), 0));

    cx.update(|_window, cx| root.update(cx, |view, cx| view.cancel_save_conflict(cx)));
    assert_eq!((asked_about(cx), active(&root, cx)), (Some(ids[1]), 1));
    assert_eq!(banner(&root, cx), None);

    cx.update(|_window, cx| root.update(cx, |view, cx| view.cancel_save_conflict(cx)));
    assert!(queue_is_idle(&root, cx));
    assert_eq!(banner(&root, cx), None);
    for name in ["one.txt", "two.txt"] {
        let on_disk = std::fs::read_to_string(dir.join(name)).expect("read");
        assert_eq!(on_disk, "changed elsewhere");
    }

    // A tab close skips each the same way and asks about the next.
    let asking =
        |cx: &mut gpui::VisualTestContext| cx.read_entity(&root, |view, _cx| view.pending_confirm);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.close_tabs_by_ids(ids.clone(), window, cx)
        })
    });
    for id in &ids {
        assert_eq!(asking(cx), Some(*id));
        cx.update(|_window, cx| {
            root.update(cx, |view, cx| {
                view.confirm_save(cx);
                view.cancel_save_conflict(cx);
            })
        });
        assert_eq!(banner(&root, cx), None);
    }
    assert_eq!(asking(cx), None);
    assert!(queue_is_idle(&root, cx));
    assert_eq!(cx.read_entity(&root, |view, _cx| view.tabs.len()), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn save_all_continues_past_failed_tabs_and_reports_errors(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let dir = temp_dir("save-error");
    let bad1 = dir.join("bad1.txt");
    let good = dir.join("good.txt");
    let bad2 = dir.join("bad2.txt");
    for p in [&bad1, &good, &bad2] {
        std::fs::write(p, "seed").expect("seed");
    }

    let ids = root.update(cx, |view, cx| {
        view.new_tab(cx);
        view.new_tab(cx);
        let setup = [
            (&bad1, crate::file_io::Encoding::Windows1252, "hello 😀"),
            (&good, crate::file_io::Encoding::Utf8, "saved cleanly"),
            (&bad2, crate::file_io::Encoding::Windows1252, "日本語"),
        ];
        for (i, (path, enc, text)) in setup.into_iter().enumerate() {
            let loaded = crate::file_io::load_file(path).expect("load");
            let tab = &mut view.tabs[i];
            tab.path = Some(path.clone());
            tab.disk_modified = loaded.modified;
            tab.disk_len = loaded.len;
            tab.encoding = enc;
            let end = tab.buffer.len_chars();
            tab.buffer.set_selection(0, end);
            tab.buffer.insert_text(text);
            tab.refresh_dirty();
        }
        view.tabs.iter().map(|t| t.id).collect::<Vec<_>>()
    });

    // Plain Save All: both Windows-1252 lossy saves fail, but `good.txt`
    // in between still saves and the banner summarizes both errors.
    cx.update(|window, cx| root.update(cx, |view, cx| view.save_all(window, cx)));
    cx.run_until_parked();

    assert!(queue_is_idle(&root, cx));
    let dirty = cx.read_entity(&root, |view, _cx| {
        view.tabs.iter().map(|t| t.dirty).collect::<Vec<_>>()
    });
    assert_eq!(dirty, [true, false, true]);
    assert_eq!(
        std::fs::read_to_string(&good).expect("read good"),
        "saved cleanly"
    );
    assert_eq!(std::fs::read_to_string(&bad1).expect("read bad1"), "seed");
    let msg = banner(&root, cx).expect("error banner");
    assert!(msg.contains("bad1.txt"), "got: {msg}");
    assert!(msg.contains("(+1 more)"), "got: {msg}");

    // A tab close reports the failure, leaves that tab open and asks
    // about the next one without touching it.
    root.update(cx, |view, _cx| {
        let tab = &mut view.tabs[1];
        tab.buffer.insert_text("!");
        tab.refresh_dirty();
        view.banner = None;
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.close_tabs_by_ids(vec![ids[0], ids[1]], window, cx);
            view.confirm_save(cx);
        })
    });
    cx.run_until_parked();

    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.pending_confirm),
        Some(ids[1])
    );
    assert_eq!(cx.read_entity(&root, |view, _cx| view.tabs.len()), 3);
    assert_eq!(
        std::fs::read_to_string(&good).expect("still previous content"),
        "saved cleanly"
    );
    let close_msg = banner(&root, cx).expect("close error banner");
    assert!(close_msg.contains("bad1.txt"), "got: {close_msg}");
    assert!(!close_msg.contains("(+1 more)"), "got: {close_msg}");

    let _ = std::fs::remove_dir_all(&dir);
}
