use super::super::*;

#[test]
fn selection_and_word_movement() {
    let mut b = EditorBuffer::new("foo bar baz");
    b.collapse(11);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 8);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 4);
    b.move_word_right(false);
    assert_eq!(b.cursor(), 7);
    b.move_word_right(true);
    assert_eq!(b.selection(), (7, 11));
    assert_eq!(b.selected_text(), " baz");
}

#[test]
fn word_and_line_ranges() {
    let b = EditorBuffer::new("one two\nthree\n");
    assert_eq!(b.word_range_at(5), Some((4, 7)));
    assert_eq!(b.word_range_at(3), Some((0, 3)));
    assert_eq!(b.logical_line_range(9), (8, 14));
    assert_eq!(b.line_col(9), (2, 2));
}

#[test]
fn word_motion_stops_at_class_boundaries() {
    let mut b = EditorBuffer::new("foo.bar baz");
    b.collapse(11);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 8);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 4);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 3);
    b.move_word_left(false);
    assert_eq!(b.cursor(), 0);
    b.move_word_right(false);
    assert_eq!(b.cursor(), 3);
    b.move_word_right(false);
    assert_eq!(b.cursor(), 4);
    b.move_word_right(false);
    assert_eq!(b.cursor(), 7);
    b.move_word_right(false);
    assert_eq!(b.cursor(), 11);
    let mut b = EditorBuffer::new("foo.bar");
    b.collapse(4);
    b.delete_word_before();
    assert_eq!(b.text(), "foobar");
    assert_eq!(b.cursor(), 3);
    let b = EditorBuffer::new("foo.bar  baz");
    assert_eq!(b.word_range_at(1), Some((0, 3)));
    assert_eq!(b.word_range_at(3), Some((3, 4)));
    assert_eq!(b.word_range_at(8), Some((7, 9)));
    assert_eq!(b.word_range_at(10), Some((9, 12)));
}
