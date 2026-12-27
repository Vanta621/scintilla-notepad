//! Selection, grapheme/word/UTF-16 position helpers, and caret movement.

use unicode_segmentation::UnicodeSegmentation;

use super::EditorBuffer;
use super::graphemes::Snap;
use super::wrap::{VisualRow, char_for_row_x, row_index_containing, row_x_for_char};

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Character class for word motion/selection (RichEdit stops at
/// class boundaries: word runs, whitespace runs, punctuation runs).
#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Other,
}

fn char_class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Whitespace
    } else if is_word_char(c) {
        CharClass::Word
    } else {
        CharClass::Other
    }
}

/// Longest unbroken run a word motion or double-click walks. Without it
/// one keypress would step through a whole minified or base64 file.
const MAX_WORD_RUN_CHARS: usize = 64 * 1024;

impl EditorBuffer {
    pub fn cursor(&self) -> usize {
        self.head
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn selected_text(&self) -> String {
        self.slice_chars(self.selection())
    }

    /// Selected range as a structurally shared `Rope` (`O(1)` for whole-doc,
    /// `O(log N)` for large partial selections).
    pub fn selected_rope(&self) -> ropey::Rope {
        let (s, e) = self.selection();
        super::undo::extract_rope_range(&self.rope, s, e)
    }

    /// Byte length of the active selection in `O(log N)` without allocating.
    pub fn selected_byte_len(&self) -> usize {
        let (s, e) = self.selection();
        if s >= e {
            return 0;
        }
        let sb = self.rope.char_to_byte(s);
        let eb = self.rope.char_to_byte(e);
        eb.saturating_sub(sb)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.head
    }

    pub fn selection_anchor(&self) -> usize {
        self.anchor
    }

    /// Move only the head (extend/shrink selection from the anchor).
    pub fn extend_selection_to(&mut self, pos: usize) {
        self.head = pos.min(self.len_chars());
        self.preferred_x = None;
        self.marked = None;
    }

    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        let len = self.len_chars();
        self.anchor = anchor.min(len);
        self.head = head.min(len);
        self.preferred_x = None;
        self.last_group = None;
        self.marked = None;
    }

    /// Selection update driven by an IME composition (`replaceAndMark`):
    /// like `set_selection`, but preserves the marked range and the undo
    /// grouping so consecutive composition updates keep merging.
    pub fn set_ime_selection(&mut self, anchor: usize, head: usize) {
        let len = self.len_chars();
        self.anchor = anchor.min(len);
        self.head = head.min(len);
    }

    pub fn collapse(&mut self, pos: usize) {
        self.set_selection(pos, pos);
    }

    /// IME composition range, if any.
    pub fn marked_range(&self) -> Option<(usize, usize)> {
        self.marked
    }

    pub fn clear_marked(&mut self) {
        self.marked = None;
    }

    /// New first-visible logical line when the caret lies outside the
    /// painted `rows` slice (rows cover only a viewport window of the
    /// document): the caret's own line when above `scroll_line`,
    /// otherwise `capacity - 1` lines above the caret so the caret's
    /// line is the last visible one. `None` when the caret is inside
    /// the painted range. `scroll_line` is a logical-line index,
    /// matching how the GPUI layer interprets it.
    pub fn scroll_line_for_offscreen_caret(
        &self,
        rows: &[VisualRow],
        capacity: usize,
        scroll_line: usize,
    ) -> Option<usize> {
        let first = rows.first()?;
        let last = rows.last()?;
        if self.head >= first.start && self.head <= last.end {
            return None;
        }
        let caret_line = self.line_of_char_pub(self.head);
        let visible = capacity.max(1);
        Some(if caret_line < scroll_line {
            caret_line
        } else {
            caret_line.saturating_sub(visible.saturating_sub(1))
        })
    }

    /// 0-based logical line containing char `pos`.
    pub(super) fn line_of_char(&self, pos: usize) -> usize {
        self.rope.char_to_line(pos.min(self.len_chars()))
    }

    pub fn line_of_char_pub(&self, pos: usize) -> usize {
        self.line_of_char(pos)
    }

    pub fn line_col(&self, pos: usize) -> (usize, usize) {
        let pos = pos.min(self.len_chars());
        let line = self.line_of_char(pos);
        let line_start = self.rope.line_to_char(line);
        (line + 1, pos - line_start + 1)
    }

    pub fn logical_line_range(&self, pos: usize) -> (usize, usize) {
        let pos = pos.min(self.len_chars());
        let line = self.line_of_char(pos);
        let start = self.rope.line_to_char(line);
        let end = if line + 1 < self.rope.len_lines() {
            self.rope.line_to_char(line + 1)
        } else {
            self.len_chars()
        };
        (start, end)
    }

    /// Range of the character-class run (word, whitespace, or
    /// punctuation) touching `pos`, for double-click. RichEdit
    /// double-click selects by class, not only alphanumeric words.
    pub fn word_range_at(&self, pos: usize) -> Option<(usize, usize)> {
        let len = self.len_chars();
        if len == 0 {
            return None;
        }
        let pos = self.grapheme_snap(pos, Snap::Floor);
        let at = |p: usize| self.grapheme_class_at(p);
        let probe = if at(pos) == Some(CharClass::Word) {
            pos
        } else if pos > 0 {
            let prev = self.prev_grapheme(pos);
            if at(prev) == Some(CharClass::Word)
                && (pos >= len || at(pos) == Some(CharClass::Whitespace))
            {
                prev
            } else {
                pos.min(len - 1)
            }
        } else {
            pos.min(len - 1)
        };
        let probe = self.grapheme_snap(probe, Snap::Floor);
        let cls = at(probe)?;
        let mut s = probe;
        while s > 0 && probe - s < MAX_WORD_RUN_CHARS {
            let prev = self.prev_grapheme(s);
            if at(prev) != Some(cls) {
                break;
            }
            s = prev;
        }
        let mut e = self.next_grapheme(probe);
        while e < len && e - probe < MAX_WORD_RUN_CHARS && at(e) == Some(cls) {
            e = self.next_grapheme(e);
        }
        Some((s, e))
    }

    pub(super) fn prev_grapheme(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut from = pos.saturating_sub(32);
        loop {
            if from == 0 {
                break;
            }
            let wider_from = from.saturating_sub(32);
            let wider = self.slice_chars((wider_from, pos));
            let want_byte = self.slice_chars((wider_from, from)).len();
            if wider.grapheme_indices(true).any(|(i, _)| i == want_byte) {
                break;
            }
            from = wider_from;
        }
        let window = self.slice_chars((from, pos));
        let mut last = 0usize;
        for (idx, _) in window.grapheme_indices(true) {
            if idx < window.len() {
                last = idx;
            }
        }
        from + window[..last].chars().count()
    }

    pub(super) fn next_grapheme(&self, pos: usize) -> usize {
        let len = self.len_chars();
        if pos >= len {
            return len;
        }
        let mut to = (pos + 32).min(len);
        loop {
            let window = self.slice_chars((pos, to));
            if let Some((idx, _)) = window.grapheme_indices(true).find(|(i, _)| *i > 0) {
                return pos + window[..idx].chars().count();
            }
            if to >= len {
                return len;
            }
            to = (to + 32).min(len);
        }
    }

    /// Whether `pos` starts a new grapheme cluster.
    fn is_grapheme_boundary(&self, pos: usize) -> bool {
        let len = self.len_chars();
        if pos == 0 || pos >= len {
            return true;
        }
        // Segmentation is context sensitive, so widen until the window
        // either confirms `pos` as a boundary or covers the document.
        let mut from = pos.saturating_sub(32);
        let mut to = (pos + 32).min(len);
        loop {
            let window = self.slice_chars((from, to));
            let want = self.slice_chars((from, pos)).len();
            if window
                .grapheme_indices(true)
                .any(|(start, _)| start == want)
            {
                return true;
            }
            if from == 0 && to == len {
                return false;
            }
            from = from.saturating_sub(32);
            to = (to + 32).min(len);
        }
    }

    /// Snap a char position to a grapheme-cluster boundary
    /// (`Snap::Floor` start, `Snap::Ceil` end, `Snap::Nearest` closer edge).
    pub fn grapheme_snap(&self, pos: usize, mode: Snap) -> usize {
        let len = self.len_chars();
        let pos = pos.min(len);
        if pos == 0 || pos == len || self.is_grapheme_boundary(pos) {
            return pos;
        }
        let mut start = pos;
        while start > 0 && !self.is_grapheme_boundary(start) {
            start -= 1;
        }
        let mut end = pos;
        while end < len && !self.is_grapheme_boundary(end) {
            end += 1;
        }
        match mode {
            Snap::Floor => start,
            Snap::Ceil => end,
            Snap::Nearest => {
                if pos - start <= end - pos {
                    start
                } else {
                    end
                }
            }
        }
    }

    /// Character class of the cluster starting at `pos`: the base scalar
    /// decides, so combining marks stay attached to their letter.
    fn grapheme_class_at(&self, pos: usize) -> Option<CharClass> {
        if pos >= self.len_chars() {
            return None;
        }
        let end = self.next_grapheme(pos);
        self.slice_chars((pos, end)).chars().next().map(char_class)
    }

    pub(super) fn prev_word_start(&self, pos: usize) -> usize {
        let mut p = self.grapheme_snap(pos, Snap::Floor);
        let limit = p.saturating_sub(MAX_WORD_RUN_CHARS);
        while p > limit {
            let prev = self.prev_grapheme(p);
            if self.grapheme_class_at(prev) != Some(CharClass::Whitespace) {
                break;
            }
            p = prev;
        }
        if p == 0 {
            return 0;
        }
        let Some(cls) = self.grapheme_class_at(self.prev_grapheme(p)) else {
            return 0;
        };
        let limit = p.saturating_sub(MAX_WORD_RUN_CHARS);
        while p > limit {
            let prev = self.prev_grapheme(p);
            if self.grapheme_class_at(prev) != Some(cls) {
                break;
            }
            p = prev;
        }
        p
    }

    pub(super) fn next_word_start(&self, pos: usize) -> usize {
        let len = self.len_chars();
        let mut p = self.grapheme_snap(pos, Snap::Floor);
        if p < len && self.grapheme_class_at(p) == Some(CharClass::Whitespace) {
            let limit = p + MAX_WORD_RUN_CHARS;
            while p < len.min(limit) && self.grapheme_class_at(p) == Some(CharClass::Whitespace) {
                p = self.next_grapheme(p);
            }
        }
        if p >= len {
            return len;
        }
        let Some(cls) = self.grapheme_class_at(p) else {
            return len;
        };
        let limit = p + MAX_WORD_RUN_CHARS;
        while p < len.min(limit) && self.grapheme_class_at(p) == Some(cls) {
            p = self.next_grapheme(p);
        }
        p
    }

    // UTF-16 offset conversion for IME (`EntityInputHandler` works in UTF-16).
    pub fn char_to_utf16(&self, pos: usize) -> usize {
        self.rope.char_to_utf16_cu(pos.min(self.len_chars()))
    }

    /// An offset inside a surrogate pair maps to the char after it.
    pub fn utf16_to_char(&self, offset_utf16: usize) -> usize {
        let offset = offset_utf16.min(self.rope.len_utf16_cu());
        let pos = self.rope.utf16_cu_to_char(offset);
        pos + usize::from(self.rope.char_to_utf16_cu(pos) < offset)
    }

    pub(super) fn move_head(&mut self, target: usize, extend: bool) {
        let target = target.min(self.len_chars());
        if extend {
            self.head = target;
        } else {
            self.anchor = target;
            self.head = target;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        self.preferred_x = None;
        if !extend && self.has_selection() {
            let s = self.selection().0;
            self.collapse(s);
            return;
        }
        let t = self.prev_grapheme(self.head);
        self.move_head(t, extend);
        self.last_group = None;
    }

    pub fn move_right(&mut self, extend: bool) {
        self.preferred_x = None;
        if !extend && self.has_selection() {
            let e = self.selection().1;
            self.collapse(e);
            return;
        }
        let t = self.next_grapheme(self.head);
        self.move_head(t, extend);
        self.last_group = None;
    }

    pub fn move_word_left(&mut self, extend: bool) {
        self.preferred_x = None;
        let t = self.prev_word_start(self.head);
        self.move_head(t, extend);
        self.last_group = None;
    }

    pub fn move_word_right(&mut self, extend: bool) {
        self.preferred_x = None;
        let t = self.next_word_start(self.head);
        self.move_head(t, extend);
        self.last_group = None;
    }

    /// Visual-row vertical movement. `rows` are the currently laid-out
    /// visual rows (from headless `visual_rows` or the GPUI layer).
    pub fn move_up(&mut self, extend: bool, rows: Option<&[VisualRow]>) {
        // Non-extending Up from a selection starts at its top edge
        // (RichEdit collapse-then-move), not at the head.
        let origin = if !extend && self.has_selection() {
            self.selection().0
        } else {
            self.head
        };
        let target = self.vertical_target_from(origin, -1, rows);
        self.move_head(target, extend);
        self.last_group = None;
    }

    pub fn move_down(&mut self, extend: bool, rows: Option<&[VisualRow]>) {
        let origin = if !extend && self.has_selection() {
            self.selection().1
        } else {
            self.head
        };
        let target = self.vertical_target_from(origin, 1, rows);
        self.move_head(target, extend);
        self.last_group = None;
    }

    fn vertical_target(&mut self, delta: isize, rows: Option<&[VisualRow]>) -> usize {
        let origin = self.head;
        self.vertical_target_from(origin, delta, rows)
    }

    fn vertical_target_from(
        &mut self,
        origin: usize,
        delta: isize,
        rows: Option<&[VisualRow]>,
    ) -> usize {
        let painted =
            rows.filter(|r| r.len() > 1 && origin >= r[0].start && origin <= r[r.len() - 1].end);
        if let Some(rows) = painted {
            let row_idx = row_index_containing(rows, origin);
            let raw_target = row_idx as isize + delta;
            if raw_target >= 0 && raw_target < rows.len() as isize {
                let pref_x = *self
                    .preferred_x
                    .get_or_insert_with(|| row_x_for_char(&rows[row_idx], origin));
                let row = rows[raw_target as usize];
                return self.grapheme_snap(char_for_row_x(&row, pref_x), Snap::Nearest);
            }
        }
        let (line, col1) = self.line_col(origin);
        let total = self.rope.len_lines() as isize;
        if delta < 0 && line == 1 {
            return 0;
        }
        if delta > 0 && line as isize >= total {
            return self.len_chars();
        }
        let col = col1 - 1;
        let new_line = (line as isize + delta).clamp(1, total) as usize;
        let start = self.rope.line_to_char(new_line - 1);
        let (ls, le) = self.logical_line_range(start);
        let ends_with_newline = le > ls && self.rope.get_char(le - 1) == Some('\n');
        let line_len = (le - ls).saturating_sub(if ends_with_newline { 1 } else { 0 });
        self.grapheme_snap(start + col.min(line_len), Snap::Nearest)
    }

    pub fn move_home(&mut self, extend: bool, rows: Option<&[VisualRow]>) {
        self.preferred_x = None;
        let target = self.home_target(rows);
        self.move_head(target, extend);
        self.last_group = None;
    }

    pub fn move_end(&mut self, extend: bool, rows: Option<&[VisualRow]>) {
        self.preferred_x = None;
        let target = self.end_target(rows);
        self.move_head(target, extend);
        self.last_group = None;
    }

    fn painted_rows<'a>(&self, rows: Option<&'a [VisualRow]>) -> Option<&'a [VisualRow]> {
        rows.filter(|r| r.len() > 1 && self.head >= r[0].start && self.head <= r[r.len() - 1].end)
    }

    fn home_target(&self, rows: Option<&[VisualRow]>) -> usize {
        if let Some(rows) = self.painted_rows(rows) {
            let row = &rows[row_index_containing(rows, self.head)];
            if self.head == row.start {
                let logical = self.logical_line_range(self.head).0;
                if logical != row.start {
                    return logical;
                }
            }
            return row.start;
        }
        self.logical_line_range(self.head).0
    }

    fn end_target(&self, rows: Option<&[VisualRow]>) -> usize {
        let logical_end = |pos: usize| -> usize {
            let (s, e) = self.logical_line_range(pos);
            if e > s && self.rope.get_char(e - 1) == Some('\n') {
                e - 1
            } else {
                e
            }
        };
        if let Some(rows) = self.painted_rows(rows) {
            let row = &rows[row_index_containing(rows, self.head)];
            if self.head == row.end {
                let logical = logical_end(self.head);
                if logical != row.end {
                    return logical;
                }
            }
            return row.end;
        }
        logical_end(self.head)
    }

    /// Ctrl+PageUp/Ctrl+PageDown: move to the first/last painted
    /// visual row at the remembered x (RichEdit screen edges);
    /// without a usable painted slice, the document start/end.
    pub fn move_screen_edge(&mut self, extend: bool, rows: Option<&[VisualRow]>, top: bool) {
        let painted = rows.filter(|r| {
            !r.is_empty() && self.head >= r[0].start && self.head <= r[r.len() - 1].end
        });
        let target = match painted {
            Some(rows) => {
                let row_idx = row_index_containing(rows, self.head);
                let pref_x = *self
                    .preferred_x
                    .get_or_insert_with(|| row_x_for_char(&rows[row_idx], self.head));
                let row = if top { &rows[0] } else { &rows[rows.len() - 1] };
                self.grapheme_snap(char_for_row_x(row, pref_x), Snap::Nearest)
            }
            None => {
                if top {
                    0
                } else {
                    self.len_chars()
                }
            }
        };
        self.move_head(target, extend);
        self.last_group = None;
    }

    pub fn move_page(
        &mut self,
        extend: bool,
        rows: Option<&[VisualRow]>,
        page_rows: usize,
        down: bool,
    ) {
        let delta = if down {
            page_rows as isize
        } else {
            -(page_rows as isize)
        };
        if !extend && self.has_selection() {
            let edge = if down {
                self.selection().1
            } else {
                self.selection().0
            };
            self.anchor = edge;
            self.head = edge;
        }
        let painted = rows
            .filter(|r| r.len() > 1 && self.head >= r[0].start && self.head <= r[r.len() - 1].end);
        let painted_target = painted.and_then(|rows| {
            let row_idx = row_index_containing(rows, self.head);
            let raw = row_idx as isize + delta;
            (raw >= 0 && raw < rows.len() as isize).then(|| {
                let pref_x = *self
                    .preferred_x
                    .get_or_insert_with(|| row_x_for_char(&rows[row_idx], self.head));
                let row = rows[raw as usize];
                self.grapheme_snap(char_for_row_x(&row, pref_x), Snap::Nearest)
            })
        });
        if let Some(t) = painted_target {
            self.move_head(t, extend);
        } else {
            for _ in 0..page_rows {
                let t = self.vertical_target(if down { 1 } else { -1 }, None);
                self.head = t;
                if !extend {
                    self.anchor = t;
                }
            }
        }
        self.last_group = None;
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.preferred_x = None;
        self.move_head(0, extend);
        self.last_group = None;
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.preferred_x = None;
        let len = self.len_chars();
        self.move_head(len, extend);
        self.last_group = None;
    }

    /// Ctrl+Up: start of the caret's paragraph (logical line), or of
    /// the previous one when already there.
    pub fn move_paragraph_up(&mut self, extend: bool) {
        self.preferred_x = None;
        let line = self.line_of_char(self.head);
        let start = self.rope.line_to_char(line);
        let target = if self.head > start || line == 0 {
            start
        } else {
            self.rope.line_to_char(line - 1)
        };
        self.move_head(target, extend);
        self.last_group = None;
    }

    /// Ctrl+Down: start of the next paragraph (logical line), or the
    /// document end on the last one.
    pub fn move_paragraph_down(&mut self, extend: bool) {
        self.preferred_x = None;
        let line = self.line_of_char(self.head);
        let target = if line + 1 < self.rope.len_lines() {
            self.rope.line_to_char(line + 1)
        } else {
            self.len_chars()
        };
        self.move_head(target, extend);
        self.last_group = None;
    }
}
