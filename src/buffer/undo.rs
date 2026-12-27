//! Undo/redo transaction log and coalescing logic for `EditorBuffer`.

use ropey::Rope;

use super::words::WordTally;
use super::{EditorBuffer, display_lines::LongLines};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroupKind {
    Typing,
    Backspace,
    Delete,
    Paste,
    Ime,
    Other,
}

/// One replaced range. Both sides are ropes: a large cut or paste shares
/// its text with the document instead of copying it into the log.
#[derive(Clone, Debug)]
pub(super) struct Change {
    pub(super) start: usize,
    pub(super) removed: Rope,
    pub(super) inserted: Rope,
}

#[derive(Clone, Debug)]
pub(super) enum Edit {
    Splice(Change),
    /// Whole-document states around a replace-all. Ropes share their
    /// unchanged parts, so this holds only what the replacement touched.
    Swap {
        before: Rope,
        after: Rope,
    },
}

#[derive(Clone, Debug)]
pub(super) struct EditTxn {
    pub(super) edit: Edit,
    pub(super) sel_before: (usize, usize),
    pub(super) sel_after: (usize, usize),
    pub(super) group: GroupKind,
    pub(super) version_before: u64,
    pub(super) version_after: u64,
}

/// Extracts `[s..e)` as a `Rope` while preserving structural sharing for
/// large ranges (`O(1)` for whole-document, `O(log N)` via `split_off`
/// for large slices), avoiding multi-gigabyte copies on huge edits.
pub(super) fn extract_rope_range(rope: &Rope, s: usize, e: usize) -> Rope {
    let len = rope.len_chars();
    let s = s.min(len);
    let e = e.min(len).max(s);
    if s == e {
        return Rope::new();
    }
    if s == 0 && e == len {
        return rope.clone();
    }
    if e - s > INLINE_INSERT_BYTES {
        let mut copy = rope.clone();
        if e < len {
            let _ = copy.split_off(e);
        }
        if s > 0 { copy.split_off(s) } else { copy }
    } else {
        Rope::from(rope.slice(s..e))
    }
}

/// Inserts up to this size go in as text; larger ones are joined as
/// shared rope nodes.
const INLINE_INSERT_BYTES: usize = 4096;

impl EditorBuffer {
    /// The only in-place mutation of the rope: keeps the word count and
    /// the long-line index in step with the text.
    pub(super) fn splice(&mut self, start: usize, removed_chars: usize, inserted: &Rope) {
        let removed_end = start + removed_chars;
        let inserted_chars = inserted.len_chars();
        let first_line = self.rope.char_to_line(start);
        let old_last_line = self.rope.char_to_line(removed_end);
        let words_before = WordTally::before_edit(&self.rope, start, removed_chars, inserted_chars);

        self.rope.remove(start..removed_end);
        if inserted.len_bytes() <= INLINE_INSERT_BYTES {
            self.rope.insert(start, &String::from(inserted));
        } else {
            let tail = self.rope.split_off(start);
            self.rope.append(inserted.clone());
            self.rope.append(tail);
        }

        self.words
            .after_edit(&self.rope, start, inserted_chars, words_before);
        let new_last_line = self.rope.char_to_line(start + inserted_chars);
        self.long_lines
            .update(&self.rope, first_line, old_last_line, new_last_line);
    }

    /// Replace the whole text and rebuild everything derived from it.
    pub(super) fn swap_rope(&mut self, rope: Rope) {
        self.rope = rope;
        self.long_lines = LongLines::build(&self.rope);
        self.words.restart(&self.rope);
    }

    fn apply_forward(&mut self, edit: &Edit) {
        match edit {
            Edit::Splice(ch) => self.splice(ch.start, ch.removed.len_chars(), &ch.inserted),
            Edit::Swap { after, .. } => self.swap_rope(after.clone()),
        }
    }

    fn apply_inverse(&mut self, edit: &Edit) {
        match edit {
            Edit::Splice(ch) => self.splice(ch.start, ch.inserted.len_chars(), &ch.removed),
            Edit::Swap { before, .. } => self.swap_rope(before.clone()),
        }
    }

    /// Core replace: replaces `range` with `text`, records/merges an undo
    /// transaction according to `group`, and collapses the cursor after
    /// the inserted text.
    pub(super) fn replace_range_grouped(
        &mut self,
        range: (usize, usize),
        text: &str,
        group: GroupKind,
    ) {
        self.replace_range_rope_grouped(range, Rope::from_str(text), group);
    }

    /// Rope-native core replace: avoids copying large removed or inserted
    /// ranges into `String`s. Whole-document deletes/replaces over
    /// `INLINE_INSERT_BYTES` use `Edit::Swap` (`O(1)` structural sharing).
    pub(super) fn replace_range_rope_grouped(
        &mut self,
        range: (usize, usize),
        inserted: Rope,
        group: GroupKind,
    ) {
        // Clamp both ends into the document: a stale range from an IME
        // or marked-text caller whose start lies past the (possibly
        // shrunk) end must collapse to the end, never reach the rope
        // with s > len_chars().
        let len = self.len_chars();
        let s = range.0.min(range.1).min(len);
        let e = range.1.min(len).max(s);
        // No-op replacement: record no undo transaction and keep the redo
        // stack. Callers (insert_text, ime_replace_inner) still clear or
        // re-apply the marked range and cursor after this call.
        if s == e && inserted.len_chars() == 0 {
            return;
        }
        // Any edit invalidates an in-flight composition; the IME path
        // re-marks explicitly right after if it is a composition update.
        self.marked = None;
        let before = (self.anchor, self.head);
        let after_pos = s + inserted.len_chars();
        let version_before = self.version;
        let version_after = self.alloc_version();

        // Fast path: whole-document delete/replace on large buffers uses
        // O(1) structural swap instead of scanning/removing every node.
        if s == 0 && e == len && len > INLINE_INSERT_BYTES {
            let old = self.rope.clone();
            let after_rope = inserted.clone();
            self.swap_rope(inserted);
            self.undo_stack.push(EditTxn {
                edit: Edit::Swap {
                    before: old,
                    after: after_rope,
                },
                sel_before: before,
                sel_after: (after_pos, after_pos),
                group,
                version_before,
                version_after,
            });
            self.version = version_after;
            self.redo_stack.clear();
            self.anchor = after_pos;
            self.head = after_pos;
            self.preferred_x = None;
            self.last_group = None;
            return;
        }

        let change = Change {
            start: s,
            removed: extract_rope_range(&self.rope, s, e),
            inserted,
        };
        self.splice(s, e - s, &change.inserted);
        // Merge into the previous transaction when the edit continues it.
        if self.try_merge(&change, group, after_pos) {
            if let Some(txn) = self.undo_stack.last_mut() {
                txn.version_after = version_after;
            }
        } else {
            self.undo_stack.push(EditTxn {
                edit: Edit::Splice(change),
                sel_before: before,
                sel_after: (after_pos, after_pos),
                group,
                version_before,
                version_after,
            });
        }
        self.version = version_after;
        self.redo_stack.clear();
        self.anchor = after_pos;
        self.head = after_pos;
        self.preferred_x = None;
        self.last_group = Some(group);
    }

    /// Fold `next` into the last transaction when it continues the same
    /// kind of edit. The document itself is already updated.
    fn try_merge(&mut self, next: &Change, group: GroupKind, after_pos: usize) -> bool {
        if self.last_group != Some(group) {
            return false;
        }
        let Some(txn) = self.undo_stack.last_mut() else {
            return false;
        };
        if txn.group != group {
            return false;
        }
        let Edit::Splice(ch) = &mut txn.edit else {
            return false;
        };
        let inserted_end = ch.start + ch.inserted.len_chars();
        let removes = next.removed.len_chars() > 0;
        let inserts = next.inserted.len_chars() > 0;
        match group {
            GroupKind::Typing if inserted_end == next.start && !removes => {
                ch.inserted.append(next.inserted.clone());
            }
            GroupKind::Backspace
                if next.start + next.removed.len_chars() == ch.start && !inserts =>
            {
                ch.start = next.start;
                let mut removed = next.removed.clone();
                removed.append(std::mem::take(&mut ch.removed));
                ch.removed = removed;
            }
            GroupKind::Delete if next.start == inserted_end && !inserts => {
                ch.removed.append(next.removed.clone());
            }
            // The txn's `removed` stays what the range held before
            // composition began; only the inserted text advances.
            GroupKind::Ime if next.start == ch.start => {
                ch.inserted = next.inserted.clone();
            }
            _ => return false,
        }
        txn.sel_after = (after_pos, after_pos);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(txn) = self.undo_stack.pop() else {
            return false;
        };
        self.apply_inverse(&txn.edit);
        self.version = txn.version_before;
        self.anchor = txn.sel_before.0;
        self.head = txn.sel_before.1;
        self.last_group = None;
        self.marked = None;
        self.redo_stack.push(txn);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(txn) = self.redo_stack.pop() else {
            return false;
        };
        self.apply_forward(&txn.edit);
        self.version = txn.version_after;
        self.anchor = txn.sel_after.0;
        self.head = txn.sel_after.1;
        self.last_group = None;
        self.marked = None;
        self.undo_stack.push(txn);
        true
    }
}
