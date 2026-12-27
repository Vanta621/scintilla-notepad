//! Grapheme-cluster boundary snapping shared by buffer movement and
//! the GPUI editor layer.
//!
//! Buffer positions are char indices into a rope, while shaped text and
//! hit-testing work in UTF-8 bytes. Both must land on a cluster
//! boundary: a caret inside a flag, a combining accent or a ZWJ emoji
//! sequence sits at a position no user can see or select.

use unicode_segmentation::UnicodeSegmentation;

/// Which edge of the containing cluster to snap to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    /// Start of the containing cluster.
    Floor,
    /// End of the containing cluster.
    Ceil,
    /// Whichever edge is closer.
    Nearest,
}

fn floor_char_boundary(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Snap a byte offset in `text` to a grapheme-cluster boundary.
///
/// `text` must be segment-complete for the offset's cluster (callers
/// slice at cluster boundaries), so segmentation never sees a truncated
/// cluster. The scan is local: it widens a window backwards only when
/// the cluster reaches the window start, and stops as soon as the
/// containing cluster is found.
pub fn snap_byte(text: &str, byte: usize, mode: Snap) -> usize {
    let byte = byte.min(text.len());
    // Grapheme boundaries are char boundaries. Keep the original offset
    // for distance decisions, but probe at the char boundary below it.
    let mut probe = byte;
    while probe > 0 && !text.is_char_boundary(probe) {
        probe -= 1;
    }
    if probe == text.len() {
        return probe;
    }
    let (start, end) = cluster_byte_containing(text, probe);
    if byte == probe && (probe == start || probe == end) {
        return probe;
    }
    match mode {
        Snap::Floor => start,
        Snap::Ceil => end,
        Snap::Nearest => {
            if byte - start <= end - byte {
                start
            } else {
                end
            }
        }
    }
}

/// Byte range of the cluster containing `probe` (a char boundary). At a
/// boundary the cluster starting there wins, so positions just after it
/// keep extending forward. The window widens left until the cluster is
/// not cut off; the right side is never cut (the window runs to the end).
fn cluster_byte_containing(text: &str, probe: usize) -> (usize, usize) {
    let mut from = floor_char_boundary(text, probe.saturating_sub(32));
    loop {
        let window = &text[from..];
        let want = probe - from;
        let mut found: Option<(usize, usize)> = None;
        for (start, grapheme) in window.grapheme_indices(true) {
            if start > want {
                break;
            }
            let end = start + grapheme.len();
            if want == start || want < end {
                found = Some((start, end));
                break;
            }
            if want == end {
                // Boundary: keep it as a fallback, but a cluster that
                // starts here is the better answer.
                found = Some((start, end));
            }
        }
        match found {
            Some((start, end)) if start != 0 || from == 0 => {
                return (from + start, from + end);
            }
            _ => {
                if from == 0 {
                    return (probe, probe);
                }
                from = floor_char_boundary(text, from.saturating_sub(32));
            }
        }
    }
}

/// Char range `(start, end)` of the grapheme cluster containing (or
/// ending at) `char_pos`. A position already on a boundary reports that
/// boundary as both edges of the neighbouring cluster.
pub fn cluster_at_char(text: &str, char_pos: usize) -> (usize, usize) {
    let mut seen = 0usize;
    for grapheme in text.graphemes(true) {
        let len = grapheme.chars().count();
        if char_pos <= seen + len {
            return (seen, seen + len);
        }
        seen += len;
    }
    (seen, seen)
}

/// Char-index variant of [`snap_byte`] for complete text.
pub fn snap_char(text: &str, char_pos: usize, mode: Snap) -> usize {
    let total = text.chars().count();
    let char_pos = char_pos.min(total);
    if char_pos == 0 || char_pos == total {
        return char_pos;
    }
    let (start, end) = cluster_at_char(text, char_pos);
    if char_pos == start || char_pos == end {
        return char_pos;
    }
    match mode {
        Snap::Floor => start,
        Snap::Ceil => end,
        Snap::Nearest => {
            if char_pos - start <= end - char_pos {
                start
            } else {
                end
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
    const FLAG: &str = "\u{1F1FA}\u{1F1F8}";
    const ACCENT: &str = "e\u{301}";

    fn boundaries(text: &str) -> Vec<usize> {
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .collect()
    }

    #[test]
    fn byte_snapping_never_lands_inside_a_cluster() {
        for text in [
            format!("ab{FAMILY}cd"),
            format!("x{FLAG}y{FLAG}z"),
            format!("{ACCENT}{ACCENT}{ACCENT}"),
        ] {
            let bounds = boundaries(&text);
            for byte in 0..=text.len() {
                let floor = snap_byte(&text, byte, Snap::Floor);
                let ceil = snap_byte(&text, byte, Snap::Ceil);
                let nearest = snap_byte(&text, byte, Snap::Nearest);
                assert!(
                    bounds.contains(&floor),
                    "floor {floor} for {byte} in {text:?}"
                );
                assert!(bounds.contains(&ceil), "ceil {ceil} for {byte} in {text:?}");
                assert!(
                    bounds.contains(&nearest),
                    "nearest {nearest} for {byte} in {text:?}"
                );
                assert!(floor <= byte && byte <= ceil);
                assert!(nearest == floor || nearest == ceil);
            }
        }
    }

    #[test]
    fn family_and_flag_stay_whole() {
        let text = FAMILY;
        assert_eq!(snap_byte(text, 1, Snap::Floor), 0);
        assert_eq!(snap_byte(text, 1, Snap::Ceil), text.len());
        assert_eq!(snap_byte(text, 1, Snap::Nearest), 0);
        assert_eq!(snap_byte(text, text.len() - 1, Snap::Nearest), text.len());
        assert_eq!(snap_byte(text, 0, Snap::Ceil), 0);
        assert_eq!(snap_byte(text, text.len(), Snap::Floor), text.len());

        let text = FLAG;
        assert_eq!(snap_byte(text, 1, Snap::Floor), 0);
        assert_eq!(snap_byte(text, 1, Snap::Ceil), text.len());

        let text = ACCENT;
        assert_eq!(snap_char(text, 1, Snap::Floor), 0);
        assert_eq!(snap_char(text, 1, Snap::Ceil), 2);
        assert_eq!(snap_char(text, 1, Snap::Nearest), 0);
        assert_eq!(snap_char(text, 2, Snap::Nearest), 2);
    }
}
