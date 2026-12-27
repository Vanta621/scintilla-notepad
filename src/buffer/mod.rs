//! Real text buffer: ropey-backed storage, selection/cursor physics,
//! soft-wrap line mapping, grouped undo/redo, live tab preview.
//!
//! Positions are char indices into the rope (not bytes). In-memory text
//! is normalised to `\n` line endings; EOL conversion lives in `file_io`.
//! All logic here is headless — no GPUI types — so it can be unit-tested
//! without a window.

pub mod display_lines;
mod editing;
pub mod graphemes;
mod movement;
mod undo;
mod words;
mod wrap;

#[cfg(test)]
mod tests_editing;
#[cfg(test)]
mod tests_movement;
#[cfg(test)]
mod tests_untitled;

use ropey::Rope;

use display_lines::LongLines;
pub(crate) use editing::to_lf;
use undo::{EditTxn, GroupKind};
use words::WordTally;
pub use words::{WordCountJob, WordCountResult};
pub use wrap::{
    VisualRow, live_preview, row_index_containing, scroll_line_for_caret, visual_rows,
    wrap_logical_line,
};

/// Maximum characters kept for an untitled tab's display title.
/// Wide enough for tab labels and title bars before visual ellipsis.
pub const UNTITLED_DISPLAY_TITLE_MAX_CHARS: usize = 80;

/// Hard bound on characters inspected for a display title so a huge
/// single-line paste is scanned in O(1), including skipped controls and
/// leading whitespace before the collected title.
const UNTITLED_DISPLAY_TITLE_SCAN_CAP: usize = 256;

/// Maximum characters kept when deriving a Save As filename stem.
pub const UNTITLED_SAVE_FILENAME_MAX_CHARS: usize = 32;

/// Upper bound on leading spaces skipped before giving up on a filename.
const UNTITLED_SAVE_FILENAME_LEADING_SPACES: usize = 64;

/// Hard bound on characters inspected for a Save As filename stem.
const UNTITLED_SAVE_FILENAME_SCAN_CAP: usize =
    UNTITLED_SAVE_FILENAME_LEADING_SPACES + UNTITLED_SAVE_FILENAME_MAX_CHARS;

/// Derive an untitled tab's display title from line 0 of `rope`.
///
/// Mirrors Windows 11 Notepad: stops only at line breaks or NUL, allows
/// every printable character (including punctuation that is illegal in
/// Windows filenames), converts tabs to spaces, and ignores other ASCII
/// control characters. The scan is hard-capped so even a multi-megabyte
/// single line is O(1). Leading/trailing whitespace is trimmed; returns
/// `None` when nothing remains so callers show "Untitled".
pub fn derive_untitled_display_title(rope: &Rope) -> Option<String> {
    let mut title = String::with_capacity(UNTITLED_DISPLAY_TITLE_MAX_CHARS);
    let mut len = 0usize;
    let mut started = false;

    for ch in rope.chars().take(UNTITLED_DISPLAY_TITLE_SCAN_CAP) {
        if is_line_break_or_nul(ch) {
            break;
        }
        let ch = if ch == '\t' {
            ' '
        } else if ch.is_ascii_control() {
            continue;
        } else {
            ch
        };
        if !started {
            if ch.is_whitespace() {
                continue;
            }
            started = true;
        }
        title.push(ch);
        len += 1;
        if len >= UNTITLED_DISPLAY_TITLE_MAX_CHARS {
            break;
        }
    }

    let trimmed = title.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_line_break_or_nul(ch: char) -> bool {
    matches!(
        ch,
        '\u{0000}' | '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Derive a filename-safe title from line 0 of `rope` for the Save As
/// dialog pre-fill only.
///
/// Leading spaces are skipped, then characters are collected up to
/// `UNTITLED_SAVE_FILENAME_MAX_CHARS`, halting at the first Windows-invalid
/// character (never stripping it and continuing). Trailing spaces and dots
/// are trimmed and reserved DOS device names rejected. Returns `None` when
/// no safe filename stem exists so callers keep their default.
pub fn derive_untitled_save_filename(rope: &Rope) -> Option<String> {
    let mut skipped_spaces = 0usize;
    let mut leading = true;
    let mut title = String::with_capacity(UNTITLED_SAVE_FILENAME_MAX_CHARS);
    let mut len = 0usize;

    for ch in rope.chars().take(UNTITLED_SAVE_FILENAME_SCAN_CAP) {
        if leading {
            if ch == ' ' {
                if skipped_spaces >= UNTITLED_SAVE_FILENAME_LEADING_SPACES {
                    return None;
                }
                skipped_spaces += 1;
                continue;
            }
            leading = false;
        }
        if is_invalid_filename_char(ch) {
            break;
        }
        title.push(ch);
        len += 1;
        if len >= UNTITLED_SAVE_FILENAME_MAX_CHARS {
            break;
        }
    }

    let trimmed = title.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || is_reserved_device_name(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_invalid_filename_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{00}'
            ..='\u{1F}'
                | '\u{7F}'
                | '<'
                | '>'
                | ':'
                | '"'
                | '/'
                | '\\'
                | '|'
                | '?'
                | '*'
                | '\u{0085}'
                | '\u{2028}'
                | '\u{2029}'
    )
}

fn is_reserved_device_name(stem: &str) -> bool {
    // Reserved names apply to the stem before the first dot, so "nul.txt"
    // is still reserved. Windows device names are ASCII.
    let stem = stem.split('.').next().unwrap_or(stem);
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper.as_str(),
            "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

pub struct EditorBuffer {
    /// Change it only through `splice` or `swap_rope`, which keep the two
    /// fields below in step.
    rope: Rope,
    long_lines: LongLines,
    words: WordTally,
    pub(super) anchor: usize,
    pub(super) head: usize,
    pub(super) preferred_x: Option<f32>,
    undo_stack: Vec<EditTxn>,
    redo_stack: Vec<EditTxn>,
    last_group: Option<GroupKind>,
    version: u64,
    next_version: u64,
    pub(super) marked: Option<(usize, usize)>,
    pub(super) overwrite: bool,
}

impl EditorBuffer {
    pub fn new(text: &str) -> Self {
        Self::from_rope(Rope::from_str(text))
    }

    pub fn from_rope(rope: Rope) -> Self {
        let mut words = WordTally::default();
        words.restart(&rope);
        Self {
            long_lines: LongLines::build(&rope),
            words,
            rope,
            anchor: 0,
            head: 0,
            preferred_x: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_group: None,
            version: 0,
            next_version: 1,
            marked: None,
            overwrite: false,
        }
    }

    /// Identity of the current content version: every successful
    /// mutation (edit, undo, redo, reload) moves to a distinct id,
    /// and undo/redo walk back/forward through the ids recorded on
    /// their transactions. Dirty tracking compares this against the
    /// saved version id in O(1) instead of comparing full text.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub(super) fn alloc_version(&mut self) -> u64 {
        let v = self.next_version;
        self.next_version += 1;
        v
    }

    /// Toggle insert/overwrite typing mode (Insert key). Returns the
    /// new mode. Overwrite replaces the grapheme at the caret for
    /// ordinary typed commits; paste and IME compositions insert.
    pub fn toggle_overwrite(&mut self) -> bool {
        self.overwrite = !self.overwrite;
        self.last_group = None;
        self.overwrite
    }

    pub fn overwrite_mode(&self) -> bool {
        self.overwrite
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// The current text as a cheap shared copy: later edits to the buffer
    /// do not affect it, so background work reads this.
    pub fn snapshot(&self) -> Rope {
        self.rope.clone()
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn is_empty(&self) -> bool {
        self.len_chars() == 0
    }

    pub fn slice_chars(&self, range: (usize, usize)) -> String {
        let (s, e) = (range.0.min(self.len_chars()), range.1.min(self.len_chars()));
        if s >= e {
            return String::new();
        }
        String::from(self.rope.slice(s..e))
    }

    pub fn char_at(&self, pos: usize) -> Option<char> {
        self.rope.get_char(pos)
    }

    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// Logical lines from `from_line` (0-based), up to `max_lines`:
    /// `(line_index, text_without_newline, start_char)`.
    pub fn logical_lines(&self, from_line: usize, max_lines: usize) -> Vec<(usize, String, usize)> {
        let total = self.rope.len_lines();
        let end_line = (from_line + max_lines).min(total);
        let mut out = Vec::with_capacity(end_line.saturating_sub(from_line));
        for idx in from_line..end_line {
            let start = self.rope.line_to_char(idx);
            let raw_end = if idx + 1 < total {
                self.rope.line_to_char(idx + 1)
            } else {
                self.len_chars()
            };
            let mut text = self.slice_chars((start, raw_end));
            if text.ends_with('\n') {
                text.pop();
            }
            out.push((idx, text, start));
        }
        out
    }

    /// Words in the document; `None` while a large one is being counted.
    pub fn word_count(&self) -> Option<usize> {
        self.words.count()
    }

    /// The count to run in the background, when one is needed.
    pub fn word_count_job(&self) -> Option<WordCountJob> {
        self.words.job(&self.rope)
    }

    pub fn finish_word_count(&mut self, result: WordCountResult) {
        self.words.finish(result);
    }

    /// Windows Notepad-style untitled display title derived from the first
    /// line with a bounded scan and no materialisation of the whole line.
    pub fn untitled_display_title(&self) -> Option<String> {
        derive_untitled_display_title(&self.rope)
    }

    /// Filename-safe untitled stem for the Save As dialog, derived from the
    /// first line with a bounded scan.
    pub fn untitled_save_filename(&self) -> Option<String> {
        derive_untitled_save_filename(&self.rope)
    }

    /// Live preview from the start of the document (bounded scan).
    pub fn live_tab_preview(&self, max_chars: usize) -> String {
        let head: String = self.rope.chars().take(4096).collect();
        live_preview(&head, max_chars)
    }
}

impl Default for EditorBuffer {
    fn default() -> Self {
        Self::new("")
    }
}
