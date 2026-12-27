//! Behaviour that must not depend on document size, plus the save-time
//! races that slow saves of large files make likely.

use super::*;
use crate::buffer::display_lines::MAX_DISPLAY_LINE_CHARS;

/// Lines a viewport-local operation may measure: a few screens' worth.
const LOCAL_LINES: usize = 400;

fn focus_editor(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
    });
}

fn navigate(
    root: &gpui::Entity<RootView>,
    cx: &mut gpui::VisualTestContext,
    nav: Nav,
) -> (usize, usize) {
    cx.update(|window, cx| root.update(cx, |v, cx| v.navigate(nav, false, window, cx)));
    cx.run_until_parked();
    cx.read_entity(root, |v, _| {
        let tab = &v.tabs[v.active];
        (tab.buffer.cursor(), tab.scroll_line)
    })
}

fn caret_is_visible(root: &gpui::Entity<RootView>, cx: &mut gpui::VisualTestContext) -> bool {
    draw_root(root, cx);
    cx.read_entity(root, |v, _| v.is_caret_visible_in_layout())
}

#[gpui::test]
fn typing_at_the_end_measures_only_nearby_lines(cx: &mut gpui::TestAppContext) {
    // Not a multiple of the cache cap, so a walk from the top would
    // leave far more than `LOCAL_LINES` entries behind.
    let text = "a line of ordinary text\n".repeat(50_000);
    let (root, cx) = setup_root_view_with_text(cx, text);
    focus_editor(&root, cx);
    navigate(&root, cx, Nav::DocEnd);
    cx.simulate_input("x");
    let measured = cx.read_entity(&root, |v, _| v.editor_cache.borrow().measured_lines());
    assert!(measured <= LOCAL_LINES, "measured {measured} lines");
    assert!(caret_is_visible(&root, cx));
    navigate(&root, cx, Nav::DocStart);
    assert!(caret_is_visible(&root, cx));
}

#[gpui::test]
fn vertical_moves_inside_a_tall_paragraph_go_row_by_row(cx: &mut gpui::TestAppContext) {
    // One paragraph many screens tall between two short lines.
    let text = format!("top\n{}\nbottom", "word ".repeat(1600));
    let (root, cx) = setup_root_view_with_text(cx, text);
    focus_editor(&root, cx);
    draw_root(&root, cx);
    let paragraph = 4..4 + 8000;
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.tabs[0].buffer.collapse(4 + 6000);
            v.reveal_caret(window, cx);
            cx.notify();
        });
    });
    draw_root(&root, cx);
    let row_chars = cx.read_entity(&root, |v, _| {
        let row = &v.layout.as_ref().expect("layout").rows[1];
        row.end_char - row.start_char
    });
    assert!(row_chars < 1000, "the paragraph must wrap: {row_chars}");
    // Far enough up to cross the top of the viewport several times.
    let mut last = 4 + 6000;
    for step in 0..60 {
        let (cursor, _) = navigate(&root, cx, Nav::Up);
        draw_root(&root, cx);
        if !paragraph.contains(&cursor) {
            assert!(last < 4 + 2 * row_chars, "left the paragraph early");
            break;
        }
        assert!(
            cursor < last && last - cursor <= 2 * row_chars,
            "step {step} jumped from {last} to {cursor}"
        );
        last = cursor;
    }
    // A page is a screenful of rows, not a screenful of paragraphs.
    cx.update(|_w, cx| root.update(cx, |v, _| v.tabs[0].buffer.collapse(4)));
    let page = cx.read_entity(&root, |v, _| v.page_rows());
    let (cursor, _) = navigate(&root, cx, Nav::PageDown);
    assert!(cursor > 4 && cursor <= 4 + (page + 1) * (row_chars + 2));
}

#[gpui::test]
fn one_enormous_line_is_split_for_layout_and_stays_editable(cx: &mut gpui::TestAppContext) {
    let len = 300 * MAX_DISPLAY_LINE_CHARS;
    let (root, cx) = setup_root_view_with_text(cx, "x".repeat(len));
    focus_editor(&root, cx);
    for wrap in [true, false] {
        cx.update(|_w, cx| root.update(cx, |v, cx| v.update_settings(cx, |s| s.word_wrap = wrap)));
        draw_root(&root, cx);
        navigate(&root, cx, Nav::DocEnd);
        assert!(caret_is_visible(&root, cx), "wrap {wrap}");
        let longest = cx.read_entity(&root, |v, _| {
            let rows = &v.layout.as_ref().expect("layout").rows;
            rows.iter().map(|r| r.end_char - r.start_char).max()
        });
        assert!(longest <= Some(MAX_DISPLAY_LINE_CHARS));
    }
    cx.simulate_input("y");
    let (chars, lines) = cx.read_entity(&root, |v, _| {
        let b = &v.tabs[0].buffer;
        (b.len_chars(), b.line_count())
    });
    assert_eq!((chars, lines), (len + 1, 1), "no line break was added");
}

#[gpui::test]
fn find_step_and_replace_all_finish_in_the_background(cx: &mut gpui::TestAppContext) {
    let text = format!("{}needle\n", "hay hay hay hay\n".repeat(80_000));
    let at = text.len() - "needle\n".len();
    let (root, cx) = setup_root_view_with_text(cx, text);
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.open_find(true, window, cx);
            v.find_field
                .update(cx, |f, cx| f.set_text("needle", window, cx));
            v.replace_field
                .update(cx, |f, cx| f.set_text("pin", window, cx));
            v.find_step(true, window, cx);
            assert_eq!(v.find_progress(), Some("Searching…"));
        });
    });
    cx.run_until_parked();
    draw_root(&root, cx);
    let selection = cx.read_entity(&root, |v, _| v.tabs[0].buffer.selection());
    assert_eq!(selection, (at, at + 6), "the waiting step ran");

    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.replace_all_active(window, cx);
            assert_eq!(v.find_progress(), Some("Replacing…"));
        });
    });
    cx.run_until_parked();
    cx.update(|_w, cx| {
        root.update(cx, |v, _| {
            let b = &mut v.tabs[0].buffer;
            assert_eq!(b.slice_chars((at, b.len_chars())), "pin\n");
            assert!(b.undo());
            assert_eq!(b.slice_chars((at, b.len_chars())), "needle\n");
        });
    });
}

#[gpui::test]
fn replace_all_is_dropped_when_the_text_changed_meanwhile(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view_with_text(cx, "hay needle\n".repeat(120_000));
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.find_field
                .update(cx, |f, cx| f.set_text("needle", window, cx));
            v.replace_all_active(window, cx);
            v.tabs[0].buffer.insert_text("typed ");
            v.after_edit(window, cx, "typed ");
        });
    });
    cx.run_until_parked();
    let (head, told) = cx.read_entity(&root, |v, _| {
        (
            v.tabs[0].buffer.slice_chars((0, 16)),
            matches!(&v.banner, Some(Banner::Error(m)) if m.contains("not applied")),
        )
    });
    assert_eq!(head, "typed hay needle");
    assert!(told, "the refusal is shown");
}

#[gpui::test]
fn large_documents_get_their_word_count_from_the_background(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view_with_text(cx, "two words\n".repeat(120_000));
    let count = |cx: &mut gpui::VisualTestContext| {
        cx.read_entity(&root, |v, _| v.tabs[0].buffer.word_count())
    };
    assert_eq!(count(cx), None);
    draw_root(&root, cx);
    cx.run_until_parked();
    assert_eq!(count(cx), Some(240_000));
}

fn save_fixture(cx: &mut gpui::VisualTestContext, root: &gpui::Entity<RootView>, path: &Path) {
    std::fs::write(path, "seed").expect("seed file");
    let loaded = crate::file_io::load_file(path).expect("load seed");
    cx.update(|_w, cx| {
        root.update(cx, |v, _| {
            let tab = &mut v.tabs[0];
            tab.path = Some(path.to_path_buf());
            tab.disk_modified = loaded.modified;
            tab.disk_len = loaded.len;
            tab.buffer.set_text("first");
            tab.refresh_dirty();
        });
    });
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("scintilla-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    dir
}

#[gpui::test]
fn edits_made_during_a_save_stay_unsaved(cx: &mut gpui::TestAppContext) {
    let dir = scratch_dir("save-race");
    let path = dir.join("race.txt");
    let (root, cx) = setup_root_view(cx);
    save_fixture(cx, &root, &path);
    let id = cx.read_entity(&root, |v, _| v.tabs[0].id);
    cx.update(|_w, cx| {
        root.update(cx, |v, cx| {
            let close = SaveCompletion::CloseTabs(vec![id]);
            v.begin_save_tabs(vec![(id, false)], Some(close), cx);
            // The save is on its way; this edit is not part of it.
            v.tabs[0].buffer.insert_text("later ");
            v.tabs[0].refresh_dirty();
        });
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "first");
    let (open, dirty) = cx.read_entity(&root, |v, _| (v.tabs[0].id == id, v.tabs[0].dirty));
    assert!(dirty, "the later edit must still count as unsaved");
    assert!(open, "a tab with unsaved work must not close");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a_failed_save_does_not_close_the_tab(cx: &mut gpui::TestAppContext) {
    let dir = scratch_dir("save-fail");
    let path = dir.join("doc.txt");
    let (root, cx) = setup_root_view(cx);
    save_fixture(cx, &root, &path);
    let id = cx.read_entity(&root, |v, _| v.tabs[0].id);
    cx.update(|_w, cx| {
        root.update(cx, |v, cx| {
            // The folder does not exist, so the write must fail; the
            // answered conflict prompt lets the save reach it.
            v.tabs[0].path = Some(dir.join("missing").join("doc.txt"));
            v.save_conflict_confirmed = Some(id);
            let close = SaveCompletion::CloseTabs(vec![id]);
            v.begin_save_tabs(vec![(id, false)], Some(close), cx);
        });
    });
    cx.run_until_parked();
    let (open, dirty, told) = cx.read_entity(&root, |v, _| {
        let told = matches!(&v.banner, Some(Banner::Error(m)) if m.contains("Could not save"));
        (v.tabs[0].id == id, v.tabs[0].dirty, told)
    });
    assert!(open && dirty && told, "{open} {dirty} {told}");
    let _ = std::fs::remove_dir_all(&dir);
}
