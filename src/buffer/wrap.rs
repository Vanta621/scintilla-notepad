//! Soft-wrap line mapping, visual row queries, and live tab preview helpers.

/// One visual row of a logical line: char range `[start, end)` within the
/// document (the logical line's trailing `\n` is never included).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualRow {
    pub logical_line: usize,
    pub start: usize,
    pub end: usize,
    /// Shaped width of this row in pixels (0.0 when unknown/headless;
    /// vertical movement then falls back to char columns).
    pub width_px: f32,
}

/// Word-aware soft wrap of a single logical line (no trailing newline)
/// into visual rows, by column width. Chars count as 1 column each
/// (tab counts as 1) — this is the headless approximation; the GPUI
/// layer derives rows from real shaped text and feeds them back in.
pub fn wrap_logical_line(line: &str, width_cols: usize) -> Vec<(usize, usize)> {
    let width = width_cols.max(1);
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return vec![(0, 0)];
    }
    let mut rows = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let remaining = chars.len() - start;
        if remaining <= width {
            rows.push((start, chars.len()));
            break;
        }
        let hard_end = start + width;
        // Prefer breaking at the last whitespace within the segment.
        let mut break_at = hard_end;
        let mut i = hard_end;
        while i > start + 1 {
            if chars[i - 1].is_whitespace() {
                break_at = i;
                break;
            }
            i -= 1;
        }
        rows.push((start, break_at));
        start = break_at;
        // Next row starts after leading whitespace of the break.
        while start < chars.len() && chars[start] == ' ' && break_at != hard_end {
            start += 1;
        }
        if start == break_at {
            start = hard_end;
        }
    }
    rows
}

/// Build visual rows for a whole document at a column width. When
/// `wrap` is false, each logical line is exactly one row.
pub fn visual_rows(text: &str, width_cols: usize, wrap: bool) -> Vec<VisualRow> {
    let mut rows = Vec::new();
    let mut line_start_char = 0usize;
    for (line_idx, line) in text.split('\n').enumerate() {
        let line_chars = line.chars().count();
        if wrap {
            for (s, e) in wrap_logical_line(line, width_cols) {
                rows.push(VisualRow {
                    logical_line: line_idx,
                    start: line_start_char + s,
                    end: line_start_char + e,
                    width_px: 0.0,
                });
            }
        } else {
            rows.push(VisualRow {
                logical_line: line_idx,
                start: line_start_char,
                end: line_start_char + line_chars,
                width_px: 0.0,
            });
        }
        line_start_char += line_chars + 1; // + '\n'
    }
    if rows.is_empty() {
        rows.push(VisualRow {
            logical_line: 0,
            start: 0,
            end: 0,
            width_px: 0.0,
        });
    }
    rows
}

/// Index of the visual row containing `pos`. A position that is both
/// one row's end and the next row's start belongs to the next row
/// (wrap boundary); a row end whose next row starts later (logical
/// line end, incl. the newline position) belongs to that row;
/// end-of-document belongs to the last row.
pub fn row_index_containing(rows: &[VisualRow], pos: usize) -> usize {
    rows.iter()
        .enumerate()
        .position(|(i, r)| {
            (r.start <= pos && pos < r.end)
                || (r.start == r.end && pos == r.start)
                || (pos == r.end && rows.get(i + 1).is_none_or(|next| next.start != pos))
        })
        .unwrap_or_else(|| rows.len().saturating_sub(1))
}

/// Pixel x of `pos` within its row (row-local). Falls back to char
/// offsets when the row width is unknown (headless rows).
pub(super) fn row_x_for_char(row: &VisualRow, pos: usize) -> f32 {
    let off = pos.saturating_sub(row.start) as f32;
    if row.width_px > 0.0 {
        let len = (row.end - row.start).max(1) as f32;
        row.width_px * (off / len)
    } else {
        off
    }
}

/// Char index in `row` nearest pixel x `x` (row-local). Inverse of
/// `row_x_for_char`; clamped to the row.
pub(super) fn char_for_row_x(row: &VisualRow, x: f32) -> usize {
    let len = (row.end - row.start) as i64;
    if len <= 0 {
        return row.start;
    }
    let off = if row.width_px > 0.0 {
        (x / row.width_px * len as f32).round()
    } else {
        x.round()
    } as i64;
    row.start + off.clamp(0, len) as usize
}

/// Collapse whitespace runs into single spaces and truncate to
/// `max_chars` characters with an ellipsis. Used for live tab previews.
pub fn live_preview(text: &str, max_chars: usize) -> String {
    let collapsed: Vec<&str> = text.split_whitespace().collect();
    let joined = collapsed.join(" ");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let mut out: String = joined.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// New first-visible logical line so the caret's visual row stays within
/// `capacity` rows. `rows` are laid out starting at `scroll_line`
/// (absolute char ranges, absolute logical line numbers). Never scrolls
/// past the caret's own line.
pub fn scroll_line_for_caret(
    rows: &[VisualRow],
    caret: usize,
    capacity: usize,
    scroll_line: usize,
) -> usize {
    if rows.is_empty() || capacity == 0 {
        return scroll_line;
    }
    let caret_row = row_index_containing(rows, caret);
    let caret_line = rows[caret_row].logical_line;
    if caret_line < scroll_line {
        return caret_line;
    }
    if caret_row < capacity {
        return scroll_line;
    }
    let overflow = caret_row + 1 - capacity;
    rows[overflow].logical_line.min(caret_line).max(scroll_line)
}
