//! Text decoration runs, word-aware wrapping, and per-line shaping/wrap
//! caching for the multiline editor canvas.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    Font, FontStyle, FontWeight, Pixels, ShapedLine, SharedString, TextRun, UnderlineStyle, Window,
    px,
};

use crate::buffer::graphemes;
use crate::buffer::{EditorBuffer, VisualRow};
use crate::theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecoKind {
    Spell,
    SpellStyle,
    Marked,
    Selection,
    FindCurrent,
}

#[derive(Clone, Copy)]
pub(crate) struct Deco {
    pub(super) start_char: usize,
    pub(super) end_char: usize,
    pub(super) kind: DecoKind,
}

#[derive(Clone, PartialEq, Eq)]
struct WrapGeometryKey {
    tab_id: u64,
    rev: u64,
    wrap_width_bits: u32,
    font_family: SharedString,
    font_weight: FontWeight,
    font_style: FontStyle,
    font_size_bits: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WrapKey {
    pub(crate) wrap: bool,
    geo: WrapGeometryKey,
}

impl WrapKey {
    pub(crate) fn new(
        tab_id: u64,
        rev: u64,
        wrap: bool,
        wrap_width: Pixels,
        font: &Font,
        font_size: Pixels,
    ) -> Self {
        Self {
            wrap,
            geo: WrapGeometryKey {
                tab_id,
                rev,
                wrap_width_bits: f32::from(wrap_width).to_bits(),
                font_family: font.family.clone(),
                font_weight: font.weight,
                font_style: font.style,
                font_size_bits: f32::from(font_size).to_bits(),
            },
        }
    }

    fn font_size(&self) -> Pixels {
        px(f32::from_bits(self.geo.font_size_bits))
    }

    fn wrap_width(&self) -> Pixels {
        px(f32::from_bits(self.geo.wrap_width_bits))
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct PaintKey {
    wrap: WrapKey,
    selection: (usize, usize),
    marked: Option<(usize, usize)>,
    find_current: Option<(usize, usize)>,
    spell_rev: u64,
    palette: Palette,
}

impl PaintKey {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        wrap: WrapKey,
        selection: (usize, usize),
        marked: Option<(usize, usize)>,
        find_current: Option<(usize, usize)>,
        spell_rev: u64,
        palette: Palette,
    ) -> Self {
        Self {
            wrap,
            selection,
            marked,
            find_current,
            spell_rev,
            palette,
        }
    }
}

const MAX_CACHED_LINES: usize = 4096;

#[derive(Default)]
struct PaintSurfaceCache {
    paint_key: Option<PaintKey>,
    shaped_lines: HashMap<usize, Arc<Vec<(usize, ShapedLine)>>>,
}

impl PaintSurfaceCache {
    fn sync(&mut self, key: &PaintKey) {
        if self.paint_key.as_ref() != Some(key) {
            self.paint_key = Some(key.clone());
            self.shaped_lines.clear();
        }
    }
}

/// Caches word-wrap break offsets and dual (wrapped + unwrapped) shaped
/// visual rows across scroll frames and word-wrap toggles so neither
/// scrolling nor toggling wrap ON/OFF re-shapes unchanged lines via DirectWrite.
#[derive(Default)]
pub struct EditorCache {
    wrap_geo_key: Option<WrapGeometryKey>,
    wrap_starts: HashMap<usize, Vec<usize>>,
    surface_wrapped: PaintSurfaceCache,
    surface_unwrapped: PaintSurfaceCache,
}

impl EditorCache {
    #[cfg(test)]
    pub(crate) fn measured_lines(&self) -> usize {
        self.wrap_starts.len()
    }

    fn surface_mut(&mut self, wrap: bool) -> &mut PaintSurfaceCache {
        if wrap {
            &mut self.surface_wrapped
        } else {
            &mut self.surface_unwrapped
        }
    }

    pub(crate) fn sync_wrap(&mut self, key: &WrapKey) {
        // Keep `wrap_starts` across wrap ON <-> OFF toggles as long as text,
        // font, and wrap width stay identical so re-enabling wrap is instant.
        if self.wrap_geo_key.as_ref() != Some(&key.geo) {
            self.wrap_geo_key = Some(key.geo.clone());
            self.wrap_starts.clear();
            self.surface_wrapped.paint_key = None;
            self.surface_wrapped.shaped_lines.clear();
            self.surface_unwrapped.paint_key = None;
            self.surface_unwrapped.shaped_lines.clear();
        }
    }

    pub(super) fn sync_paint(&mut self, key: &PaintKey) {
        self.sync_wrap(&key.wrap);
        self.surface_mut(key.wrap.wrap).sync(key);
    }

    pub(crate) fn line_row_count(
        &mut self,
        buffer: &EditorBuffer,
        line_idx: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> usize {
        self.sync_wrap(key);
        if !key.wrap {
            return 1;
        }
        if let Some(starts) = self.wrap_starts.get(&line_idx) {
            return starts.len().max(1);
        }
        let Some((_, line_text, _)) = buffer.display_lines(line_idx, 1).into_iter().next() else {
            return 1;
        };
        let starts =
            compute_wrap_starts(window, &line_text, font, key.font_size(), key.wrap_width());
        let count = starts.len().max(1);
        if self.wrap_starts.len() >= MAX_CACHED_LINES {
            self.wrap_starts.clear();
        }
        self.wrap_starts.insert(line_idx, starts);
        count
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shaped_for_line(
        &mut self,
        window: &mut Window,
        line_idx: usize,
        line_text: &str,
        line_start_char: usize,
        decos: &[Deco],
        font: &Font,
        font_size: Pixels,
        wrap_width: Pixels,
        wrap: bool,
        palette: &Palette,
    ) -> Arc<Vec<(usize, ShapedLine)>> {
        if let Some(cached) = self.surface_mut(wrap).shaped_lines.get(&line_idx) {
            return Arc::clone(cached);
        }
        let runs = build_runs(
            line_text,
            line_start_char,
            decos,
            font.clone(),
            palette.text,
            palette,
        );
        let segments = if wrap {
            let starts =
                self.wrap_starts_for(window, line_idx, line_text, font, font_size, wrap_width);
            shape_from_starts(window, line_text, &runs, font_size, &starts)
        } else {
            let text_system = window.text_system().clone();
            vec![(
                0,
                text_system.shape_line(line_text.to_owned().into(), font_size, &runs, None),
            )]
        };
        let arc = Arc::new(segments);
        let surface = self.surface_mut(wrap);
        if surface.shaped_lines.len() >= MAX_CACHED_LINES {
            surface.shaped_lines.clear();
        }
        surface.shaped_lines.insert(line_idx, Arc::clone(&arc));
        arc
    }

    fn wrap_starts_for(
        &mut self,
        window: &mut Window,
        line_idx: usize,
        line_text: &str,
        font: &Font,
        font_size: Pixels,
        wrap_width: Pixels,
    ) -> Vec<usize> {
        if let Some(cached) = self.wrap_starts.get(&line_idx) {
            return cached.clone();
        }
        let s = compute_wrap_starts(window, line_text, font, font_size, wrap_width);
        if self.wrap_starts.len() >= MAX_CACHED_LINES {
            self.wrap_starts.clear();
        }
        self.wrap_starts.insert(line_idx, s.clone());
        s
    }

    /// Row position holding `char_pos`. Every lookup below stays near the
    /// lines it is asked about: no row is ever counted from the top of
    /// the document, whose length must not affect a keystroke.
    pub(crate) fn row_of_char(
        &mut self,
        buffer: &EditorBuffer,
        char_pos: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> RowPos {
        self.sync_wrap(key);
        let line = buffer.display_line_of_char(char_pos);
        if !key.wrap {
            return RowPos { line, row: 0 };
        }
        let Some((_, text, start)) = buffer.display_lines(line, 1).into_iter().next() else {
            return RowPos { line, row: 0 };
        };
        let starts =
            self.wrap_starts_for(window, line, &text, font, key.font_size(), key.wrap_width());
        let byte = byte_index_of_char(&text, char_pos.saturating_sub(start));
        RowPos {
            line,
            row: starts.partition_point(|s| *s <= byte).saturating_sub(1),
        }
    }

    /// Rows from `from` down to `to`, or `None` once that reaches `limit`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rows_between(
        &mut self,
        buffer: &EditorBuffer,
        from: RowPos,
        to: RowPos,
        limit: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> Option<usize> {
        let mut rows = to.row;
        for line in from.line..to.line {
            rows += self.line_row_count(buffer, line, key, font, window).max(1);
            if rows >= limit + from.row {
                return None;
            }
        }
        let rows = rows.saturating_sub(from.row);
        (rows < limit).then_some(rows)
    }

    /// The position `rows` above `from`, stopping at the document top.
    pub(crate) fn rows_above(
        &mut self,
        buffer: &EditorBuffer,
        from: RowPos,
        mut rows: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> RowPos {
        let mut at = from;
        while rows > at.row {
            if at.line == 0 {
                return RowPos::default();
            }
            rows -= at.row + 1;
            at.line -= 1;
            at.row = self
                .line_row_count(buffer, at.line, key, font, window)
                .max(1)
                - 1;
        }
        at.row -= rows;
        at
    }

    /// Measured visual rows around `origin`: its own display line plus at
    /// least `reach` rows on each side where the document has them.
    pub(crate) fn rows_around(
        &mut self,
        buffer: &EditorBuffer,
        origin: usize,
        reach: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> Vec<VisualRow> {
        let at = self.row_of_char(buffer, origin, key, font, window);
        let own = self.measured_rows(buffer, at.line, key, font, window);
        let mut before = at.row;
        let mut above = Vec::new();
        let mut line = at.line;
        while before < reach && line > 0 {
            line -= 1;
            let rows = self.measured_rows(buffer, line, key, font, window);
            before += rows.len();
            above.push(rows);
        }
        let mut after = own.len() - 1 - at.row.min(own.len() - 1);
        let mut below = Vec::new();
        let mut line = at.line + 1;
        while after < reach && line < buffer.display_line_count() {
            let rows = self.measured_rows(buffer, line, key, font, window);
            after += rows.len();
            below.push(rows);
            line += 1;
        }
        above.reverse();
        above.push(own);
        above.extend(below);
        above.concat()
    }

    /// Visual rows of one display line with their shaped widths; never
    /// empty.
    fn measured_rows(
        &mut self,
        buffer: &EditorBuffer,
        line: usize,
        key: &WrapKey,
        font: &Font,
        window: &mut Window,
    ) -> Vec<VisualRow> {
        self.sync_wrap(key);
        let (start, _) = buffer.display_line_range(line);
        let text = buffer
            .display_lines(line, 1)
            .into_iter()
            .next()
            .map_or_else(String::new, |(_, text, _)| text);
        let font_size = key.font_size();
        let starts = if key.wrap {
            self.wrap_starts_for(window, line, &text, font, font_size, key.wrap_width())
        } else {
            vec![0]
        };
        let text_system = window.text_system().clone();
        let mut at = start;
        starts
            .iter()
            .enumerate()
            .map(|(i, &from)| {
                let segment = &text[from..starts.get(i + 1).copied().unwrap_or(text.len())];
                let run = [plain_run(segment.len(), font)];
                let shaped =
                    text_system.shape_line(segment.to_owned().into(), font_size, &run, None);
                let row_start = at;
                at += segment.chars().count();
                VisualRow {
                    logical_line: line,
                    start: row_start,
                    end: at,
                    width_px: f32::from(shaped.width()),
                }
            })
            .collect()
    }
}

/// A visual row: a display line and the wrapped row inside it. Ordered
/// from the top of the document down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RowPos {
    pub(crate) line: usize,
    pub(crate) row: usize,
}

pub fn byte_index_of_char(text: &str, char_idx: usize) -> usize {
    match text.char_indices().nth(char_idx) {
        Some((byte, _)) => byte,
        None => text.len(),
    }
}

pub(super) fn char_index_of_byte(text: &str, byte_idx: usize) -> usize {
    text[..byte_idx.min(text.len())].chars().count()
}

pub(super) fn build_runs(
    line_text: &str,
    line_start_char: usize,
    decos: &[Deco],
    font: Font,
    color: gpui::Rgba,
    palette: &Palette,
) -> Vec<TextRun> {
    let line_end_char = line_start_char + line_text.chars().count();
    let mut points: Vec<usize> = vec![0, line_text.len()];
    for d in decos {
        if d.end_char <= line_start_char || d.start_char >= line_end_char {
            continue;
        }
        // Decoration ranges come from UTF-16 spell/selection offsets and
        // can fall inside a cluster: widen them to whole clusters so a
        // shaped run never splits one.
        let s = graphemes::snap_byte(
            line_text,
            byte_index_of_char(line_text, d.start_char.saturating_sub(line_start_char)),
            graphemes::Snap::Floor,
        );
        let e = graphemes::snap_byte(
            line_text,
            byte_index_of_char(line_text, d.end_char.saturating_sub(line_start_char)),
            graphemes::Snap::Ceil,
        );
        points.push(s);
        points.push(e);
    }
    points.sort_unstable();
    points.dedup();

    let mut runs = Vec::new();
    for w in points.windows(2) {
        let (bs, be) = (w[0], w[1]);
        if bs >= be {
            continue;
        }
        let cs = line_start_char + char_index_of_byte(line_text, bs);
        let ce = line_start_char + char_index_of_byte(line_text, be);
        let has = |kind: DecoKind| {
            decos
                .iter()
                .any(|d| d.kind == kind && d.start_char < ce && cs < d.end_char)
        };
        let background = if has(DecoKind::Selection) {
            Some(palette.selection.into())
        } else {
            None
        };
        let underline = if has(DecoKind::Spell) {
            Some(UnderlineStyle {
                color: Some(palette.danger.into()),
                thickness: px(1.0),
                wavy: true,
            })
        } else if has(DecoKind::SpellStyle) {
            Some(UnderlineStyle {
                color: Some(palette.accent.into()),
                thickness: px(1.0),
                wavy: true,
            })
        } else if has(DecoKind::Marked) {
            Some(UnderlineStyle {
                color: Some(color.into()),
                thickness: px(1.0),
                wavy: false,
            })
        } else {
            None
        };
        let run_color = if has(DecoKind::FindCurrent) {
            palette.text_on_accent()
        } else {
            color
        };
        runs.push(TextRun {
            len: be - bs,
            font: font.clone(),
            color: run_color.into(),
            background_color: background,
            underline,
            strikethrough: None,
        });
    }
    if runs.is_empty() {
        runs.push(TextRun {
            len: 0,
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

fn slice_runs(runs: &[TextRun], start_byte: usize, end_byte: usize) -> Vec<TextRun> {
    let mut offset = 0usize;
    let mut out = Vec::new();
    for run in runs {
        let run_end = offset + run.len;
        let s = start_byte.max(offset);
        let e = end_byte.min(run_end);
        if s < e {
            out.push(TextRun {
                len: e - s,
                ..run.clone()
            });
        }
        offset = run_end;
        if offset >= end_byte {
            break;
        }
    }
    out
}

/// A run for measuring only; its colour is never painted.
fn plain_run(len: usize, font: &Font) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn compute_wrap_starts(
    window: &mut Window,
    line_text: &str,
    font: &Font,
    font_size: Pixels,
    wrap_width: Pixels,
) -> Vec<usize> {
    if line_text.is_empty() || wrap_width <= px(1.0) {
        return vec![0];
    }
    let text_system = window.text_system().clone();
    let base_run = [plain_run(line_text.len(), font)];
    let mut starts = vec![0usize];
    // Shape once using GPUI's linear word-wrap layout instead of running an
    // O(N^2) per-row DirectWrite binary search + Vec<char> allocation loop.
    if let Ok(wrapped_lines) = text_system.shape_text(
        line_text.to_owned().into(),
        font_size,
        &base_run,
        Some(wrap_width),
        None,
    ) {
        for wrapped in wrapped_lines {
            let runs = wrapped.runs();
            for boundary in wrapped.wrap_boundaries() {
                if let Some(run) = runs.get(boundary.run_ix)
                    && let Some(glyph) = run.glyphs.get(boundary.glyph_ix)
                {
                    push_wrap_start(line_text, &mut starts, glyph.index);
                }
            }
        }
    }
    starts
}

/// Record a shaped wrap boundary only when it is a real cluster start:
/// a break inside a ZWJ emoji or a flag would slice it across rows.
fn push_wrap_start(line_text: &str, starts: &mut Vec<usize>, raw: usize) {
    let idx = graphemes::snap_byte(line_text, raw, graphemes::Snap::Floor);
    if idx > *starts.last().unwrap_or(&0) && idx < line_text.len() {
        starts.push(idx);
    }
}

fn shape_from_starts(
    window: &mut Window,
    line_text: &str,
    runs: &[TextRun],
    font_size: Pixels,
    starts: &[usize],
) -> Vec<(usize, ShapedLine)> {
    let text_system = window.text_system().clone();
    if line_text.is_empty() {
        return vec![(0, text_system.shape_line("".into(), font_size, runs, None))];
    }
    let len = line_text.len();
    let mut segments = Vec::with_capacity(starts.len());
    for (idx, &start) in starts.iter().enumerate() {
        // Starts come from `push_wrap_start`; re-snapping keeps the slice
        // safe even if a caller hands in raw offsets.
        let start = graphemes::snap_byte(line_text, start, graphemes::Snap::Floor);
        let end = starts.get(idx + 1).copied().unwrap_or(len).min(len);
        let end = graphemes::snap_byte(line_text, end, graphemes::Snap::Floor);
        if start >= end {
            continue;
        }
        let seg_runs = slice_runs(runs, start, end);
        let shaped =
            text_system.shape_line(line_text[start..end].into(), font_size, &seg_runs, None);
        segments.push((start, shaped));
    }
    if segments.is_empty() {
        segments.push((0, text_system.shape_line("".into(), font_size, runs, None)));
    }
    segments
}

#[cfg(test)]
mod tests {
    use unicode_segmentation::UnicodeSegmentation;

    use super::*;

    const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";

    #[test]
    fn wrap_boundaries_snap_to_cluster_starts() {
        let line = format!("ab{FAMILY}cd");
        let family_start = 2;
        let family_end = family_start + FAMILY.len();
        let mut starts = vec![0];
        // A raw boundary inside the cluster snaps back to its start.
        push_wrap_start(&line, &mut starts, family_start + 5);
        assert_eq!(starts, vec![0, family_start]);
        // The cluster end and later boundaries are kept once.
        push_wrap_start(&line, &mut starts, family_end);
        push_wrap_start(&line, &mut starts, family_end);
        assert_eq!(starts, vec![0, family_start, family_end]);
        // Never past the end.
        push_wrap_start(&line, &mut starts, line.len());
        assert_eq!(starts.len(), 3);
    }

    #[test]
    fn decoration_runs_never_split_a_cluster() {
        let line = format!("a{FAMILY}b");
        let family_start = 1;
        let decos = [Deco {
            start_char: family_start + 1,
            end_char: family_start + 3,
            kind: DecoKind::Spell,
        }];
        let palette = Palette::for_kind(crate::theme::ThemeKind::Dark);
        let runs = build_runs(
            &line,
            0,
            &decos,
            gpui::Font::default(),
            gpui::black().into(),
            &palette,
        );
        let boundaries: Vec<usize> = line
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(line.len()))
            .collect();
        let mut at = 0usize;
        for run in &runs {
            assert!(boundaries.contains(&at), "run starts at {at}");
            at += run.len;
            assert!(boundaries.contains(&at), "run ends at {at}");
        }
        assert_eq!(at, line.len());
    }

    #[test]
    fn active_find_match_uses_contrasting_accent_ink() {
        let palette = Palette::for_theme(
            crate::theme::ThemeStyle::Lagoon,
            crate::theme::ThemeKind::Oled,
        );
        let decos = [Deco {
            start_char: 6,
            end_char: 9,
            kind: DecoKind::FindCurrent,
        }];
        let runs = build_runs(
            "Vanta 621 workspace",
            0,
            &decos,
            gpui::Font::default(),
            palette.text,
            &palette,
        );
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].color, palette.text.into());
        assert_eq!(runs[1].color, palette.text_on_accent().into());
        assert_ne!(
            runs[1].color,
            palette.text.into(),
            "Lagoon OLED active match ink must invert from near-white text onto neon cyan"
        );
        assert_eq!(runs[2].color, palette.text.into());
    }
}
