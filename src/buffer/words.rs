//! Incremental word count. An edit only changes which characters start a
//! word inside the replaced range and right after it, so typing adjusts
//! the count by that difference instead of rescanning the document.

use ropey::Rope;

use crate::cancel::CancelFlag;

/// Documents up to this size are counted in place; larger ones are
/// counted by a background job (see [`WordCountJob`]).
const INLINE_COUNT_BYTES: usize = 1024 * 1024;

/// Edits touching more characters than this restart the count instead of
/// scanning the edited range on the UI thread.
const MAX_ADJUST_CHARS: usize = 1024 * 1024;

/// NUL is a separator, not a word character: embedded NULs (binary-ish
/// pastes) must not glue words together.
fn is_word(c: char) -> bool {
    !c.is_whitespace() && c != '\0'
}

/// Characters in `from..=to` that start a word.
fn word_starts(rope: &Rope, from: usize, to: usize) -> usize {
    let mut in_word = from
        .checked_sub(1)
        .and_then(|before| rope.get_char(before))
        .is_some_and(is_word);
    let mut starts = 0;
    for c in rope.chars_at(from).take(to + 1 - from) {
        let word = is_word(c);
        starts += usize::from(word && !in_word);
        in_word = word;
    }
    starts
}

/// `None` when cancelled.
fn count_all(rope: &Rope, cancel: &CancelFlag) -> Option<usize> {
    let mut count = 0usize;
    let mut in_word = false;
    for chunk in rope.chunks() {
        if cancel.is_cancelled() {
            return None;
        }
        for c in chunk.chars() {
            let word = is_word(c);
            count += usize::from(word && !in_word);
            in_word = word;
        }
    }
    Some(count)
}

/// Full count of a document snapshot, to be run off the UI thread.
pub struct WordCountJob {
    rope: Rope,
    epoch: u64,
    delta_at_start: isize,
}

pub struct WordCountResult {
    epoch: u64,
    /// The count with every tracked edit up to the snapshot taken out.
    base: isize,
}

impl WordCountJob {
    pub fn run(self, cancel: &CancelFlag) -> Option<WordCountResult> {
        let counted = count_all(&self.rope, cancel)?;
        Some(WordCountResult {
            epoch: self.epoch,
            base: counted as isize - self.delta_at_start,
        })
    }
}

#[derive(Default)]
pub(super) struct WordTally {
    /// `None` until the background count for this epoch lands.
    base: Option<isize>,
    delta: isize,
    /// Bumped whenever the count restarts, so a late result is ignored.
    epoch: u64,
}

impl WordTally {
    pub(super) fn count(&self) -> Option<usize> {
        self.base
            .map(|base| usize::try_from(base + self.delta).unwrap_or(0))
    }

    pub(super) fn restart(&mut self, rope: &Rope) {
        self.epoch += 1;
        self.delta = 0;
        self.base = if rope.len_bytes() <= INLINE_COUNT_BYTES {
            count_all(rope, &CancelFlag::default()).map(|n| n as isize)
        } else {
            None
        };
    }

    pub(super) fn job(&self, rope: &Rope) -> Option<WordCountJob> {
        self.base.is_none().then(|| WordCountJob {
            rope: rope.clone(),
            epoch: self.epoch,
            delta_at_start: self.delta,
        })
    }

    pub(super) fn finish(&mut self, result: WordCountResult) {
        if result.epoch == self.epoch {
            self.base = Some(result.base);
        }
    }

    /// Word starts the edit is about to replace, or `None` when the edit
    /// is large enough to restart the count.
    pub(super) fn before_edit(
        rope: &Rope,
        start: usize,
        removed: usize,
        inserted: usize,
    ) -> Option<usize> {
        (removed.max(inserted) <= MAX_ADJUST_CHARS)
            .then(|| word_starts(rope, start, start + removed))
    }

    pub(super) fn after_edit(
        &mut self,
        rope: &Rope,
        start: usize,
        inserted: usize,
        before: Option<usize>,
    ) {
        match before {
            Some(before) => {
                let after = word_starts(rope, start, start + inserted);
                self.delta += after as isize - before as isize;
            }
            None => self.restart(rope),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::EditorBuffer;
    use super::*;

    fn recount(b: &EditorBuffer) -> Option<usize> {
        count_all(&b.snapshot(), &CancelFlag::default())
    }

    #[test]
    fn edits_keep_the_count_exact() {
        let mut b = EditorBuffer::new("one two\nthree  four");
        // Deterministic mix of joins, splits, deletes and pastes.
        let mut seed = 7usize;
        for step in 0..400 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) >> 3;
            let len = b.len_chars();
            let from = seed % (len + 1);
            let to = (from + seed / 7 % 6).min(len);
            b.set_selection(from, to);
            match step % 6 {
                0 => b.insert_text(" "),
                1 => b.insert_text("x"),
                2 => b.insert_text("ab cd\0ef\n"),
                3 => {
                    b.backspace();
                }
                4 => {
                    b.undo();
                }
                _ => {
                    b.redo();
                }
            }
            assert_eq!(b.word_count(), recount(&b), "step {step}: {:?}", b.text());
        }
    }

    #[test]
    fn background_count_absorbs_edits_made_while_it_ran() {
        let mut b = EditorBuffer::new(&"alpha beta\n".repeat(120_000));
        assert_eq!(b.word_count(), None, "large documents count off-thread");
        b.insert_text("before ");
        let job = b.word_count_job().expect("job");
        b.insert_text("during ");
        let result = job.run(&CancelFlag::default()).expect("not cancelled");
        b.finish_word_count(result);
        assert_eq!(b.word_count(), Some(240_002));
        assert!(b.word_count_job().is_none());
    }

    #[test]
    fn late_result_for_replaced_text_is_ignored_and_cancel_stops_it() {
        let mut b = EditorBuffer::new(&"alpha beta\n".repeat(120_000));
        let job = b.word_count_job().expect("job");
        b.set_text("just three words");
        let result = job.run(&CancelFlag::default()).expect("result");
        b.finish_word_count(result);
        assert_eq!(b.word_count(), Some(3));

        let b = EditorBuffer::new(&"alpha beta\n".repeat(120_000));
        let owner = crate::cancel::CancelOnDrop::default();
        let flag = owner.flag();
        drop(owner);
        assert!(b.word_count_job().expect("job").run(&flag).is_none());
    }
}
