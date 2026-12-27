use super::super::*;

#[test]
fn scroll_follows_caret_rows() {
    let text = "aaa bbb ccc\ndd";
    let rows = visual_rows(text, 4, true);
    let capacity = 2;
    assert_eq!(scroll_line_for_caret(&rows, 0, capacity, 0), 0);
    let caret = rows[2].start;
    let new = scroll_line_for_caret(&rows, caret, capacity, 0);
    assert!(new <= rows[2].logical_line);
    assert_eq!(scroll_line_for_caret(&rows, 0, capacity, 1), 0);
    let last_row = rows.len() - 1;
    let caret = rows[last_row].start;
    let new = scroll_line_for_caret(&rows, caret, capacity, 0);
    assert!(new <= rows[last_row].logical_line);
}

#[test]
fn home_end_toggle_visual_then_logical() {
    let rows = visual_rows("abcdefgh", 4, true);
    let mut b = EditorBuffer::new("abcdefgh");
    b.collapse(6);
    b.move_home(false, Some(&rows));
    assert_eq!(b.cursor(), 4);
    b.move_home(false, Some(&rows));
    assert_eq!(b.cursor(), 0);
    b.collapse(2);
    b.move_end(false, Some(&rows));
    assert_eq!(b.cursor(), 4);
    b.move_end(false, Some(&rows));
    assert_eq!(b.cursor(), 8);
}

#[test]
fn row_index_containing_ownership() {
    let row = |logical_line, start, end| VisualRow {
        logical_line,
        start,
        end,
        width_px: 0.0,
    };
    let rows = vec![
        row(0, 0, 4),
        row(0, 4, 8),
        row(1, 9, 12),
        row(2, 13, 13),
        row(3, 14, 17),
    ];
    assert_eq!(row_index_containing(&rows, 3), 0);
    assert_eq!(row_index_containing(&rows, 4), 1);
    assert_eq!(row_index_containing(&rows, 8), 1);
    assert_eq!(row_index_containing(&rows, 12), 2);
    assert_eq!(row_index_containing(&rows, 13), 3);
    assert_eq!(row_index_containing(&rows, 14), 4);
    assert_eq!(row_index_containing(&rows, 17), 4);
}

#[test]
fn home_end_offscreen_rows_fall_back_to_logical_line() {
    let text = "abc\nde\nfghi";
    let rows = vec![
        VisualRow {
            logical_line: 0,
            start: 0,
            end: 3,
            width_px: 0.0,
        },
        VisualRow {
            logical_line: 1,
            start: 4,
            end: 6,
            width_px: 0.0,
        },
    ];
    let mut b = EditorBuffer::new(text);
    b.collapse(9);
    b.move_home(false, Some(&rows));
    assert_eq!(b.cursor(), 7);
    b.collapse(9);
    b.move_end(false, Some(&rows));
    assert_eq!(b.cursor(), 11);
    b.collapse(3);
    b.move_home(false, Some(&rows));
    assert_eq!(b.cursor(), 0);
    b.collapse(3);
    b.move_end(false, Some(&rows));
    assert_eq!(b.cursor(), 3);
}

#[test]
fn caret_across_consecutive_blank_lines() {
    let text = "a\n\n\nb";
    for wrap in [true, false] {
        let rows = visual_rows(text, 4, wrap);
        let mut b = EditorBuffer::new(text);
        b.collapse(0);
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 2, "first blank line (wrap={wrap})");
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 3, "second blank line (wrap={wrap})");
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 4, "line after blanks (wrap={wrap})");
        b.move_up(false, Some(&rows));
        assert_eq!(b.cursor(), 3, "up into second blank (wrap={wrap})");
        b.move_up(false, Some(&rows));
        assert_eq!(b.cursor(), 2, "up into first blank (wrap={wrap})");
        b.move_up(false, Some(&rows));
        assert_eq!(b.cursor(), 0, "up out of blanks (wrap={wrap})");
        b.collapse(4);
        b.move_left(false);
        assert_eq!(b.cursor(), 3, "left onto blank (wrap={wrap})");
        b.move_left(false);
        assert_eq!(b.cursor(), 2, "left across blank (wrap={wrap})");
        b.move_right(false);
        assert_eq!(b.cursor(), 3, "right across blank (wrap={wrap})");
        b.move_right(false);
        assert_eq!(b.cursor(), 4, "right out of blanks (wrap={wrap})");
        b.collapse(0);
        b.move_down(false, None);
        assert_eq!(b.cursor(), 2, "fallback down (wrap={wrap})");
        b.move_down(false, None);
        assert_eq!(b.cursor(), 3, "fallback down 2 (wrap={wrap})");
        b.move_down(false, None);
        assert_eq!(b.cursor(), 4, "fallback down 3 (wrap={wrap})");
        b.move_up(false, None);
        assert_eq!(b.cursor(), 3, "fallback up (wrap={wrap})");
    }
}

#[test]
fn caret_across_whitespace_only_lines() {
    let text = "a\n   \nb";
    for wrap in [true, false] {
        let rows = visual_rows(text, 4, wrap);
        let mut b = EditorBuffer::new(text);
        b.collapse(0);
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 2, "spaces line start (wrap={wrap})");
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 6, "line after spaces (wrap={wrap})");
        b.move_up(false, Some(&rows));
        assert_eq!(b.cursor(), 2, "up into spaces line (wrap={wrap})");
        b.collapse(4);
        b.move_down(false, Some(&rows));
        assert_eq!(b.cursor(), 7, "down clamps to short line end (wrap={wrap})");
        b.move_up(false, Some(&rows));
        assert_eq!(b.cursor(), 4, "up restores column (wrap={wrap})");
        b.collapse(3);
        b.move_home(false, Some(&rows));
        assert_eq!(b.cursor(), 2, "home on spaces line (wrap={wrap})");
        b.collapse(3);
        b.move_end(false, Some(&rows));
        assert_eq!(b.cursor(), 5, "end on spaces line (wrap={wrap})");
        b.collapse(2);
        b.move_down(false, None);
        assert_eq!(b.cursor(), 6, "fallback down (wrap={wrap})");
        b.move_up(false, None);
        assert_eq!(b.cursor(), 2, "fallback up (wrap={wrap})");
    }
}

#[test]
fn ctrl_up_and_down_step_by_paragraph_and_extend_with_shift() {
    let mut b = EditorBuffer::new("alpha one\nbeta\n\ngamma");
    b.collapse(b.len_chars());
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 16);
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 15);
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 10);
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 0);
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 0);

    b.move_paragraph_down(true);
    assert_eq!(b.selection(), (0, 10));
    assert_eq!(b.selected_text(), "alpha one\n");
    b.move_paragraph_down(false);
    assert_eq!(b.cursor(), 15);
    b.move_paragraph_down(false);
    b.move_paragraph_down(false);
    assert_eq!(b.cursor(), b.len_chars());
}

#[test]
fn paragraph_up_at_top_collapses_selection() {
    let mut b = EditorBuffer::new("one\ntwo\nthree");
    b.collapse(13);
    b.move_paragraph_up(true);
    assert_eq!(b.cursor(), 8);
    b.move_paragraph_up(true);
    assert_eq!(b.cursor(), 4);
    b.move_paragraph_up(true);
    assert_eq!(b.cursor(), 0);
    assert_eq!(b.selection(), (0, 13));
    b.move_paragraph_up(false);
    assert_eq!(b.cursor(), 0);
    assert!(!b.has_selection());
    b.move_paragraph_down(true);
    assert_eq!(b.cursor(), 4);
    b.move_paragraph_down(true);
    assert_eq!(b.cursor(), 8);
    b.move_paragraph_down(true);
    assert_eq!(b.cursor(), 13);
    assert_eq!(b.selection(), (0, 13));
    b.move_paragraph_down(false);
    assert_eq!(b.cursor(), 13);
    assert!(!b.has_selection());
}

#[test]
fn offscreen_caret_scroll_line_above_and_below() {
    let text: String = (0..300)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let all = visual_rows(&text, 80, false);
    assert_eq!(all.len(), 300);
    let mut b = EditorBuffer::new(&text);

    let line299 = b.logical_lines(299, 1)[0].2;
    b.collapse(line299);
    assert_eq!(
        b.scroll_line_for_offscreen_caret(&all[..40], 40, 0),
        Some(260)
    );

    let line5 = b.logical_lines(5, 1)[0].2;
    b.collapse(line5);
    assert_eq!(
        b.scroll_line_for_offscreen_caret(&all[100..140], 40, 100),
        Some(5)
    );

    assert_eq!(b.scroll_line_for_offscreen_caret(&all[..40], 40, 0), None);
    assert_eq!(b.scroll_line_for_offscreen_caret(&[], 40, 0), None);
}
