use super::super::*;

#[test]
fn visual_rows_and_vertical_movement() {
    let text = "aaa bbb ccc\ndd";
    let rows = visual_rows(text, 4, true);
    assert!(rows.len() >= 3);
    let mut b = EditorBuffer::new(text);
    b.collapse(1);
    b.move_down(false, Some(&rows));
    assert_eq!(b.line_col(b.cursor()).0, 1);
    assert!(b.cursor() >= rows[1].start && b.cursor() <= rows[1].end);
    b.move_home(false, Some(&rows));
    assert_eq!(b.cursor(), rows[1].start);
    b.move_end(false, Some(&rows));
    assert_eq!(b.cursor(), rows[1].end);
}

#[test]
fn up_down_logical_fallback() {
    let mut b = EditorBuffer::new("abc\nde\nfghi");
    b.collapse(2);
    b.move_down(false, None);
    assert_eq!(b.cursor(), 6);
    b.move_down(false, None);
    assert_eq!(b.cursor(), 9);
}

#[test]
fn vertical_edges_go_to_doc_start_and_end() {
    let mut b = EditorBuffer::new("abc\ndef");
    b.collapse(2);
    b.move_up(false, None);
    assert_eq!(b.cursor(), 0);
    b.collapse(5);
    b.move_down(false, None);
    assert_eq!(b.cursor(), 7);
    let rows = visual_rows("abc\ndef\nghi", 80, false);
    let mut b = EditorBuffer::new("abc\ndef\nghi");
    let slice = &rows[1..];
    b.collapse(5);
    b.move_up(false, Some(slice));
    assert_eq!(b.cursor(), 1);
    let slice = &rows[..2];
    b.collapse(5);
    b.move_down(false, Some(slice));
    assert_eq!(b.cursor(), 9);
}

#[test]
fn vertical_moves_collapse_selection_to_direction_edge() {
    let mut b = EditorBuffer::new("abc\ndef\nghi");
    b.set_selection(4, 6);
    b.move_up(false, None);
    assert_eq!(b.cursor(), 0);
    assert!(!b.has_selection());
    b.set_selection(6, 4);
    b.move_down(false, None);
    assert_eq!(b.cursor(), 10);
    assert!(!b.has_selection());
    b.set_selection(4, 6);
    b.move_up(true, None);
    assert_eq!(b.cursor(), 2);
    assert_eq!(b.selection_anchor(), 4);
}

#[test]
fn vertical_preferred_x_is_pixel_based() {
    let text = "0123456789\n0123456789";
    let rows = vec![
        VisualRow {
            logical_line: 0,
            start: 0,
            end: 10,
            width_px: 100.0,
        },
        VisualRow {
            logical_line: 1,
            start: 11,
            end: 21,
            width_px: 200.0,
        },
    ];
    let mut b = EditorBuffer::new(text);
    b.collapse(3);
    b.move_down(false, Some(&rows));
    assert_eq!(b.cursor(), 13);
}

#[test]
fn screen_edge_moves_to_painted_first_and_last_rows() {
    let text = "abc\ndef\nghi\njkl";
    let rows = visual_rows(text, 80, false);
    let mut b = EditorBuffer::new(text);
    b.collapse(6);
    b.move_screen_edge(false, Some(&rows), true);
    assert_eq!(b.cursor(), 2);
    b.move_screen_edge(false, Some(&rows), false);
    assert_eq!(b.cursor(), 14);
    b.move_screen_edge(false, None, true);
    assert_eq!(b.cursor(), 0);
    b.move_screen_edge(false, None, false);
    assert_eq!(b.cursor(), 15);
}

#[test]
fn vertical_falls_back_outside_painted_rows() {
    let text = "a\nb\nc\nd\ne\nf";
    let all = visual_rows(text, 80, false);

    let painted = &all[3..];
    let mut b = EditorBuffer::new(text);
    b.collapse(1);
    b.move_down(false, Some(painted));
    assert_eq!(b.cursor(), 3);
    assert_eq!(b.line_of_char_pub(b.cursor()), 1);
    b.collapse(1);
    b.move_up(false, Some(painted));
    assert_eq!(b.cursor(), 0);

    let painted = &all[..2];
    b.collapse(10);
    b.move_up(false, Some(painted));
    assert_eq!(b.cursor(), 8);
    b.collapse(11);
    b.move_up(false, Some(painted));
    assert_eq!(b.cursor(), 9);
    b.collapse(10);
    b.move_down(false, Some(painted));
    assert_eq!(b.cursor(), 11);
}

#[test]
fn page_falls_back_outside_painted_rows() {
    let text = "a\nb\nc\nd\ne\nf";
    let all = visual_rows(text, 80, false);

    let mut b = EditorBuffer::new(text);
    b.collapse(1);
    b.move_page(false, Some(&all[3..]), 2, true);
    assert_eq!(b.cursor(), 5);
    assert_eq!(b.line_of_char_pub(b.cursor()), 2);

    b.collapse(11);
    b.move_page(false, Some(&all[..2]), 2, false);
    assert_eq!(b.cursor(), 7);
    assert_eq!(b.line_of_char_pub(b.cursor()), 3);
}

#[test]
fn vertical_on_single_line_goes_to_doc_bounds() {
    let mut b = EditorBuffer::new("abcde");
    b.collapse(5);
    b.move_down(false, None);
    assert_eq!(b.cursor(), 5);
    b.move_up(false, None);
    assert_eq!(b.cursor(), 0);
}
