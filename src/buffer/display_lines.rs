//! Display lines: logical lines, except that one longer than
//! [`MAX_DISPLAY_LINE_CHARS`] is shown as several. Shaping cost grows
//! with line length and a minified file can be one line of hundreds of
//! megabytes, so the editor lays out, wraps and scrolls display lines.
//! Nothing here changes the text: no line break is inserted.

use ropey::Rope;

use super::EditorBuffer;
use super::graphemes::Snap;

/// Longest run of text handed to the shaper in one piece.
pub const MAX_DISPLAY_LINE_CHARS: usize = 8192;

/// Up to this many edited lines are measured one by one.
const DIRECT_MEASURE_LINES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LongLine {
    line: usize,
    /// Display lines beyond the first.
    extra: usize,
    /// Sum of `extra` over all earlier entries.
    extra_before: usize,
}

impl LongLine {
    fn first_display(&self) -> usize {
        self.line + self.extra_before
    }
}

/// The logical lines that need splitting, in order. Empty for ordinary
/// files, which makes display and logical indices identical.
#[derive(Default)]
pub(super) struct LongLines(Vec<LongLine>);

/// Chars of a logical line without its trailing `\n`.
fn content_range(rope: &Rope, line: usize) -> (usize, usize) {
    let start = rope.line_to_char(line);
    let mut end = rope.line_to_char(line + 1);
    if end > start && rope.get_char(end - 1) == Some('\n') {
        end -= 1;
    }
    (start, end)
}

fn measure(rope: &Rope, line: usize) -> Option<LongLine> {
    let (start, end) = content_range(rope, line);
    let extra = (end - start).div_ceil(MAX_DISPLAY_LINE_CHARS).max(1) - 1;
    (extra > 0).then_some(LongLine {
        line,
        extra,
        extra_before: 0,
    })
}

/// Long lines within `first..=last`. Only stretches without `\n` longer
/// than the limit are measured, so ordinary text costs one newline
/// search per rope chunk.
fn scan(rope: &Rope, first: usize, last: usize) -> Vec<LongLine> {
    if last - first < DIRECT_MEASURE_LINES {
        return (first..=last).filter_map(|l| measure(rope, l)).collect();
    }
    let mut found = Vec::new();
    let mut close_stretch = |from: usize, to: usize| {
        if to - from > MAX_DISPLAY_LINE_CHARS {
            let lines = rope.byte_to_line(from)..=rope.byte_to_line(to);
            found.extend(lines.filter_map(|l| measure(rope, l)));
        }
    };
    let mut at = rope.line_to_byte(first);
    let end = rope.line_to_byte(last + 1);
    let mut stretch_start = at;
    for chunk in rope.byte_slice(at..end).chunks() {
        if let (Some(head), Some(tail)) = (chunk.find('\n'), chunk.rfind('\n')) {
            close_stretch(stretch_start, at + head);
            stretch_start = at + tail + 1;
        }
        at += chunk.len();
    }
    close_stretch(stretch_start, end);
    found
}

impl LongLines {
    pub(super) fn build(rope: &Rope) -> Self {
        let mut this = Self(scan(rope, 0, rope.len_lines() - 1));
        this.renumber();
        this
    }

    fn renumber(&mut self) {
        let mut total = 0;
        for entry in &mut self.0 {
            entry.extra_before = total;
            total += entry.extra;
        }
    }

    /// Logical lines `first..=old_last` became `first..=new_last`.
    pub(super) fn update(&mut self, rope: &Rope, first: usize, old_last: usize, new_last: usize) {
        let edited = scan(rope, first, new_last);
        if self.0.is_empty() && edited.is_empty() {
            return;
        }
        let from = self.0.partition_point(|e| e.line < first);
        let to = self.0.partition_point(|e| e.line <= old_last);
        for entry in &mut self.0[to..] {
            entry.line = entry.line - old_last + new_last;
        }
        self.0.splice(from..to, edited);
        self.renumber();
    }

    fn total_extra(&self) -> usize {
        self.0.last().map_or(0, |e| e.extra_before + e.extra)
    }

    /// `(logical line, piece, pieces)` of a display line.
    fn resolve(&self, display: usize) -> (usize, usize, usize) {
        let after = self.0.partition_point(|e| e.first_display() <= display);
        let Some(entry) = after.checked_sub(1).map(|i| self.0[i]) else {
            return (display, 0, 1);
        };
        let piece = display - entry.first_display();
        if piece <= entry.extra {
            (entry.line, piece, entry.extra + 1)
        } else {
            (display - entry.extra_before - entry.extra, 0, 1)
        }
    }

    /// `(first display line, pieces)` of a logical line.
    fn locate(&self, line: usize) -> (usize, usize) {
        let at = self.0.partition_point(|e| e.line < line);
        match self.0.get(at) {
            Some(entry) if entry.line == line => (entry.first_display(), entry.extra + 1),
            Some(entry) => (line + entry.extra_before, 1),
            None => (line + self.total_extra(), 1),
        }
    }
}

impl EditorBuffer {
    pub fn display_line_count(&self) -> usize {
        self.rope.len_lines() + self.long_lines.total_extra()
    }

    /// Start of a piece, never inside a grapheme cluster.
    fn piece_start(&self, line_start: usize, piece: usize) -> usize {
        if piece == 0 {
            line_start
        } else {
            self.grapheme_snap(line_start + piece * MAX_DISPLAY_LINE_CHARS, Snap::Floor)
        }
    }

    /// Char range of a display line, without any trailing `\n`.
    pub fn display_line_range(&self, display: usize) -> (usize, usize) {
        let display = display.min(self.display_line_count() - 1);
        let (line, piece, pieces) = self.long_lines.resolve(display);
        let (start, end) = content_range(&self.rope, line);
        let to = if piece + 1 == pieces {
            end
        } else {
            self.piece_start(start, piece + 1)
        };
        (self.piece_start(start, piece), to)
    }

    /// Display line holding `pos`. A position between two pieces belongs
    /// to the later one, like a soft-wrap boundary.
    pub fn display_line_of_char(&self, pos: usize) -> usize {
        let pos = pos.min(self.len_chars());
        let line = self.line_of_char(pos);
        let (first, pieces) = self.long_lines.locate(line);
        if pieces == 1 {
            return first;
        }
        let start = self.rope.line_to_char(line);
        let mut piece = ((pos - start) / MAX_DISPLAY_LINE_CHARS).min(pieces - 1);
        // A boundary snapped back leaves `pos` in the next piece.
        if piece + 1 < pieces && pos >= self.piece_start(start, piece + 1) {
            piece += 1;
        }
        first + piece
    }

    /// Up to `max_lines` display lines from `from`:
    /// `(display_index, text_without_newline, start_char)`.
    pub fn display_lines(&self, from: usize, max_lines: usize) -> Vec<(usize, String, usize)> {
        let end = (from + max_lines).min(self.display_line_count());
        (from..end)
            .map(|display| {
                let (start, to) = self.display_line_range(display);
                (display, self.slice_chars((start, to)), start)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: usize = MAX_DISPLAY_LINE_CHARS;

    /// Display lines cover the text in order, stay within the limit and
    /// agree with the char lookup and with a freshly built index.
    fn check(b: &EditorBuffer) {
        assert_eq!(b.long_lines.0, LongLines::build(&b.rope).0, "stale index");
        let mut next = 0;
        for d in 0..b.display_line_count() {
            let (start, end) = b.display_line_range(d);
            assert!(start == next || start == next + 1, "gap before {d}");
            assert!(end - start <= MAX + 1, "display line {d} too long");
            assert_eq!(b.display_line_of_char(start), d);
            assert_eq!(b.display_line_of_char(start + (end - start) / 2), d);
            next = end;
        }
        assert_eq!(next, b.len_chars());
    }

    #[test]
    fn ordinary_text_maps_one_to_one() {
        let b = EditorBuffer::new("a\nbb\n\nccc");
        assert_eq!(b.display_line_count(), b.line_count());
        assert_eq!(b.display_lines(0, 10), b.logical_lines(0, 10));
        check(&b);
        check(&EditorBuffer::new(""));
    }

    #[test]
    fn long_lines_split_at_the_limit_only() {
        for (len, pieces) in [(MAX, 1), (MAX + 1, 2), (2 * MAX, 2), (5 * MAX + 3, 6)] {
            let b = EditorBuffer::new(&format!("top\n{}\nend", "x".repeat(len)));
            assert_eq!(b.display_line_count(), 2 + pieces, "length {len}");
            assert_eq!(b.line_count(), 3, "logical lines are untouched");
            check(&b);
        }
    }

    #[test]
    fn index_follows_edits() {
        let long = "y".repeat(3 * MAX);
        let mut b = EditorBuffer::new(&format!("one\n{long}\ntwo\n{long}\nend\n"));
        check(&b);
        b.collapse(0);
        b.insert_text("new\nlines\n");
        check(&b);
        // Split the first long line, then join it again.
        b.collapse(14 + MAX + 5);
        b.insert_text("\n");
        check(&b);
        b.backspace();
        check(&b);
        // Many lines at once takes the scanning path.
        b.insert_text(&format!("{}{long}\n", "row\n".repeat(200)));
        check(&b);
        b.set_selection(3, b.len_chars() - 3);
        b.delete();
        check(&b);
        assert_eq!(b.display_line_count(), b.line_count());
        while b.undo() {
            check(&b);
        }
        while b.redo() {
            check(&b);
        }
    }

    #[test]
    fn a_piece_boundary_never_splits_a_cluster() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let b = EditorBuffer::new(&format!("{}{family}{}", "a".repeat(MAX - 2), "b".repeat(9)));
        assert_eq!(b.display_line_range(0), (0, MAX - 2));
        assert_eq!(b.display_line_range(1).0, MAX - 2);
        check(&b);
    }
}
