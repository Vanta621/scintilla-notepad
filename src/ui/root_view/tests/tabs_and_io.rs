use super::super::tabs_io::save_needs_conflict_check;
use super::*;

#[test]
fn close_decision_truth_table() {
    assert_eq!(
        decide_close(1, true, true),
        CloseAction::CloseAndSaveSession
    );
    assert_eq!(
        decide_close(1, true, false),
        CloseAction::CloseAndSaveSession
    );
    assert_eq!(decide_close(1, false, true), CloseAction::PromptSave);
    assert_eq!(
        decide_close(1, false, false),
        CloseAction::CloseAndClearSession
    );
    assert_eq!(
        decide_close(2, true, false),
        CloseAction::CloseWithoutSessionWrite
    );
    assert_eq!(
        decide_close(2, false, false),
        CloseAction::CloseWithoutSessionWrite
    );
    assert_eq!(decide_close(2, true, true), CloseAction::PromptSave);
    assert_eq!(decide_close(2, false, true), CloseAction::PromptSave);
    assert_eq!(
        decide_close(3, true, false),
        CloseAction::CloseWithoutSessionWrite
    );
    assert_eq!(decide_close(3, false, true), CloseAction::PromptSave);
}

#[test]
fn unsaved_detection_empty_untitled_and_saved_files() {
    let mut empty = tab(None, "");
    assert!(!empty.has_unsaved_changes());
    empty.eol = LineEnding::Lf;
    empty.refresh_dirty();
    assert!(!empty.has_unsaved_changes());
    assert!(!empty.dirty);

    let mut scratch = tab(None, "");
    scratch.buffer.insert_text("x");
    scratch.refresh_dirty();
    assert!(scratch.has_unsaved_changes());
    assert!(scratch.dirty);
    scratch.buffer.backspace();
    scratch.refresh_dirty();
    assert!(!scratch.has_unsaved_changes());
    assert!(!scratch.dirty);

    let path = Some(PathBuf::from("note.txt"));
    assert!(!tab(path.clone(), "same").has_unsaved_changes());
    let mut changed = tab(path.clone(), "same");
    changed.buffer.insert_text("X");
    assert!(changed.has_unsaved_changes());
    changed.buffer.undo();
    changed.refresh_dirty();
    assert!(
        !changed.has_unsaved_changes(),
        "undo back to the saved version clears dirty"
    );
    let mut emptied = tab(path.clone(), "same");
    emptied.buffer.set_text("");
    assert!(emptied.has_unsaved_changes());
    let mut empty_file = tab(path, "");
    empty_file.eol = LineEnding::Lf;
    assert!(empty_file.has_unsaved_changes());
}

#[test]
fn snapshot_file_skips_only_clean_path_tabs() {
    let path = Some(PathBuf::from("note.txt"));
    assert_eq!(
        RootView::snapshot_file_for_tab(&tab(path.clone(), "same"), 3),
        None,
        "clean path-backed tab restores from disk, no slot needed"
    );
    let mut changed = tab(path, "same");
    changed.buffer.insert_text("X");
    assert_eq!(
        RootView::snapshot_file_for_tab(&changed, 3),
        Some("tab-3.txt".to_owned()),
        "dirty path tab keeps its snapshot slot"
    );
    assert_eq!(
        RootView::snapshot_file_for_tab(&tab(None, "scratch"), 0),
        Some("tab-0.txt".to_owned()),
        "untitled tab with text keeps its slot"
    );
    assert_eq!(
        RootView::snapshot_file_for_tab(&tab(None, ""), 1),
        Some("tab-1.txt".to_owned()),
        "empty untitled tab keeps its slot"
    );
}

#[test]
fn untitled_display_title_allows_filename_invalid_punctuation() {
    let table = "| Category | Core Question It Answers |";
    assert_eq!(tab(None, table).display_name(), table);
    assert_eq!(
        tab(None, "https://example.com").display_name(),
        "https://example.com"
    );
    assert_eq!(tab(None, "<h1>Title</h1>").display_name(), "<h1>Title</h1>");
    assert_eq!(tab(None, "\nbody").display_name(), "Untitled");
}

#[test]
fn untitled_display_title_derives_from_first_line_and_caches_by_version() {
    let mut t = tab(None, "");
    assert_eq!(t.display_name(), "Untitled");
    {
        let cache = t.untitled_display_title_cache.borrow();
        let (version, title) = cache.as_ref().expect("empty title cached");
        assert_eq!(*version, t.buffer.version());
        assert!(title.is_none());
    }

    let table = "  | Category | Core Question It Answers |\nmore";
    t.buffer.set_text(table);
    let table_version = t.buffer.version();
    assert_eq!(t.display_name(), "| Category | Core Question It Answers |");
    assert_eq!(t.display_name(), "| Category | Core Question It Answers |");
    {
        let cache = t.untitled_display_title_cache.borrow();
        let (version, title) = cache.as_ref().expect("derived title cached");
        assert_eq!(*version, table_version);
        assert_eq!(
            title.as_deref(),
            Some("| Category | Core Question It Answers |")
        );
    }

    t.buffer.set_text("\nonly body text");
    let empty_version = t.buffer.version();
    assert_eq!(t.display_name(), "Untitled");
    {
        let cache = t.untitled_display_title_cache.borrow();
        let (version, title) = cache.as_ref().expect("none title cached");
        assert_eq!(*version, empty_version);
        assert!(title.is_none());
    }
}

#[test]
fn untitled_display_title_keeps_tabs_as_spaces() {
    assert_eq!(tab(None, "before\tafter").display_name(), "before after");
    assert_eq!(tab(None, "a\u{01}b\u{7F}c").display_name(), "abc");
}

#[test]
fn save_dialog_filename_uses_strict_safe_stem_only_for_untitled_tabs() {
    assert_eq!(tab(None, "").save_dialog_filename(), "Untitled");
    assert_eq!(tab(None, "   ").save_dialog_filename(), "Untitled");
    assert_eq!(
        tab(None, "| Category | Core Question It Answers |").save_dialog_filename(),
        "Untitled"
    );
    assert_eq!(
        tab(None, "<h1>Title</h1>").save_dialog_filename(),
        "Untitled"
    );
    assert_eq!(
        tab(None, "https://example.com").save_dialog_filename(),
        "https.txt"
    );
    assert_eq!(
        tab(None, "Note 12/16").save_dialog_filename(),
        "Note 12.txt"
    );
    assert_eq!(tab(None, "foo. . ").save_dialog_filename(), "foo.txt");
    for reserved in ["CON", "nul.txt", "LPT1", "com9.log"] {
        assert_eq!(
            tab(None, reserved).save_dialog_filename(),
            "Untitled",
            "{reserved:?} must never be proposed as a Save As filename"
        );
    }

    let saved = tab(
        Some(PathBuf::from("folder").join("diary.txt")),
        "Different first line",
    );
    assert_eq!(saved.display_name(), "diary.txt");
    assert_eq!(saved.save_dialog_filename(), "diary.txt");
}

#[test]
fn restored_untitled_tab_reads_dirty() {
    let restored = RootView::build_tab(
        1,
        TabInit {
            path: None,
            text: "scratch note".into(),
            saved_text: Rope::new(),
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        },
    );
    assert!(
        restored.has_unsaved_changes(),
        "restored untitled content is unsaved work and must prompt on close"
    );
    assert_eq!(restored.display_name(), "scratch note");
    assert_eq!(restored.save_dialog_filename(), "scratch note.txt");
    let clean = RootView::build_tab(
        2,
        TabInit {
            path: Some(PathBuf::from("note.txt")),
            text: "same".into(),
            saved_text: "same".into(),
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 5,
        },
    );
    assert!(!clean.has_unsaved_changes());
}

#[gpui::test]
fn save_conflict_pauses_until_overwrite(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("scintilla-conflict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let path = dir.join("conflict.txt");
    std::fs::write(&path, "one").expect("seed file");
    let loaded = crate::file_io::load_file(&path).expect("load seed");

    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            let tab = &mut view.tabs[view.active];
            tab.path = Some(path.clone());
            tab.disk_modified = loaded.modified;
            tab.disk_len = loaded.len;
            tab.buffer.insert_text("!");
            tab.refresh_dirty();
        });
    });
    // Someone else edits the file after the tab recorded its stamp.
    std::fs::write(&path, "external-change").expect("external edit");
    cx.update(|window, cx| {
        root.update(cx, |view, cx| view.save_active(window, cx));
    });
    assert!(
        cx.read_entity(&root, |view, _cx| view.pending_save_conflict.is_some()),
        "an external change must pause the queued save"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "external-change",
        "nothing may be written before the user decides"
    );

    cx.update(|_window, cx| {
        root.update(cx, |view, cx| view.resolve_save_conflict_overwrite(cx));
    });
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "!hello needle world"
    );
    assert!(cx.read_entity(&root, |view, _cx| view.pending_save_conflict.is_none()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn external_drop_is_ignored_while_confirm_modal_is_open(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let dir = std::env::temp_dir().join(format!("scintilla-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let path = dir.join("drop.txt");
    std::fs::write(&path, "dropped").expect("seed");
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.pending_confirm = Some(SaveCompletion::CloseWindow);
            assert!(
                !view.handle_external_paths(vec![path.clone()], window, cx),
                "a drop behind the modal is refused"
            );
        });
    });
    cx.run_until_parked();
    let (opened, pending) = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs.iter().any(|t| t.buffer.text() == "dropped"),
            view.pending_confirm.is_some(),
        )
    });
    assert!(!opened, "no tab may open behind the modal");
    assert!(pending);
    // Once the modal is gone the same drop is accepted.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.pending_confirm = None;
            assert!(view.handle_external_paths(vec![path.clone()], window, cx));
        });
    });
    cx.run_until_parked();
    let opened = cx.read_entity(&root, |view, _cx| {
        view.tabs.iter().any(|t| t.buffer.text() == "dropped")
    });
    assert!(opened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn missing_recent_file_is_pruned_and_reported(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let missing = std::env::temp_dir().join(format!(
        "scintilla-missing-recent-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&missing);
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            let mut s = crate::ui::lock_shared(&view.shared);
            s.recent.files = vec![missing.clone()];
        });
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.open_paths(vec![missing.clone()], false, window, cx);
        });
    });
    cx.run_until_parked();
    let (recent, banner) = cx.read_entity(&root, |view, _cx| {
        let recent = crate::ui::lock_shared(&view.shared).recent.files.clone();
        let banner = match &view.banner {
            Some(Banner::Error(message)) => Some(message.clone()),
            _ => None,
        };
        (recent, banner)
    });
    assert!(!recent.contains(&missing), "stale entry pruned: {recent:?}");
    let banner = banner.expect("the open error is still shown");
    assert!(banner.contains("Could not open"), "banner: {banner}");
}

#[gpui::test]
fn batch_open_errors_summarize_and_replace_only_error_banners(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let dir = std::env::temp_dir().join(format!("scintilla-batch-{}", std::process::id()));
    let missing_one = dir.join("missing-one.txt");
    let missing_two = dir.join("missing-two.txt");
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            view.banner = Some(Banner::Error("older error".to_owned()));
        });
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.open_paths(
                vec![missing_one.clone(), missing_two.clone()],
                false,
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    let banner = cx.read_entity(&root, |view, _cx| match &view.banner {
        Some(Banner::Error(message)) => message.clone(),
        _ => String::new(),
    });
    assert!(banner.contains("missing-one"), "banner: {banner}");
    assert!(banner.contains("(+1 more)"), "banner: {banner}");

    // An external-change notice is not clobbered by an open error.
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            view.banner = Some(Banner::ExternalChanged {
                path: PathBuf::from("gone.txt"),
            });
        });
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.open_paths(vec![missing_one], false, window, cx);
        });
    });
    cx.run_until_parked();
    let still_external = cx.read_entity(&root, |view, _cx| {
        matches!(&view.banner, Some(Banner::ExternalChanged { .. }))
    });
    assert!(still_external);
}

#[test]
fn save_conflict_only_for_plain_saves_to_existing_unconfirmed_paths() {
    let path = PathBuf::from("note.txt");
    let existing = Some(path.as_path());
    assert!(save_needs_conflict_check(existing, false, None, 7));
    assert!(
        !save_needs_conflict_check(existing, true, None, 7),
        "Save As is an explicit path choice"
    );
    assert!(
        !save_needs_conflict_check(None, false, None, 7),
        "untitled saves open a dialog"
    );
    assert!(
        !save_needs_conflict_check(existing, false, Some(7), 7),
        "Overwrite confirms exactly the tab it was answered for"
    );
    assert!(
        save_needs_conflict_check(existing, false, Some(8), 7),
        "a confirmation must not leak to another tab"
    );
}

#[test]
fn encoding_or_eol_switch_marks_tab_dirty_until_saved() {
    let mut tab = RootView::build_tab(
        1,
        TabInit {
            path: Some(PathBuf::from("note.txt")),
            text: "x\n".into(),
            saved_text: "x\n".into(),
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 2,
        },
    );
    assert!(!tab.has_unsaved_changes());
    tab.encoding = Encoding::Utf16Be;
    tab.refresh_dirty();
    assert!(tab.dirty, "encoding change must mark the tab dirty");
    // Reverting clears it: dirty compares against the saved baseline.
    tab.encoding = Encoding::Utf8;
    tab.refresh_dirty();
    assert!(!tab.dirty);
    tab.eol = LineEnding::Lf;
    tab.refresh_dirty();
    assert!(tab.dirty, "EOL change must mark the tab dirty");
}

#[test]
fn save_writes_tab_encoding_and_eol_not_the_old_file_ones() {
    let dir = std::env::temp_dir().join(format!("scintilla-save-enc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let path = dir.join("chosen.txt");
    // On disk: UTF-8/CRLF. The tab chose UTF-16 LE/LF, and that choice
    // must win over re-detecting the file being replaced.
    crate::file_io::save_file_atomic(&path, &"old\n".into(), Encoding::Utf8, LineEnding::Crlf)
        .expect("seed file");
    let tab = RootView::build_tab(
        1,
        TabInit {
            path: Some(path.clone()),
            text: "new\nline\n".into(),
            saved_text: "old\n".into(),
            encoding: Encoding::Utf16Le,
            eol: LineEnding::Lf,
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 4,
        },
    );
    assert!(tab.has_unsaved_changes());
    let outcome = RootView::run_save_job(RootView::save_job_for(&tab, path.clone()));
    assert!(outcome.result.is_ok(), "save failed: {:?}", outcome.result);
    let loaded = crate::file_io::load_file(&path).expect("load back");
    assert_eq!(loaded.encoding, Encoding::Utf16Le);
    assert_eq!(loaded.eol, LineEnding::Lf);
    assert_eq!(loaded.text, "new\nline\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_untitled_tabs_use_the_settings_defaults() {
    let settings = crate::session::Settings {
        default_encoding: Encoding::Utf16Le,
        default_eol: LineEnding::Lf,
        ..Default::default()
    };
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(std::env::temp_dir()),
        settings,
        crate::session::RecentState::default(),
        None,
        None,
    );
    let tab = RootView::make_untitled_tab(&shared);
    assert_eq!(tab.encoding, Encoding::Utf16Le);
    assert_eq!(tab.eol, LineEnding::Lf);
    assert_eq!(tab.saved_encoding, Encoding::Utf16Le);
    assert_eq!(tab.saved_eol, LineEnding::Lf);
    assert!(!tab.has_unsaved_changes(), "a fresh tab is not dirty");
}

#[test]
fn tab_drop_beyond_strip_respects_hysteresis_for_topbar_and_sidebar() {
    use crate::ui::render::tab_drop_beyond_strip;
    use gpui::{Bounds, point, px, size};

    let top_strip = Bounds::new(point(px(10.0), px(32.0)), size(px(500.0), px(34.0)));
    // Inside or slight slip stays in reorder mode.
    assert!(!tab_drop_beyond_strip(
        top_strip,
        point(px(200.0), px(50.0)),
        true
    ));
    assert!(!tab_drop_beyond_strip(
        top_strip,
        point(px(200.0), px(100.0)),
        true
    ));
    // Pulling well down into the editor triggers detach.
    assert!(tab_drop_beyond_strip(
        top_strip,
        point(px(200.0), px(120.0)),
        true
    ));

    let side_strip = Bounds::new(point(px(0.0), px(64.0)), size(px(260.0), px(500.0)));
    assert!(!tab_drop_beyond_strip(
        side_strip,
        point(px(280.0), px(200.0)),
        false
    ));
    assert!(tab_drop_beyond_strip(
        side_strip,
        point(px(320.0), px(200.0)),
        false
    ));
}

#[test]
fn tab_reorder_target_computes_exact_before_and_after_slots() {
    use crate::ui::render::compute_tab_reorder_target;

    // [A(0), B(1), C(2)] dragging A (from = 0):
    assert_eq!(compute_tab_reorder_target(0, 0, false, 3), None);
    assert_eq!(compute_tab_reorder_target(0, 0, true, 3), None);
    assert_eq!(compute_tab_reorder_target(0, 1, false, 3), None); // before B == already 0
    assert_eq!(compute_tab_reorder_target(0, 1, true, 3), Some(1)); // after B -> [B, A, C]
    assert_eq!(compute_tab_reorder_target(0, 2, false, 3), Some(1)); // before C -> [B, A, C]
    assert_eq!(compute_tab_reorder_target(0, 2, true, 3), Some(2)); // after C -> [B, C, A]

    // [A(0), B(1), C(2)] dragging C (from = 2):
    assert_eq!(compute_tab_reorder_target(2, 0, false, 3), Some(0)); // before A -> [C, A, B]
    assert_eq!(compute_tab_reorder_target(2, 0, true, 3), Some(1)); // after A -> [A, C, B]
    assert_eq!(compute_tab_reorder_target(2, 1, false, 3), Some(1)); // before B -> [A, C, B]
    assert_eq!(compute_tab_reorder_target(2, 1, true, 3), None); // after B == already 2
    assert_eq!(compute_tab_reorder_target(2, 2, false, 3), None);
}

#[gpui::test]
fn closing_last_clean_tab_closes_window_like_win11_notepad(cx: &mut gpui::TestAppContext) {
    let (root, vcx) = setup_root_view_with_text(cx, String::new());
    let tab_id = vcx.read_entity(&root, |view, _cx| view.tabs[0].id);
    assert_eq!(vcx.cx.update(|cx| cx.windows().len()), 1);

    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.close_tab_by_id(tab_id, window, cx);
        });
    });
    vcx.cx.run_until_parked();
    assert_eq!(
        vcx.cx.update(|cx| cx.windows().len()),
        0,
        "closing the last clean tab must close the window"
    );
}

#[gpui::test]
fn closing_last_dirty_tab_prompts_then_closes_window_on_dont_save(cx: &mut gpui::TestAppContext) {
    let (root, vcx) = setup_root_view_with_text(cx, String::new());
    let tab_id = vcx.update(|_w, cx| {
        root.update(cx, |view, _cx| {
            let tab = &mut view.tabs[0];
            tab.buffer.insert_text("unsaved work");
            tab.refresh_dirty();
            tab.id
        })
    });

    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.close_tab_by_id(tab_id, window, cx);
        });
    });
    assert!(
        vcx.read_entity(&root, |view, _cx| view.pending_confirm.is_some()),
        "closing a dirty last tab must prompt before closing the window"
    );
    assert_eq!(vcx.cx.update(|cx| cx.windows().len()), 1);

    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.confirm_dont_save(window, cx);
        });
    });
    vcx.cx.run_until_parked();
    assert_eq!(
        vcx.cx.update(|cx| cx.windows().len()),
        0,
        "confirming Don't Save on the last tab must close the window"
    );
}

#[gpui::test]
fn tab_transfer_preserves_undo_history_and_blocks_during_save_or_modal(
    cx: &mut gpui::TestAppContext,
) {
    let (root_a, vcx_a) = setup_root_view_with_text(cx, "alpha".to_owned());
    let lines: String = (0..60).map(|i| format!("line {i}\n")).collect();
    let moved_id = vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("active tab");
            tab.buffer.insert_text(&lines);
            tab.buffer.insert_text("tail");
            tab.scroll_line = 7;
            tab.refresh_dirty();
            tab.id
        })
    });

    // Guard: blocked while save_in_flight or pending_confirm is active.
    vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, _cx| {
            view.save_in_flight = true;
            assert!(!view.can_transfer_tab(moved_id));
            view.save_in_flight = false;
            view.pending_confirm = Some(SaveCompletion::CloseWindow);
            assert!(!view.can_transfer_tab(moved_id));
            view.pending_confirm = None;
            assert!(view.can_transfer_tab(moved_id));
        });
    });

    // Detach into a brand-new window.
    let detached = vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, cx| {
            view.detach_tab_to_new_window(moved_id, Some((160.0, 120.0)), cx)
        })
    });
    assert!(detached);
    vcx_a.cx.run_until_parked();

    assert_eq!(vcx_a.read_entity(&root_a, |v, _| v.tabs.len()), 1);
    assert_eq!(
        vcx_a.cx.update(|cx| cx.windows().len()),
        2,
        "detaching from a 2-tab window must spawn a second window"
    );

    // Detaching the sole remaining tab in Window A must be a no-op.
    let sole_id = vcx_a.read_entity(&root_a, |v, _| v.tabs[0].id);
    let detached_sole = vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, cx| {
            view.detach_tab_to_new_window(sole_id, Some((200.0, 200.0)), cx)
        })
    });
    assert!(
        !detached_sole,
        "detaching the sole tab of a 1-tab window must be a no-op"
    );

    // Find the newly opened Window B and verify undo history + dirty + scroll survived zero-copy.
    let root_b = vcx_a.cx.update(|cx| {
        let roots = crate::ui::lock_shared(&root_a.read(cx).shared)
            .roots
            .clone();
        roots
            .into_iter()
            .filter_map(|w| w.upgrade())
            .find(|e| e.entity_id() != root_a.entity_id())
            .expect("second window RootView")
    });
    let expected_full = format!("{lines}tail");
    vcx_a.cx.update(|cx| {
        root_b.update(cx, |view, _cx| {
            assert_eq!(view.tabs.len(), 1);
            let tab = &mut view.tabs[0];
            assert_eq!(tab.id, moved_id);
            assert_eq!(tab.buffer.text(), expected_full);
            assert!(tab.dirty);
            assert_eq!(tab.scroll_line, 7);
            assert!(
                tab.buffer.undo(),
                "undo history must survive zero-copy detach"
            );
            assert_ne!(tab.buffer.text(), expected_full);
        });
    });

    // Re-attach Window A's sole tab into Window B: A must close silently, B now holds 2 tabs.
    let transferred = vcx_a.update(|window, cx| {
        root_a.update(cx, |view, cx| {
            view.transfer_tab_to_target(sole_id, root_b.clone(), None, window, cx)
        })
    });
    assert!(transferred);
    vcx_a.cx.run_until_parked();
    assert_eq!(
        vcx_a.cx.read_entity(&root_b, |v, _| v.tabs.len()),
        2,
        "target window must now hold both tabs"
    );
    assert_eq!(
        vcx_a.cx.update(|cx| cx.windows().len()),
        1,
        "source 1-tab window must close silently after transferring its sole tab"
    );
}

#[test]
fn autosave_max_wait_and_retry_backoff_schedule_correctly() {
    use super::super::session_tick::{SNAPSHOT_RETRY_DELAY, session_save_is_due};
    use crate::session::{SNAPSHOT_IDLE, SNAPSHOT_MAX_IDLE_WAIT};
    use std::time::{Duration, Instant};

    let now = Instant::now();
    // Continuous typing (last edit 100ms ago < 600ms idle) is deferred while
    // first_dirty_at is recent, but fires once SNAPSHOT_MAX_IDLE_WAIT elapses.
    let recent_edit = now - Duration::from_millis(100);
    assert!(!session_save_is_due(
        now,
        Some(recent_edit),
        Some(now - Duration::from_secs(2)),
        None,
        None,
        128,
    ));
    assert!(session_save_is_due(
        now,
        Some(recent_edit),
        Some(now - SNAPSHOT_MAX_IDLE_WAIT),
        None,
        None,
        128,
    ));

    // After a failed save sets retry_after, due stays false until backoff
    // expires, then becomes true automatically without another edit.
    let old_dirty = now - SNAPSHOT_IDLE - Duration::from_secs(1);
    assert!(!session_save_is_due(
        now,
        Some(old_dirty),
        Some(old_dirty),
        None,
        Some(now + SNAPSHOT_RETRY_DELAY),
        128,
    ));
    assert!(session_save_is_due(
        now + SNAPSHOT_RETRY_DELAY,
        Some(old_dirty),
        Some(old_dirty),
        None,
        Some(now + SNAPSHOT_RETRY_DELAY),
        128,
    ));
}

#[gpui::test]
fn closing_secondary_window_marks_remaining_window_session_dirty(cx: &mut gpui::TestAppContext) {
    let (root_a, vcx_a) = setup_root_view_with_text(cx, "window A".to_owned());
    let cfg_dir =
        std::env::temp_dir().join(format!("scintilla-close-sec-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg_dir);
    vcx_a.update(|_w, cx| {
        let shared = root_a.read(cx).shared.clone();
        let mut s = crate::ui::lock_shared(&shared);
        s.store = crate::session::SessionStore::new(cfg_dir.clone());
        s.roots.push(root_a.downgrade());
    });
    let moved_id = vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, cx| {
            view.new_tab(cx);
            view.active_tab().expect("active").id
        })
    });
    assert!(vcx_a.update(|_w, cx| {
        root_a.update(cx, |view, cx| {
            view.detach_tab_to_new_window(moved_id, None, cx)
        })
    }));
    vcx_a.cx.run_until_parked();

    let root_b = vcx_a.cx.update(|cx| {
        let roots = crate::ui::lock_shared(&root_a.read(cx).shared)
            .roots
            .clone();
        roots
            .into_iter()
            .filter_map(|w| w.upgrade())
            .find(|e| e.entity_id() != root_a.entity_id())
            .expect("window B")
    });

    // Closing clean Window A must synchronously rewrite the session manifest
    // without Window A so a crash cannot resurrect it.
    let should_close = vcx_a.update(|window, cx| {
        root_a.update(cx, |view, cx| {
            // Make Window A clean so CloseWithoutSessionWrite runs.
            let ver = view.tabs[0].buffer.version();
            view.tabs[0].saved_version = ver;
            view.tabs[0].refresh_dirty();
            view.on_should_close(window, cx)
        })
    });
    assert!(should_close);
    let store = vcx_a.cx.read_entity(&root_b, |v, _| {
        crate::ui::lock_shared(&v.shared).store.clone()
    });
    let (manifest, _bufs) = store
        .load_session()
        .expect("session manifest must persist remaining Window B");
    assert_eq!(
        manifest.windows.len(),
        1,
        "manifest must contain only the remaining window B"
    );
    let _ = std::fs::remove_dir_all(&cfg_dir);
}

#[gpui::test]
fn discard_race_older_inflight_save_cannot_resurrect_discarded_tab_or_window(
    cx: &mut gpui::TestAppContext,
) {
    // --- Case 1: Single-tab "Don't save" with an older autosave in flight ---
    let (root, vcx) = setup_root_view_with_text(cx, "keep me".to_owned());
    let cfg_dir = std::env::temp_dir().join(format!(
        "scintilla-discard-race-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&cfg_dir);
    vcx.update(|_w, cx| {
        let shared = root.read(cx).shared.clone();
        let mut s = crate::ui::lock_shared(&shared);
        s.store = crate::session::SessionStore::new(cfg_dir.clone());
        s.roots.push(root.downgrade());
    });
    let tab_b_id = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("tab B");
            tab.buffer.insert_text("discard me");
            tab.refresh_dirty();
            tab.id
        })
    });

    // Simulate an older background autosave already claimed with [Tab A, Tab B].
    let (store, old_gen, old_manifest, old_buffers) = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            let store = crate::ui::lock_shared(&view.shared).store.clone();
            let (m, b) = view.build_session_snapshot(cx);
            let g = store.claim_save_generation();
            (store, g, m, b)
        })
    });

    // User clicks "Don't save" on Tab B.
    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.pending_confirm = Some(SaveCompletion::CloseTabs(vec![tab_b_id]));
            view.confirm_dont_save(window, cx);
        });
    });

    // The older autosave now finishes late.
    store
        .save_session_generation(old_gen, &old_manifest, &old_buffers)
        .expect("stale save call returns Ok without overwriting");

    // Simulate restart: load_session must NOT contain "discard me".
    let (restored_manifest, restored_bufs) = store
        .load_session()
        .expect("session must exist with remaining tab A");
    assert_eq!(restored_manifest.windows.len(), 1);
    assert_eq!(restored_manifest.windows[0].tabs.len(), 1);
    assert_eq!(restored_bufs[0].to_string(), "keep me");

    // --- Case 2: Non-last window close ("Don't save") with an older autosave in flight ---
    let tab_win2_id = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("tab for window 2");
            tab.buffer.insert_text("discard window 2");
            tab.refresh_dirty();
            tab.id
        })
    });
    assert!(vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.detach_tab_to_new_window(tab_win2_id, None, cx)
        })
    }));
    vcx.cx.run_until_parked();

    let root_2 = vcx.cx.update(|cx| {
        let roots = crate::ui::lock_shared(&root.read(cx).shared).roots.clone();
        roots
            .into_iter()
            .filter_map(|w| w.upgrade())
            .find(|e| e.entity_id() != root.entity_id())
            .expect("second window")
    });
    let win_2_handle = vcx
        .cx
        .read_entity(&root_2, |v, _| v.window_handle)
        .expect("win 2 handle");

    // Claim an older autosave containing BOTH windows.
    let (old_gen_2, old_manifest_2, old_buffers_2) = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            let (m, b) = view.build_session_snapshot(cx);
            let g = store.claim_save_generation();
            (g, m, b)
        })
    });

    // User closes Window 2 with "Don't save".
    vcx.cx.update(|cx| {
        let _ = win_2_handle.update(cx, |view, window, cx| {
            view.pending_confirm = Some(SaveCompletion::CloseWindow);
            view.confirm_dont_save(window, cx);
        });
    });

    // Older autosave finishes late.
    store
        .save_session_generation(old_gen_2, &old_manifest_2, &old_buffers_2)
        .expect("stale save call returns Ok without overwriting");

    // Simulate restart: only Window 1 ("keep me") must survive.
    let (restored_manifest_2, restored_bufs_2) = store
        .load_session()
        .expect("session must exist with remaining window 1");
    assert_eq!(restored_manifest_2.windows.len(), 1);
    assert_eq!(restored_manifest_2.windows[0].tabs.len(), 1);
    assert_eq!(restored_bufs_2[0].to_string(), "keep me");

    // --- Case 3: Write failure during discard keeps the tab open and shows error ---
    let blocked_tab_id = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("blocked tab");
            tab.buffer.insert_text("must stay open on failure");
            tab.refresh_dirty();
            tab.id
        })
    });
    // Replace manifest.json with a directory so write_json_atomic fails deterministically.
    let manifest_path = store.manifest_path();
    let _ = std::fs::remove_file(&manifest_path);
    std::fs::create_dir_all(&manifest_path).expect("block manifest path with dir");

    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.pending_confirm = Some(SaveCompletion::CloseTabs(vec![blocked_tab_id]));
            view.confirm_dont_save(window, cx);
        });
    });

    let (tab_count, has_error_banner) = vcx.read_entity(&root, |v, _| {
        (
            v.tabs.len(),
            matches!(v.banner, Some(Banner::Error(ref msg)) if msg.contains("Could not update session")),
        )
    });
    assert_eq!(
        tab_count, 2,
        "tab must stay open when synchronous session update fails"
    );
    assert!(
        has_error_banner,
        "error banner must be shown when synchronous session update fails"
    );
    let _ = std::fs::remove_dir_all(&manifest_path);
    let _ = std::fs::remove_dir_all(&cfg_dir);
}

#[gpui::test]
fn clean_tab_and_clean_window_close_proceed_on_session_write_failure_and_schedule_retry(
    cx: &mut gpui::TestAppContext,
) {
    let (root, vcx) = setup_root_view_with_text(cx, "staying".to_owned());
    let cfg_dir = std::env::temp_dir().join(format!(
        "scintilla-clean-close-fail-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&cfg_dir);
    let store = vcx.update(|_w, cx| {
        let shared = root.read(cx).shared.clone();
        let store = crate::session::SessionStore::new(cfg_dir.clone());
        let mut s = crate::ui::lock_shared(&shared);
        s.store = store.clone();
        s.roots.push(root.downgrade());
        store
    });

    // Block manifest.json with a directory so every session write fails.
    let manifest_path = store.manifest_path();
    std::fs::create_dir_all(&manifest_path).expect("block manifest path");

    // 1. Add a clean second tab and close it via close_tab_by_id:
    //    must close anyway, show error banner, and schedule a retry.
    let clean_tab_id = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("clean tab");
            let ver = tab.buffer.version();
            tab.saved_version = ver;
            tab.refresh_dirty();
            tab.id
        })
    });
    vcx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.close_tab_by_id(clean_tab_id, window, cx);
        });
    });
    let (tabs_left, has_err, dirty_set, retry_set) = vcx.read_entity(&root, |v, _| {
        (
            v.tabs.len(),
            matches!(v.banner, Some(Banner::Error(ref m)) if m.contains("Could not update session")),
            v.session_dirty_at.is_some(),
            v.session_retry_after.is_some(),
        )
    });
    assert_eq!(
        tabs_left, 1,
        "clean tab must close even when session write fails"
    );
    assert!(has_err, "error banner must be shown");
    assert!(dirty_set && retry_set, "session retry must be scheduled");

    // 2. Detach a clean second window and close it via on_should_close while
    //    manifest.json is still blocked: must return true (close anyway) and
    //    report the error + retry onto the surviving window.
    let win2_tab_id = vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.new_tab(cx);
            let tab = view.active_tab_mut().expect("win2 tab");
            let ver = tab.buffer.version();
            tab.saved_version = ver;
            tab.refresh_dirty();
            tab.id
        })
    });
    assert!(vcx.update(|_w, cx| {
        root.update(cx, |view, cx| {
            view.detach_tab_to_new_window(win2_tab_id, None, cx)
        })
    }));
    vcx.cx.run_until_parked();

    let root_2 = vcx.cx.update(|cx| {
        let roots = crate::ui::lock_shared(&root.read(cx).shared).roots.clone();
        roots
            .into_iter()
            .filter_map(|w| w.upgrade())
            .find(|e| e.entity_id() != root.entity_id())
            .expect("second window")
    });
    let win_2_handle = vcx
        .cx
        .read_entity(&root_2, |v, _| v.window_handle)
        .expect("win 2 handle");

    // Reset surviving window's banner/retry to confirm peer notification populates them.
    vcx.update(|_w, cx| {
        root.update(cx, |view, _cx| {
            view.banner = None;
            view.session_dirty_at = None;
            view.session_first_dirty_at = None;
            view.session_retry_after = None;
        });
    });

    let should_close = vcx.cx.update(|cx| {
        win_2_handle
            .update(cx, |view, window, cx| view.on_should_close(window, cx))
            .expect("on_should_close")
    });
    assert!(
        should_close,
        "clean non-last window must close even when session write fails"
    );
    let (peer_err, peer_dirty, peer_retry) = vcx.read_entity(&root, |v, _| {
        (
            matches!(v.banner, Some(Banner::Error(ref m)) if m.contains("Could not update session")),
            v.session_dirty_at.is_some(),
            v.session_retry_after.is_some(),
        )
    });
    assert!(
        peer_err,
        "surviving peer window must display the session error"
    );
    assert!(
        peer_dirty && peer_retry,
        "surviving peer window must schedule a session retry"
    );

    let _ = std::fs::remove_dir_all(&manifest_path);
    let _ = std::fs::remove_dir_all(&cfg_dir);
}
