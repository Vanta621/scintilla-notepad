use super::super::*;
use super::*;

#[test]
fn word_ranges_keep_grapheme_clusters_whole() {
    let text = format!("{FAMILY} {FLAG} {ACCENT_E}xyz");
    let b = EditorBuffer::new(&text);
    let family_len = FAMILY.chars().count();
    // Anywhere inside the family emoji selects the whole cluster.
    for probe in 0..family_len {
        assert_eq!(
            b.word_range_at(probe),
            Some((0, family_len)),
            "probe {probe}"
        );
    }
    let flag_start = family_len + 1;
    let flag_len = FLAG.chars().count();
    assert_eq!(
        b.word_range_at(flag_start),
        Some((flag_start, flag_start + flag_len))
    );
    assert_eq!(
        b.word_range_at(flag_start + 1),
        Some((flag_start, flag_start + flag_len)),
        "a probe inside the flag pair keeps it whole"
    );
    // e + combining acute stays attached to the following letters.
    let accent_start = flag_start + flag_len + 1;
    assert_eq!(
        b.word_range_at(accent_start + 1),
        Some((accent_start, accent_start + 5))
    );
}

#[test]
fn word_motion_stops_on_grapheme_boundaries() {
    let text = format!("{FAMILY} {FLAG} {ACCENT_E}!");
    let boundaries = cluster_boundaries(&text);
    let mut b = EditorBuffer::new(&text);
    b.collapse(b.len_chars());
    for _ in 0..8 {
        b.move_word_left(false);
        assert!(
            boundaries.contains(&b.cursor()),
            "cursor {} is not a cluster boundary",
            b.cursor()
        );
    }
    assert_eq!(b.cursor(), 0);
    for _ in 0..8 {
        b.move_word_right(false);
        assert!(
            boundaries.contains(&b.cursor()),
            "cursor {} is not a cluster boundary",
            b.cursor()
        );
    }
    assert_eq!(b.cursor(), b.len_chars());
}

#[test]
fn word_deletes_remove_whole_clusters() {
    let mut b = EditorBuffer::new(&format!("{FLAG}{FAMILY}"));
    b.collapse(b.len_chars());
    assert!(b.delete_word_before());
    assert_eq!(b.text(), "");
    let mut b = EditorBuffer::new(&format!("{FAMILY}{FLAG}"));
    b.collapse(0);
    assert!(b.delete_word_after());
    assert_eq!(b.text(), "");
}

#[test]
fn grapheme_snap_never_lands_inside_a_cluster() {
    for text in [
        format!("ab{FAMILY}cd"),
        format!("x{FLAG}y{FLAG}"),
        format!("{ACCENT_E}{ACCENT_E}"),
    ] {
        let b = EditorBuffer::new(&text);
        let boundaries = cluster_boundaries(&text);
        for pos in 0..=b.len_chars() {
            for mode in [
                crate::buffer::graphemes::Snap::Floor,
                crate::buffer::graphemes::Snap::Ceil,
                crate::buffer::graphemes::Snap::Nearest,
            ] {
                let snapped = b.grapheme_snap(pos, mode);
                assert!(
                    boundaries.contains(&snapped),
                    "{mode:?}({pos}) = {snapped} is not a boundary in {text:?}"
                );
            }
        }
    }
}

#[test]
fn vertical_fallback_snaps_to_cluster_boundaries() {
    let text = format!("abcdefgh\nx{FAMILY}");
    let mut b = EditorBuffer::new(&text);
    let boundaries = cluster_boundaries(&text);
    b.collapse(5);
    b.move_down(false, None);
    assert!(
        boundaries.contains(&b.cursor()),
        "vertical fallback landed inside a cluster at {}",
        b.cursor()
    );
}

#[test]
fn word_count_treats_nul_as_separator() {
    assert_eq!(EditorBuffer::new("alpha\0beta gamma").word_count(), Some(3));
    assert_eq!(EditorBuffer::new("a\0b").word_count(), Some(2));
    assert_eq!(EditorBuffer::new("\0\0").word_count(), Some(0));
}
