//! Text mutations, IME composition updates, word/line deletions, and replace-all.

use ropey::{Rope, RopeBuilder};
use unicode_segmentation::UnicodeSegmentation;

use super::EditorBuffer;
use super::undo::{Change, Edit, EditTxn, GroupKind};

/// The in-memory line ending is always `\n`.
pub(crate) fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Single-pass streaming `\r\n` / `\r` → `\n` normalization straight into a
/// `Rope`, avoiding intermediate full-document `String` copies on large pastes.
pub(crate) fn rope_from_str_lf(text: &str) -> Rope {
    if !text.as_bytes().contains(&b'\r') {
        return Rope::from_str(text);
    }
    let mut builder = RopeBuilder::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            if i > start {
                builder.append(&text[start..i]);
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                // Skip `\r`; the following `\n` stays as the start of the next chunk.
                start = i + 1;
                i += 2;
            } else {
                builder.append("\n");
                start = i + 1;
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        builder.append(&text[start..]);
    }
    builder.finish()
}

impl EditorBuffer {
    /// Type one character through the IME commit path — the same code
    /// production typing takes, so headless tests exercise the real
    /// grouping semantics (consecutive non-whitespace commits merge;
    /// a whitespace commit joins the word chunk and ends it).
    pub fn type_char(&mut self, c: char) {
        let mut buf = String::new();
        buf.push(c);
        self.ime_commit(None, &buf);
    }

    /// Insert text as a single undo step (paste, IME commit, etc.).
    /// Line endings are normalised to `\n` in a single streaming pass.
    pub fn insert_text(&mut self, text: &str) {
        self.insert_rope(rope_from_str_lf(text));
    }

    /// Insert an already LF-normalised `Rope` as a single undo step with
    /// structural sharing (zero-copy for large in-app pastes).
    pub fn insert_rope(&mut self, rope: Rope) {
        let sel = self.selection();
        self.replace_range_rope_grouped(sel, rope, GroupKind::Paste);
        self.last_group = None;
        self.marked = None;
    }

    /// Replace `range` with `repl` (autocorrect). When the range lies
    /// inside the most recent single-change undo step's inserted text
    /// (the just-typed word), the correction merges into that step so
    /// one undo removes word + correction together; otherwise it
    /// records its own step. Collapses the caret after `repl`.
    pub fn correct_word(&mut self, range: (usize, usize), repl: &str) {
        let (s, e) = (range.0.min(self.len_chars()), range.1.min(self.len_chars()));
        if s >= e {
            return;
        }
        let inserted = Rope::from_str(repl);
        let after = s + inserted.len_chars();
        let removed = Rope::from(self.rope.slice(s..e));
        let version_before = self.version;
        let version_after = self.alloc_version();
        let mut merged = false;
        if let Some(txn) = self.undo_stack.last_mut()
            && let Edit::Splice(ch) = &mut txn.edit
            && ch.start <= s
            && e <= ch.start + ch.inserted.len_chars()
        {
            let at = s - ch.start;
            ch.inserted.remove(at..e - ch.start);
            ch.inserted.insert(at, repl);
            txn.sel_after = (after, after);
            txn.version_after = version_after;
            merged = true;
        }
        self.splice(s, e - s, &inserted);
        self.version = version_after;
        self.redo_stack.clear();
        if !merged {
            self.undo_stack.push(EditTxn {
                edit: Edit::Splice(Change {
                    start: s,
                    removed,
                    inserted,
                }),
                sel_before: (s, e),
                sel_after: (after, after),
                group: GroupKind::Other,
                version_before,
                version_after,
            });
        }
        self.last_group = None;
        self.marked = None;
        self.anchor = after;
        self.head = after;
        self.preferred_x = None;
    }

    /// IME composition update (`setMarkedText`): replace the marked (or
    /// selected) range and remember the new marked range. Consecutive
    /// composition updates merge into one undo step.
    pub fn ime_replace(&mut self, range: Option<(usize, usize)>, text: &str) {
        self.ime_replace_inner(range, text, true);
    }

    /// IME/typing commit (`insertText`): replace the marked (or selected)
    /// range and clear the composing state. A commit must never leave a
    /// marked range behind, or the next keystroke replaces its text.
    pub fn ime_commit(&mut self, range: Option<(usize, usize)>, text: &str) {
        self.ime_replace_inner(range, text, false);
    }

    fn ime_replace_inner(&mut self, range: Option<(usize, usize)>, text: &str, mark: bool) {
        let normalised = to_lf(text);
        let mut target = range.or(self.marked).unwrap_or_else(|| self.selection());
        if self.overwrite
            && !mark
            && range.is_none()
            && self.marked.is_none()
            && !self.has_selection()
            && normalised.graphemes(true).count() == 1
        {
            let pos = self.head.min(self.len_chars());
            if pos < self.len_chars() && self.rope.get_char(pos) != Some('\n') {
                target = (pos, self.next_grapheme(pos));
            }
        }
        let start = target.0.min(self.len_chars());
        let had_selection = self.has_selection();
        let group = if mark {
            GroupKind::Ime
        } else if had_selection {
            GroupKind::Other
        } else if normalised.graphemes(true).count() == 1 {
            GroupKind::Typing
        } else {
            GroupKind::Other
        };
        self.replace_range_grouped(target, &normalised, group);
        if !mark
            && (had_selection
                || (group == GroupKind::Typing
                    && normalised.chars().last().is_some_and(|c| c.is_whitespace())))
        {
            self.last_group = None;
        }
        if mark && !normalised.is_empty() {
            self.marked = Some((start, start + normalised.chars().count()));
        } else {
            self.marked = None;
        }
        let cursor = start + normalised.chars().count();
        self.anchor = cursor;
        self.head = cursor;
    }

    /// Deletes backward one grapheme (or the selection). Returns
    /// whether the document changed.
    pub fn backspace(&mut self) -> bool {
        if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            self.last_group = None;
            return true;
        }
        if self.head == 0 {
            return false;
        }
        let prev = self.prev_grapheme(self.head);
        self.replace_range_grouped((prev, self.head), "", GroupKind::Backspace);
        true
    }

    /// Deletes forward one grapheme (or the selection). Returns
    /// whether the document changed.
    pub fn delete(&mut self) -> bool {
        if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            self.last_group = None;
            return true;
        }
        if self.head >= self.len_chars() {
            return false;
        }
        let next = self.next_grapheme(self.head);
        self.replace_range_grouped((self.head, next), "", GroupKind::Delete);
        true
    }

    pub fn delete_word_before(&mut self) -> bool {
        let changed = if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            true
        } else {
            let start = self.prev_word_start(self.head);
            if start < self.head {
                self.replace_range_grouped((start, self.head), "", GroupKind::Other);
                true
            } else {
                false
            }
        };
        self.last_group = None;
        changed
    }

    pub fn delete_word_after(&mut self) -> bool {
        let changed = if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            true
        } else {
            let end = self.next_word_start(self.head);
            if end > self.head {
                self.replace_range_grouped((self.head, end), "", GroupKind::Other);
                true
            } else {
                false
            }
        };
        self.last_group = None;
        changed
    }

    /// Delete from the logical line start to the caret. With a
    /// selection, deletes the selection instead (like the word ops).
    pub fn delete_to_line_start(&mut self) -> bool {
        let changed = if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            true
        } else {
            let start = self.logical_line_range(self.head).0;
            if start < self.head {
                self.replace_range_grouped((start, self.head), "", GroupKind::Other);
                true
            } else {
                false
            }
        };
        self.last_group = None;
        changed
    }

    /// Delete from the caret to the logical line end (excluding the
    /// trailing newline). With a selection, deletes the selection.
    pub fn delete_to_line_end(&mut self) -> bool {
        let changed = if self.has_selection() {
            let sel = self.selection();
            self.replace_range_grouped(sel, "", GroupKind::Other);
            true
        } else {
            let (_, e) = self.logical_line_range(self.head);
            let end = if e > 0 && self.rope.get_char(e - 1) == Some('\n') {
                e - 1
            } else {
                e
            };
            if self.head < end {
                self.replace_range_grouped((self.head, end), "", GroupKind::Other);
                true
            } else {
                false
            }
        };
        self.last_group = None;
        changed
    }

    /// Replace all `ranges` (from `search::find_all` on the current text)
    /// as ONE undo step.
    pub fn replace_all(&mut self, ranges: &[(usize, usize)], replacement: &str) {
        let Some(&(first, _)) = ranges.first() else {
            return;
        };
        let normalised = to_lf(replacement);
        let after = crate::search::replaced(&self.rope, ranges, &normalised);
        self.apply_replaced(after, first + normalised.chars().count());
    }

    /// Install a replace-all result computed from the current text as one
    /// undo step, with the caret at `caret`.
    pub fn apply_replaced(&mut self, after: Rope, caret: usize) {
        let sel_before = (self.anchor, self.head);
        let caret = caret.min(after.len_chars());
        let before = self.snapshot();
        let version_before = self.version;
        let version_after = self.alloc_version();
        self.swap_rope(after.clone());
        self.version = version_after;
        self.undo_stack.push(EditTxn {
            edit: Edit::Swap { before, after },
            sel_before,
            sel_after: (caret, caret),
            group: GroupKind::Other,
            version_before,
            version_after,
        });
        self.redo_stack.clear();
        self.anchor = caret;
        self.head = caret;
        self.last_group = None;
        self.marked = None;
    }

    /// Replace the whole document (file load / external reload). Clears
    /// undo history and selection.
    pub fn set_text(&mut self, text: &str) {
        self.set_rope(Rope::from_str(text));
    }

    pub fn set_rope(&mut self, rope: Rope) {
        self.swap_rope(rope);
        self.version = self.alloc_version();
        self.anchor = 0;
        self.head = 0;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_group = None;
        self.marked = None;
        self.preferred_x = None;
    }

    /// Logical line range `(first_line, last_line)` inclusive covered by
    /// the current selection. If the selection ends at column 0 of a
    /// following line (e.g. triple-click / Shift+Down), that trailing
    /// empty line is excluded.
    fn selected_line_span(&self) -> (usize, usize) {
        let (s, e) = self.selection();
        let first = self.rope.char_to_line(s);
        let mut last = self.rope.char_to_line(e);
        if e > s && last > first && e == self.rope.line_to_char(last) {
            last -= 1;
        }
        (first, last)
    }

    /// Single-step undoable splice that preserves explicit `(new_anchor, new_head)`.
    fn apply_line_edit(
        &mut self,
        range: (usize, usize),
        replacement: &str,
        new_anchor: usize,
        new_head: usize,
    ) {
        let sel_before = (self.anchor, self.head);
        let (s, e) = (range.0.min(self.len_chars()), range.1.min(self.len_chars()));
        let removed = Rope::from(self.rope.slice(s..e));
        let inserted = Rope::from_str(replacement);
        let version_before = self.version;
        let version_after = self.alloc_version();
        self.splice(s, e - s, &inserted);
        let len = self.len_chars();
        let new_anchor = new_anchor.min(len);
        let new_head = new_head.min(len);
        self.version = version_after;
        self.undo_stack.push(EditTxn {
            edit: Edit::Splice(Change {
                start: s,
                removed,
                inserted,
            }),
            sel_before,
            sel_after: (new_anchor, new_head),
            group: GroupKind::Other,
            version_before,
            version_after,
        });
        self.redo_stack.clear();
        self.anchor = new_anchor;
        self.head = new_head;
        self.last_group = None;
        self.marked = None;
        self.preferred_x = None;
    }

    /// Tab key: when the selection spans multiple lines, indent every
    /// touched line with `\t` in one undo step while preserving the
    /// selection. Otherwise insert a single `\t` at the caret/selection.
    pub fn indent_lines(&mut self) {
        let (first, last) = self.selected_line_span();
        if first == last {
            self.insert_text("\t");
            return;
        }
        let block_start = self.rope.line_to_char(first);
        let block_end = self.rope.line_to_char(last + 1);
        let mut out = String::with_capacity((block_end - block_start) + (last - first + 1));
        for line in first..=last {
            out.push('\t');
            let ls = self.rope.line_to_char(line);
            let le = self.rope.line_to_char(line + 1);
            for chunk in self.rope.slice(ls..le).chunks() {
                out.push_str(chunk);
            }
        }
        let added_total = last - first + 1;
        let adjust = |pos: usize| -> usize {
            if pos <= block_start {
                pos
            } else if pos >= block_end {
                pos + added_total
            } else {
                let l = self.rope.char_to_line(pos);
                pos + (l - first + 1)
            }
        };
        let new_anchor = adjust(self.anchor);
        let new_head = adjust(self.head);
        self.apply_line_edit((block_start, block_end), &out, new_anchor, new_head);
    }

    /// Shift+Tab: remove one leading `\t` or up to 4 leading spaces from
    /// the current line or every selected line in one undo step.
    pub fn dedent_lines(&mut self) -> bool {
        let (first, last) = self.selected_line_span();
        let block_start = self.rope.line_to_char(first);
        let block_end = self.rope.line_to_char(last + 1);
        let mut out = String::with_capacity(block_end - block_start);
        let mut removed_per_line: Vec<usize> = Vec::with_capacity(last - first + 1);
        let mut total_removed = 0usize;
        for line in first..=last {
            let ls = self.rope.line_to_char(line);
            let le = self.rope.line_to_char(line + 1);
            let mut strip = 0usize;
            if ls < le && self.rope.get_char(ls) == Some('\t') {
                strip = 1;
            } else {
                while strip < 4 && ls + strip < le && self.rope.get_char(ls + strip) == Some(' ') {
                    strip += 1;
                }
            }
            removed_per_line.push(strip);
            total_removed += strip;
            for chunk in self.rope.slice(ls + strip..le).chunks() {
                out.push_str(chunk);
            }
        }
        if total_removed == 0 {
            return false;
        }
        let adjust = |pos: usize| -> usize {
            if pos <= block_start {
                pos
            } else if pos >= block_end {
                pos - total_removed
            } else {
                let l = self.rope.char_to_line(pos);
                let rel_line = l - first;
                let removed_before: usize = removed_per_line[..rel_line].iter().sum();
                let line_start = self.rope.line_to_char(l);
                let col = pos - line_start;
                let removed_here = removed_per_line[rel_line].min(col);
                pos - removed_before - removed_here
            }
        };
        let new_anchor = adjust(self.anchor);
        let new_head = adjust(self.head);
        self.apply_line_edit((block_start, block_end), &out, new_anchor, new_head);
        true
    }

    /// Alt+Up: move the current line or selected lines up by one line.
    pub fn move_lines_up(&mut self) -> bool {
        let (first, last) = self.selected_line_span();
        if first == 0 {
            return false;
        }
        let prev_line = first - 1;
        let prev_start = self.rope.line_to_char(prev_line);
        let block_start = self.rope.line_to_char(first);
        let block_end = self.rope.line_to_char(last + 1);
        let prev_len = block_start - prev_start; // includes trailing '\n'
        let prev_text = self.rope.slice(prev_start..block_start).to_string();
        let block_text = self.rope.slice(block_start..block_end).to_string();
        let (replacement, new_anchor, new_head) = if block_text.ends_with('\n') {
            let mut out = String::with_capacity(block_text.len() + prev_text.len());
            out.push_str(&block_text);
            out.push_str(&prev_text);
            (out, self.anchor - prev_len, self.head - prev_len)
        } else {
            // Moving the last line (no trailing '\n') up: swap the '\n'
            // from prev_text to the end of block_text so line count stays equal.
            let prev_no_nl = prev_text.strip_suffix('\n').unwrap_or(&prev_text);
            let mut out = String::with_capacity(block_text.len() + prev_text.len());
            out.push_str(&block_text);
            out.push('\n');
            out.push_str(prev_no_nl);
            (out, self.anchor - prev_len, self.head - prev_len)
        };
        self.apply_line_edit((prev_start, block_end), &replacement, new_anchor, new_head);
        true
    }

    /// Alt+Down: move the current line or selected lines down by one line.
    pub fn move_lines_down(&mut self) -> bool {
        let (first, last) = self.selected_line_span();
        if last + 1 >= self.rope.len_lines() {
            return false;
        }
        let block_start = self.rope.line_to_char(first);
        let block_end = self.rope.line_to_char(last + 1);
        let next_end = self.rope.line_to_char(last + 2);
        let block_text = self.rope.slice(block_start..block_end).to_string();
        let next_text = self.rope.slice(block_end..next_end).to_string();
        let (replacement, delta) = if next_text.ends_with('\n') {
            let next_chars = next_end - block_end;
            let mut out = String::with_capacity(block_text.len() + next_text.len());
            out.push_str(&next_text);
            out.push_str(&block_text);
            (out, next_chars)
        } else {
            // Moving above the last line (no trailing '\n'): transfer the
            // '\n' from block_text onto next_text.
            let block_no_nl = block_text.strip_suffix('\n').unwrap_or(&block_text);
            let next_chars = (next_end - block_end) + 1; // + '\n'
            let mut out = String::with_capacity(block_text.len() + next_text.len());
            out.push_str(&next_text);
            out.push('\n');
            out.push_str(block_no_nl);
            (out, next_chars)
        };
        let new_anchor = self.anchor + delta;
        let new_head = self.head + delta;
        self.apply_line_edit((block_start, next_end), &replacement, new_anchor, new_head);
        true
    }

    /// Ctrl+D: duplicate the active selection right after itself (selecting
    /// the copy), or when no selection is active, duplicate the current
    /// line below it and move the caret to the same column on the copy.
    pub fn duplicate_selection_or_line(&mut self) {
        if self.has_selection() {
            let (s, e) = self.selection();
            let text = self.rope.slice(s..e).to_string();
            let len = e - s;
            let (new_anchor, new_head) = if self.anchor <= self.head {
                (e, e + len)
            } else {
                (e + len, e)
            };
            self.apply_line_edit((e, e), &text, new_anchor, new_head);
            return;
        }
        let line = self.rope.char_to_line(self.head);
        let ls = self.rope.line_to_char(line);
        let le = self.rope.line_to_char(line + 1);
        let col = self.head - ls;
        let raw = self.rope.slice(ls..le).to_string();
        if raw.ends_with('\n') {
            let insert_at = le;
            let new_pos = le + col;
            self.apply_line_edit((insert_at, insert_at), &raw, new_pos, new_pos);
        } else {
            let mut insert = String::with_capacity(raw.len() + 1);
            insert.push('\n');
            insert.push_str(&raw);
            let new_pos = le + 1 + col;
            self.apply_line_edit((le, le), &insert, new_pos, new_pos);
        }
    }
}
