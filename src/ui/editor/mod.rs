//! The multiline editor element: shaped-line painting (wrap + horizontal
//! scroll + sub-row vertical pixel scroll), selection/find/spell
//! decorations, caret, and smooth scrollbars.

mod ime;
pub(crate) mod shaping;

use std::time::Duration;

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    LayoutId, PaintQuad, Pixels, Point, ShapedLine, Style, Window, fill, point, px, relative,
};

use crate::buffer::graphemes;
use crate::theme::Palette;

use super::root_view::RootView;
use shaping::{Deco, DecoKind, PaintKey, WrapKey, char_index_of_byte};
pub use shaping::{EditorCache, byte_index_of_char};

/// Single source of truth for the editor's line-height multiplier.
pub const LINE_HEIGHT_FACTOR: f32 = 1.45;

/// Windows system caret blink half-period (`None` when OS blink is disabled via
/// `INFINITE` / `u32::MAX`).
pub(crate) fn system_caret_blink_period() -> Option<Duration> {
    #[cfg(windows)]
    {
        // SAFETY: `GetCaretBlinkTime` takes no arguments and has no preconditions.
        let ms = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCaretBlinkTime() };
        if ms == 0 || ms == u32::MAX {
            None
        } else {
            Some(Duration::from_millis(u64::from(ms.clamp(200, 2000))))
        }
    }
    #[cfg(not(windows))]
    {
        Some(Duration::from_millis(530))
    }
}

/// Whether the caret is painted `elapsed` after its last activity reset.
/// Visible for `[0, period)`, hidden for `[period, 2*period)`, repeating;
/// always visible when `period` is `None`.
pub(crate) fn caret_blink_visible(elapsed: Duration, period: Option<Duration>) -> bool {
    let Some(period) = period else {
        return true;
    };
    let p = period.as_millis();
    if p == 0 {
        return true;
    }
    (elapsed.as_millis() / p).is_multiple_of(2)
}

const TEXT_TOP_PAD: f32 = 10.0;
const TEXT_LEFT_PAD: f32 = 16.0;
const TEXT_RIGHT_PAD: f32 = 16.0;
const TEXT_BOTTOM_PAD: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

/// Interactive scrollbar track and thumb geometry, shared between
/// painting and pointer hit-testing/dragging.
#[derive(Clone, Copy, Debug)]
pub struct ScrollbarGeometry {
    pub thumb_bounds: Bounds<Pixels>,
    pub hit_bounds: Bounds<Pixels>,
    pub track_start: f32,
    pub thumb_len: f32,
    pub travel_px: f32,
    /// `f64`: millions of lines in pixels exceed what `f32` holds.
    pub total_px: f64,
    pub viewport_px: f32,
    pub exact_total_rows: Option<usize>,
    pub total_lines: usize,
}

/// Pixels above and below the vertical thumb that still grab it: it can be
/// only 24 px tall, and a near miss would page instead.
const THUMB_GRAB_PADDING: f32 = 6.0;

impl ScrollbarGeometry {
    fn along(axis: ScrollbarAxis, pos: Point<Pixels>) -> f32 {
        match axis {
            ScrollbarAxis::Vertical => f32::from(pos.y),
            ScrollbarAxis::Horizontal => f32::from(pos.x),
        }
    }

    /// The thumb's start and end along its axis.
    fn thumb_span(&self, axis: ScrollbarAxis) -> (f32, f32) {
        let bounds = self.thumb_bounds;
        match axis {
            ScrollbarAxis::Vertical => (f32::from(bounds.top()), f32::from(bounds.bottom())),
            ScrollbarAxis::Horizontal => (f32::from(bounds.left()), f32::from(bounds.right())),
        }
    }

    /// Whether a press at `pos` takes hold of the thumb. Painting uses this
    /// too, so the highlighted thumb is the one a click would grab.
    pub fn grabs(&self, axis: ScrollbarAxis, pos: Point<Pixels>) -> bool {
        if !self.hit_bounds.contains(&pos) {
            return false;
        }
        let (mut start, mut end) = self.thumb_span(axis);
        if axis == ScrollbarAxis::Vertical {
            let track_end = self.track_start + self.travel_px + self.thumb_len;
            start = (start - THUMB_GRAB_PADDING).max(self.track_start);
            end = (end + THUMB_GRAB_PADDING).min(track_end);
        }
        (start..=end).contains(&Self::along(axis, pos))
    }

    pub fn is_before_thumb(&self, axis: ScrollbarAxis, pos: Point<Pixels>) -> bool {
        Self::along(axis, pos) < self.thumb_span(axis).0
    }

    /// Whether paging this way has yet to bring the thumb to `pos`.
    pub fn is_short_of(&self, axis: ScrollbarAxis, pos: Point<Pixels>, forward: bool) -> bool {
        let (start, end) = self.thumb_span(axis);
        if forward {
            Self::along(axis, pos) > end
        } else {
            Self::along(axis, pos) < start
        }
    }

    /// Returns `Some((hit_thumb, grab_offset_px))` if `pos` lands inside
    /// `hit_bounds`. The offset is from the thumb's start, negative in the
    /// padding before it, so grabbing never moves the thumb. When `hit_thumb`
    /// is `false` (track click) it is half the thumb length.
    pub fn hit_test(&self, axis: ScrollbarAxis, pos: Point<Pixels>) -> Option<(bool, f32)> {
        if !self.hit_bounds.contains(&pos) {
            return None;
        }
        if self.grabs(axis, pos) {
            Some((true, Self::along(axis, pos) - self.thumb_span(axis).0))
        } else {
            Some((false, self.thumb_len * 0.5))
        }
    }

    pub fn ratio_for_drag(
        &self,
        axis: ScrollbarAxis,
        pos: Point<Pixels>,
        grab_offset_px: f32,
    ) -> f32 {
        if self.travel_px <= 0.0 {
            return 0.0;
        }
        let coord = Self::along(axis, pos);
        // Clamp drag endpoints inside `[track_start, track_end]` so a drag
        // started in the thumb's outer grab padding still reaches exact 0.0
        // at `track_start` and exact 1.0 at `track_end` smoothly, without
        // requiring the pointer to overshoot past the track edge. For grabs
        // on the painted thumb (`0 <= grab_offset_px <= thumb_len`), this
        // reduces identically to `(coord - grab_offset_px - track_start) / travel_px`.
        let lo = self.track_start + grab_offset_px.max(0.0);
        let hi = self.track_start + self.travel_px + grab_offset_px.min(self.thumb_len);
        let span = hi - lo;
        if span <= 0.0 {
            return if coord <= lo { 0.0 } else { 1.0 };
        }
        ((coord - lo) / span).clamp(0.0, 1.0)
    }
}

#[derive(Clone)]
pub struct PaintedRow {
    /// Index of the row's display line (see `buffer::display_lines`).
    pub display_line: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub shaped: ShapedLine,
    /// Top offset relative to the editor element's bounds top (may be
    /// negative on the first row when `scroll_y_px > 0`).
    pub top: Pixels,
}

pub struct EditorLayout {
    pub tab_id: u64,
    pub rev: u64,
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
    pub rows: Vec<PaintedRow>,
    pub scroll_x: Pixels,
    /// Effective skip (after clamping) this layout was painted with.
    pub scroll_row_skip: usize,
    /// Sub-row vertical pixel offset in `[0, line_height)`.
    pub scroll_y_px: Pixels,
    /// Total wrapped segments of the first painted logical line.
    pub first_line_segments: usize,
    pub wrap: bool,
    pub v_scrollbar: Option<ScrollbarGeometry>,
    pub h_scrollbar: Option<ScrollbarGeometry>,
}

impl EditorLayout {
    pub fn row_containing(&self, pos: usize) -> Option<&PaintedRow> {
        self.rows.iter().enumerate().find_map(|(i, r)| {
            let owned = (r.start_char <= pos && pos < r.end_char)
                || (r.start_char == r.end_char && pos == r.start_char)
                || (pos == r.end_char
                    && self
                        .rows
                        .get(i + 1)
                        .is_none_or(|next| next.start_char != pos));
            owned.then_some(r)
        })
    }

    /// Document char index for a window point, via the painted rows.
    pub fn char_at_point(&self, pos: Point<Pixels>) -> Option<usize> {
        if self.rows.is_empty() {
            return Some(0);
        }
        let local_y = pos.y - self.bounds.top();
        let row = self
            .rows
            .iter()
            .find(|r| local_y >= r.top && local_y < r.top + self.line_height)
            .or_else(|| {
                if local_y < px(0.0) {
                    self.rows.first()
                } else {
                    self.rows.last()
                }
            })?;
        let xoff = if self.wrap { px(0.0) } else { -self.scroll_x };
        let local_x = (pos.x - self.bounds.left() - xoff).max(px(0.0));
        let byte = row.shaped.closest_index_for_x(local_x);
        let byte = byte.min(row.shaped.text.len());
        // A glyph index can sit inside a multi-codepoint cluster; the
        // caret must land on one of its edges.
        let byte = graphemes::snap_byte(&row.shaped.text, byte, graphemes::Snap::Nearest);
        let extra_chars = row.shaped.text[..byte].chars().count();
        Some((row.start_char + extra_chars).min(row.end_char))
    }

    /// Like [`Self::char_at_point`], but only for a point that actually
    /// lands on painted text: inside a row's vertical band and inside its
    /// shaped horizontal width. Clicks past the end of a line or in blank
    /// space below the last row return `None` instead of clamping onto a
    /// neighbouring glyph.
    pub fn strict_char_at_point(&self, pos: Point<Pixels>) -> Option<usize> {
        let local_y = pos.y - self.bounds.top();
        let row = self
            .rows
            .iter()
            .find(|r| local_y >= r.top && local_y < r.top + self.line_height)?;
        let xoff = if self.wrap { px(0.0) } else { -self.scroll_x };
        let local_x = pos.x - self.bounds.left() - xoff;
        if local_x < px(0.0) {
            return Some(row.start_char);
        }
        if local_x > row.shaped.width() {
            return None;
        }
        let byte = row.shaped.closest_index_for_x(local_x);
        let byte = byte.min(row.shaped.text.len());
        let byte = graphemes::snap_byte(&row.shaped.text, byte, graphemes::Snap::Nearest);
        let extra_chars = row.shaped.text[..byte].chars().count();
        Some((row.start_char + extra_chars).min(row.end_char))
    }

    /// `(x relative to bounds left, y relative to bounds top)` for a
    /// document char position — for caret painting and IME bounds.
    pub fn point_for_char(&self, pos: usize) -> Option<(Pixels, Pixels)> {
        let row = self.row_containing(pos)?;
        let seg_char = pos
            .saturating_sub(row.start_char)
            .min(row.end_char - row.start_char);
        let byte = byte_index_of_char(&row.shaped.text, seg_char);
        // Paint the caret at the start of the cluster when a position
        // falls inside one.
        let byte = graphemes::snap_byte(&row.shaped.text, byte, graphemes::Snap::Floor);
        let xoff = if self.wrap { px(0.0) } else { -self.scroll_x };
        Some((xoff + row.shaped.x_for_index(byte), row.top))
    }

    /// Hit-test scrollbars in priority order (vertical owns the bottom-right corner).
    pub fn hit_scrollbar(
        &self,
        pos: Point<Pixels>,
    ) -> Option<(ScrollbarAxis, ScrollbarGeometry, bool, f32)> {
        if let Some(v) = self.v_scrollbar
            && let Some((on_thumb, grab)) = v.hit_test(ScrollbarAxis::Vertical, pos)
        {
            return Some((ScrollbarAxis::Vertical, v, on_thumb, grab));
        }
        if let Some(h) = self.h_scrollbar
            && let Some((on_thumb, grab)) = h.hit_test(ScrollbarAxis::Horizontal, pos)
        {
            return Some((ScrollbarAxis::Horizontal, h, on_thumb, grab));
        }
        None
    }
}

pub struct EditorElement {
    pub view: Entity<RootView>,
}

pub struct Prepaint {
    rows: Vec<PaintedRow>,
    gutter_width: Pixels,
    gutter_divider: Option<PaintQuad>,
    gutter_lines: Vec<(Pixels, ShapedLine)>,
    current_line_quads: Vec<PaintQuad>,
    selection_quads: Vec<PaintQuad>,
    find_quads: Vec<Vec<PaintQuad>>,
    caret: Option<PaintQuad>,
    scrollbar_quad: Option<PaintQuad>,
    h_scrollbar_quad: Option<PaintQuad>,
    v_scrollbar: Option<ScrollbarGeometry>,
    h_scrollbar: Option<ScrollbarGeometry>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
    scroll_x: Pixels,
    wrap: bool,
    tab_id: u64,
    rev: u64,
    clamped_skip: usize,
    clamped_y_px: Pixels,
    start_line: usize,
    first_line_segments: usize,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let view = self.view.read(cx);
        let palette = view.palette;
        let font_size = px(view.font_size_px());
        let line_height_f = (view.font_size_px() * LINE_HEIGHT_FACTOR).max(1.0);
        let line_height = px(line_height_f);
        let text_top_pad = px(TEXT_TOP_PAD);
        let text_left_pad = px(TEXT_LEFT_PAD);
        let text_right_pad = px(TEXT_RIGHT_PAD);
        let text_bottom_pad = px(TEXT_BOTTOM_PAD);
        let drag_axis = view.scrollbar_drag.map(|d| d.axis);
        let hover_axis = view.scrollbar_hover;
        let wrap = view.word_wrap();
        let show_line_numbers = view.line_numbers();
        let highlight_current_line = view.highlight_current_line();
        let focused = view.focus_handle.is_focused(window) && window.is_window_active();
        let caret_anchor = view.caret_anchor_now(window);
        let show_caret = focused && (caret_anchor != view.caret_blink_anchor || view.caret_visible);
        let Some(tab) = view.active_tab() else {
            return Prepaint {
                rows: Vec::new(),
                gutter_width: px(0.0),
                gutter_divider: None,
                gutter_lines: Vec::new(),
                current_line_quads: Vec::new(),
                selection_quads: Vec::new(),
                find_quads: Vec::new(),
                caret: None,
                scrollbar_quad: None,
                h_scrollbar_quad: None,
                v_scrollbar: None,
                h_scrollbar: None,
                line_height,
                bounds,
                scroll_x: px(0.0),
                wrap,
                tab_id: 0,
                rev: 0,
                clamped_skip: 0,
                clamped_y_px: px(0.0),
                start_line: 0,
                first_line_segments: 0,
            };
        };
        let tab_id = tab.id;
        let rev = tab.rev;
        let scroll_x = if wrap { px(0.0) } else { px(tab.scroll_x) };
        let font = view.editor_font();
        let gutter_width = if show_line_numbers {
            let digits = tab.buffer.line_count().max(1).to_string().len().max(3);
            let sample = "0".repeat(digits);
            let run = gpui::TextRun {
                len: sample.len(),
                font: font.clone(),
                color: palette.text_dim.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(sample.into(), font_size, &[run], None);
            (shaped.width() + px(28.0)).min((bounds.size.width * 0.4).max(px(54.0)))
        } else {
            px(0.0)
        };
        let text_bounds = Bounds {
            origin: point(
                bounds.origin.x + gutter_width + text_left_pad,
                bounds.origin.y + text_top_pad,
            ),
            size: gpui::size(
                (bounds.size.width - gutter_width - text_left_pad - text_right_pad).max(px(1.0)),
                (bounds.size.height - text_top_pad - text_bottom_pad).max(px(1.0)),
            ),
        };
        let total_lines = tab.buffer.display_line_count();
        let mut start_line = tab.scroll_line.min(total_lines - 1);
        let visible_rows = (text_bounds.size.height / line_height).max(1.0);
        let max_logical = visible_rows as usize + 40;
        let mut lines = tab.buffer.display_lines(start_line, max_logical);

        let selection = tab.buffer.selection();
        let marked = tab.buffer.marked_range();
        let find_current_range = if view.find_open {
            tab.find_current
                .and_then(|idx| tab.find_matches.get(idx).copied())
        } else {
            None
        };

        let wrap_width = text_bounds.size.width;
        let wrap_key = WrapKey::new(tab_id, rev, wrap, wrap_width, &font, font_size);
        let paint_key = PaintKey::new(
            wrap_key.clone(),
            selection,
            marked,
            find_current_range,
            tab.spell_rev,
            palette,
        );
        let mut cache = view.editor_cache.borrow_mut();
        cache.sync_paint(&paint_key);

        let mut requested_skip = tab.scroll_row_skip;
        let mut requested_y_px = tab.scroll_y_px.clamp(0.0, (line_height_f - 0.01).max(0.0));
        {
            // EOF flush derivation: if the content from the current
            // top to EOF is shorter than the viewport (deletions at
            // EOF, shrinkage, or a taller window), derive the
            // flush-bottom top instead of painting trailing blank
            // pages. Forward walk stops once the viewport fills;
            // the backward walk is bounded by viewport-height lines.
            let vp_h = f32::from(text_bounds.size.height);
            let lh = line_height_f.max(1.0);
            let first_segs = cache
                .line_row_count(&tab.buffer, start_line, &wrap_key, &font, window)
                .max(1);
            let first_skip = requested_skip.min(first_segs - 1);
            let mut acc = (first_segs - first_skip) as f32 * lh - requested_y_px;
            let mut probe = start_line + 1;
            let mut reached_eof = probe >= total_lines;
            while acc < vp_h && probe < total_lines {
                let c = cache
                    .line_row_count(&tab.buffer, probe, &wrap_key, &font, window)
                    .max(1);
                acc += c as f32 * lh;
                probe += 1;
                if probe >= total_lines {
                    reached_eof = true;
                }
            }
            if reached_eof && acc < vp_h {
                let mut need = vp_h;
                let mut flush = (0usize, 0usize, 0.0f32);
                let mut l = total_lines;
                while l > 0 {
                    l -= 1;
                    let c = cache
                        .line_row_count(&tab.buffer, l, &wrap_key, &font, window)
                        .max(1);
                    let h = c as f32 * lh;
                    if need <= h {
                        let offset = h - need;
                        let skip = ((offset / lh).floor() as usize).min(c - 1);
                        flush = (l, skip, offset - skip as f32 * lh);
                        break;
                    }
                    need -= h;
                }
                if flush != (start_line, first_skip, requested_y_px) {
                    start_line = flush.0;
                    requested_skip = flush.1;
                    requested_y_px = flush.2;
                    lines = tab.buffer.display_lines(start_line, max_logical);
                }
            }
        }
        let decos = collect_decos(
            tab,
            selection,
            marked,
            find_current_range,
            painted_range(&lines),
        );
        let mut effective_skip = requested_skip;
        let mut effective_y_px = requested_y_px;
        let mut first_line_segments = 0usize;
        let mut rows: Vec<PaintedRow> = Vec::new();
        let mut top = px(-effective_y_px);
        let mut is_first_line = true;

        for (line_idx, line_text, line_start_char) in &lines {
            if top > text_bounds.size.height + text_bottom_pad + line_height {
                break;
            }
            let segments = cache.shaped_for_line(
                window,
                *line_idx,
                line_text,
                *line_start_char,
                &decos,
                &font,
                font_size,
                wrap_width,
                wrap,
                &palette,
            );
            let seg_count = segments.len().max(1);
            let mut skip_remaining = 0usize;
            if is_first_line {
                first_line_segments = seg_count;
                effective_skip = requested_skip.min(seg_count - 1);
                if effective_skip != requested_skip {
                    effective_y_px = 0.0;
                    top = px(0.0);
                }
                skip_remaining = effective_skip;
                is_first_line = false;
            }
            for (byte_start, shaped) in segments.iter() {
                if skip_remaining > 0 {
                    skip_remaining -= 1;
                    continue;
                }
                let start_char = line_start_char + char_index_of_byte(line_text, *byte_start);
                let end_char = start_char + shaped.text.chars().count();
                rows.push(PaintedRow {
                    display_line: *line_idx,
                    start_char,
                    end_char,
                    shaped: shaped.clone(),
                    top,
                });
                top += line_height;
            }
        }

        // Exact visual-row scrollbar on unwrapped docs or small wrapped
        // docs (<= 200 logical lines and <= 32K chars); consistent
        // fractional progress on larger wrapped docs so toggling word wrap
        // never stalls wrapping offscreen lines.
        let mut exact_visual_pos: Option<(usize, usize)> = None;
        if wrap && total_lines <= 200 && tab.buffer.len_chars() <= 32_768 {
            let mut total_v = 0usize;
            let mut cur_v = 0usize;
            for l in 0..total_lines {
                let c = cache.line_row_count(&tab.buffer, l, &wrap_key, &font, window);
                if l < start_line {
                    cur_v += c;
                } else if l == start_line {
                    cur_v += effective_skip;
                }
                total_v += c;
            }
            exact_visual_pos = Some((cur_v, total_v.max(1)));
        } else if !wrap {
            exact_visual_pos = Some((start_line, total_lines));
        }

        // A large wrapped document places its thumb in logical lines, so
        // it needs to know how many of them fill the last screenful.
        let tail = if exact_visual_pos.is_none() {
            let view_rows = f64::from(f32::from(text_bounds.size.height) / line_height_f);
            tail_lines(total_lines, view_rows, |l| {
                cache.line_row_count(&tab.buffer, l, &wrap_key, &font, window)
            })
        } else {
            0.0
        };

        let caret_logical_line = tab.buffer.line_of_char_pub(tab.buffer.cursor());
        let mut current_line_quads = Vec::new();
        let mut gutter_lines = Vec::new();
        if highlight_current_line || show_line_numbers {
            for row in &rows {
                let logical_line = tab.buffer.line_of_char_pub(row.start_char);
                if highlight_current_line && logical_line == caret_logical_line {
                    current_line_quads.push(fill(
                        Bounds::new(
                            point(bounds.left() + gutter_width, text_bounds.top() + row.top),
                            gpui::size(
                                (bounds.size.width - gutter_width).max(px(0.0)),
                                line_height,
                            ),
                        ),
                        palette.current_line_fill(),
                    ));
                }
                if show_line_numbers {
                    let line_start = tab.buffer.logical_line_range(row.start_char).0;
                    if row.start_char == line_start {
                        let label = (logical_line + 1).to_string();
                        let color = if logical_line == caret_logical_line {
                            palette.text
                        } else {
                            palette.text_dim
                        };
                        let run = gpui::TextRun {
                            len: label.len(),
                            font: font.clone(),
                            color: color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped =
                            window
                                .text_system()
                                .shape_line(label.into(), font_size, &[run], None);
                        gutter_lines.push((row.top, shaped));
                    }
                }
            }
        }
        let gutter_divider = show_line_numbers.then(|| {
            fill(
                Bounds::new(
                    point(bounds.left() + gutter_width - px(5.0), bounds.top()),
                    gpui::size(px(1.0), bounds.size.height),
                ),
                palette.border.opacity(0.7),
            )
        });

        let (selection_quads, find_quads, caret) = build_selection_and_caret(
            &rows,
            selection,
            tab.buffer.cursor(),
            show_caret,
            wrap,
            scroll_x,
            text_bounds,
            line_height,
            &palette,
            &tab.find_matches,
            tab.find_current,
            view.find_open,
        );

        // `hover_axis` says the pointer is over a bar's strip; whether it is
        // where a press would grab the thumb is read off this frame's thumb.
        let pointer_over = |axis| (hover_axis == Some(axis)).then(|| window.mouse_position());
        let v_pointer = pointer_over(ScrollbarAxis::Vertical);
        let h_pointer = pointer_over(ScrollbarAxis::Horizontal);
        let (v_scrollbar, scrollbar_quad) = build_vertical_scrollbar(
            bounds,
            text_bounds.size.height,
            line_height_f,
            start_line,
            effective_skip,
            effective_y_px,
            total_lines,
            exact_visual_pos,
            LineSpan {
                segments: first_line_segments,
                tail,
            },
            v_pointer,
            drag_axis == Some(ScrollbarAxis::Vertical),
            &palette,
        )
        .unzip();
        let (h_scrollbar, h_scrollbar_quad) = build_horizontal_scrollbar(
            &rows,
            bounds,
            gutter_width,
            text_bounds.size.width,
            wrap,
            scroll_x,
            v_scrollbar.is_some(),
            h_pointer,
            drag_axis == Some(ScrollbarAxis::Horizontal),
            &palette,
        )
        .unzip();

        Prepaint {
            rows,
            gutter_width,
            gutter_divider,
            gutter_lines,
            current_line_quads,
            selection_quads,
            find_quads,
            caret,
            scrollbar_quad,
            h_scrollbar_quad,
            v_scrollbar,
            h_scrollbar,
            line_height,
            bounds: text_bounds,
            scroll_x,
            wrap,
            tab_id,
            rev,
            clamped_skip: effective_skip,
            clamped_y_px: px(effective_y_px),
            start_line,
            first_line_segments,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.view.read(cx).focus_handle.clone();
        let text_bounds = prepaint.bounds;
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(text_bounds, self.view.clone()),
            cx,
        );
        if prepaint.gutter_width > px(0.0) {
            let gutter_bounds = Bounds {
                origin: bounds.origin,
                size: gpui::size(prepaint.gutter_width, bounds.size.height),
            };
            window.with_content_mask(
                Some(ContentMask {
                    bounds: gutter_bounds,
                }),
                |window| {
                    let right_edge = bounds.left() + prepaint.gutter_width - px(12.0);
                    for (row_top, shaped) in &prepaint.gutter_lines {
                        let x = (right_edge - shaped.width()).max(bounds.left());
                        let _ = shaped.paint(
                            point(x, bounds.top() + px(TEXT_TOP_PAD) + *row_top),
                            prepaint.line_height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    if let Some(divider) = prepaint.gutter_divider.take() {
                        window.paint_quad(divider);
                    }
                },
            );
        }
        let editor_clip = Bounds {
            origin: point(bounds.left() + prepaint.gutter_width, bounds.top()),
            size: gpui::size(
                (bounds.size.width - prepaint.gutter_width).max(px(0.0)),
                bounds.size.height,
            ),
        };
        window.with_content_mask(
            Some(ContentMask {
                bounds: editor_clip,
            }),
            |window| {
                for quad in &prepaint.current_line_quads {
                    window.paint_quad(quad.clone());
                }
                for quad in &prepaint.selection_quads {
                    window.paint_quad(quad.clone());
                }
                for (row_idx, row) in prepaint.rows.iter().enumerate() {
                    let xoff = if prepaint.wrap {
                        px(0.0)
                    } else {
                        -prepaint.scroll_x
                    };
                    let origin = point(text_bounds.left() + xoff, text_bounds.top() + row.top);
                    let _ = row.shaped.paint_background(
                        origin,
                        prepaint.line_height,
                        gpui::TextAlign::Left,
                        Some(text_bounds.size.width),
                        window,
                        cx,
                    );
                    if let Some(quads) = prepaint.find_quads.get(row_idx) {
                        for quad in quads {
                            window.paint_quad(quad.clone());
                        }
                    }
                    let _ = row.shaped.paint(
                        origin,
                        prepaint.line_height,
                        gpui::TextAlign::Left,
                        Some(text_bounds.size.width),
                        window,
                        cx,
                    );
                }
                if let Some(caret) = prepaint.caret.take() {
                    window.paint_quad(caret);
                }
                if let Some(bar) = prepaint.scrollbar_quad.take() {
                    window.paint_quad(bar);
                }
                if let Some(bar) = prepaint.h_scrollbar_quad.take() {
                    window.paint_quad(bar);
                }
            },
        );
        let layout = EditorLayout {
            tab_id: prepaint.tab_id,
            rev: prepaint.rev,
            bounds: prepaint.bounds,
            line_height: prepaint.line_height,
            rows: prepaint.rows.clone(),
            scroll_x: prepaint.scroll_x,
            scroll_row_skip: prepaint.clamped_skip,
            scroll_y_px: prepaint.clamped_y_px,
            first_line_segments: prepaint.first_line_segments,
            wrap: prepaint.wrap,
            v_scrollbar: prepaint.v_scrollbar,
            h_scrollbar: prepaint.h_scrollbar,
        };
        let tab_id = prepaint.tab_id;
        let painted_start_line = prepaint.start_line;
        let clamped_skip = prepaint.clamped_skip;
        let clamped_y_px = f32::from(prepaint.clamped_y_px);
        self.view.update(cx, |view, _cx| {
            view.layout = Some(layout);
            if let Some(tab) = view.tabs.iter_mut().find(|t| t.id == tab_id) {
                if tab.scroll_line == painted_start_line {
                    tab.scroll_row_skip = clamped_skip;
                    tab.scroll_y_px = clamped_y_px;
                } else if tab.scroll_line > painted_start_line {
                    tab.scroll_line = painted_start_line;
                    tab.scroll_row_skip = clamped_skip;
                    tab.scroll_y_px = clamped_y_px;
                }
            }
        });
    }
}

/// Char range covered by the lines about to be painted.
fn painted_range(lines: &[(usize, String, usize)]) -> (usize, usize) {
    let start = lines.first().map_or(0, |(_, _, start)| *start);
    let end = lines
        .last()
        .map_or(start, |(_, text, start)| start + text.chars().count());
    (start, end)
}

fn collect_decos(
    tab: &super::root_view::Tab,
    selection: (usize, usize),
    marked: Option<(usize, usize)>,
    find_current: Option<(usize, usize)>,
    visible: (usize, usize),
) -> Vec<Deco> {
    let mut decos = Vec::new();
    if tab.spell_rev == tab.rev {
        let shown = |e: &&(usize, usize, crate::spellcheck::SpellIssueKind)| {
            e.0 < visible.1 && visible.0 < e.1
        };
        for &(s, e, kind) in tab.spell_errors.iter().filter(shown) {
            decos.push(Deco {
                start_char: s,
                end_char: e,
                kind: if kind.is_error() {
                    DecoKind::Spell
                } else {
                    DecoKind::SpellStyle
                },
            });
        }
    }
    if let Some((s, e)) = marked {
        decos.push(Deco {
            start_char: s,
            end_char: e,
            kind: DecoKind::Marked,
        });
    }
    if selection.0 < selection.1 {
        decos.push(Deco {
            start_char: selection.0,
            end_char: selection.1,
            kind: DecoKind::Selection,
        });
    }
    if let Some((s, e)) = find_current
        && s < e
        && s < visible.1
        && visible.0 < e
    {
        decos.push(Deco {
            start_char: s,
            end_char: e,
            kind: DecoKind::FindCurrent,
        });
    }
    decos
}

#[allow(clippy::too_many_arguments)]
fn build_selection_and_caret(
    rows: &[PaintedRow],
    selection: (usize, usize),
    cursor: usize,
    focused: bool,
    wrap: bool,
    scroll_x: Pixels,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    palette: &Palette,
    find_matches: &[(usize, usize)],
    find_current: Option<usize>,
    find_open: bool,
) -> (Vec<PaintQuad>, Vec<Vec<PaintQuad>>, Option<PaintQuad>) {
    let mut selection_quads = Vec::new();
    let mut find_quads: Vec<Vec<PaintQuad>> = (0..rows.len()).map(|_| Vec::new()).collect();
    let mut caret = None;
    let xoff = if wrap { px(0.0) } else { -scroll_x };
    for (row_idx, row) in rows.iter().enumerate() {
        if selection.0 < selection.1 {
            let e = selection.1.min(row.end_char);
            let fully_selected = selection.0 <= row.start_char && selection.1 >= row.end_char;
            let continues_past = selection.1 > row.end_char;
            let is_last_segment = rows
                .get(row_idx + 1)
                .is_none_or(|next| next.start_char != row.end_char);
            if fully_selected && continues_past && is_last_segment {
                let be = byte_index_of_char(&row.shaped.text, e - row.start_char);
                let x1 = bounds.left() + xoff + row.shaped.x_for_index(be);
                let x2 = bounds.right();
                if x2 > x1 {
                    selection_quads.push(fill(
                        Bounds::from_corners(
                            point(x1, bounds.top() + row.top),
                            point(x2, bounds.top() + row.top + line_height),
                        ),
                        palette.selection,
                    ));
                }
            }
        }
        if find_open {
            // Matches are sorted and never overlap, so only the ones on
            // this row are visited however many the document holds.
            let first = find_matches.partition_point(|&(_, e)| e <= row.start_char);
            for (idx, &(s, e)) in find_matches.iter().enumerate().skip(first) {
                if s >= row.end_char {
                    break;
                }
                let seg_s = s.max(row.start_char);
                let seg_e = e.min(row.end_char);
                let bs = byte_index_of_char(&row.shaped.text, seg_s - row.start_char);
                let be = byte_index_of_char(&row.shaped.text, seg_e - row.start_char);
                let x1 = bounds.left() + xoff + row.shaped.x_for_index(bs);
                let x2 = bounds.left() + xoff + row.shaped.x_for_index(be);
                if x2 > x1 {
                    find_quads[row_idx].push(fill(
                        Bounds::from_corners(
                            point(x1, bounds.top() + row.top),
                            point(x2, bounds.top() + row.top + line_height),
                        ),
                        if find_current == Some(idx) {
                            palette.accent
                        } else {
                            palette.find_match
                        },
                    ));
                }
            }
        }
        if focused
            && cursor >= row.start_char
            && cursor <= row.end_char
            && selection.0 == selection.1
        {
            let is_last = std::ptr::eq(row, rows.last().unwrap_or(row));
            let boundary_belongs_next = cursor == row.end_char
                && rows
                    .iter()
                    .skip(row_idx + 1)
                    .any(|r| r.start_char == cursor);
            if !boundary_belongs_next || is_last {
                let b = byte_index_of_char(
                    &row.shaped.text,
                    (cursor - row.start_char).min(row.end_char - row.start_char),
                );
                let x = bounds.left() + xoff + row.shaped.x_for_index(b);
                caret = Some(fill(
                    Bounds::new(
                        point(x, bounds.top() + row.top),
                        gpui::size(px(2.0), line_height),
                    ),
                    palette.accent,
                ));
            }
        }
    }
    (selection_quads, find_quads, caret)
}

/// How many logical lines, counting part lines as fractions, fill the last
/// `view_rows` rows of a document. Only those lines are measured.
pub(crate) fn tail_lines(
    total_lines: usize,
    view_rows: f64,
    mut line_rows: impl FnMut(usize) -> usize,
) -> f64 {
    let mut need = view_rows;
    let mut lines = 0.0;
    let mut line = total_lines;
    while line > 0 && need > 0.0 {
        line -= 1;
        let rows = line_rows(line).max(1) as f64;
        let taken = need.min(rows);
        lines += taken / rows;
        need -= taken;
    }
    lines
}

/// What the thumb needs when the document is measured in logical lines.
#[derive(Clone, Copy)]
struct LineSpan {
    /// Wrapped rows of the top line.
    segments: usize,
    /// See [`tail_lines`].
    tail: f64,
}

#[allow(clippy::too_many_arguments)]
fn build_vertical_scrollbar(
    viewport_bounds: Bounds<Pixels>,
    text_viewport_h: Pixels,
    line_height_f: f32,
    start_line: usize,
    effective_skip: usize,
    effective_y_px: f32,
    total_lines: usize,
    exact_visual_pos: Option<(usize, usize)>,
    span: LineSpan,
    pointer: Option<Point<Pixels>>,
    dragging: bool,
    palette: &Palette,
) -> Option<(ScrollbarGeometry, PaintQuad)> {
    let view_h = f32::from(text_viewport_h);
    if view_h <= 0.0 {
        return None;
    }
    let lh = f64::from(line_height_f);
    let view = f64::from(view_h);
    // `max_pos` is the position of the last screenful, in the same units.
    let (total_h, scroll_px, max_pos) = match exact_visual_pos {
        Some((cur_v, total_v)) => {
            let total_h = total_v as f64 * lh;
            let scroll_px = cur_v as f64 * lh + f64::from(effective_y_px);
            (total_h, scroll_px, (total_h - view).max(0.0))
        }
        None => {
            // Large wrapped documents: logical lines stand for rows, and
            // the place inside the top line is its share of that line, so
            // a long paragraph cannot push the thumb past the ones after
            // it. A pure function of scroll state, stable across a drag.
            let within = (effective_skip as f64 + f64::from(effective_y_px) / lh)
                / span.segments.max(1) as f64;
            let total_h = total_lines as f64 * lh;
            (
                total_h,
                (start_line as f64 + within) * lh,
                (total_h - span.tail * lh).max(0.0),
            )
        }
    };
    if total_h <= view && start_line == 0 && effective_skip == 0 && effective_y_px <= 0.0 {
        return None;
    }
    let track_margin = px(4.0);
    let track_top = viewport_bounds.top() + track_margin;
    let track_h = (viewport_bounds.size.height - track_margin * 2.0).max(px(1.0));
    let frac_visible = ((total_h - max_pos) / total_h.max(view)).clamp(0.03, 1.0) as f32;
    let scroll_ratio = if max_pos <= 0.0 {
        0.0
    } else {
        (scroll_px / max_pos).clamp(0.0, 1.0) as f32
    };
    let thumb_h = (track_h * frac_visible).max(px(24.0)).min(track_h);
    let max_y = (track_h - thumb_h).max(px(0.0));
    let y_off = px((f32::from(max_y) * scroll_ratio).clamp(0.0, f32::from(max_y)));
    // Resting width first; a grabbed or grabbable thumb is widened below.
    let thumb_at = |width: f32, inset: f32| {
        Bounds::new(
            point(viewport_bounds.right() - px(inset), track_top + y_off),
            gpui::size(px(width), thumb_h),
        )
    };
    let hit_bounds = Bounds::new(
        point(viewport_bounds.right() - px(16.0), viewport_bounds.top()),
        gpui::size(px(16.0), viewport_bounds.size.height),
    );
    let mut geo = ScrollbarGeometry {
        thumb_bounds: thumb_at(4.0, 8.0),
        hit_bounds,
        track_start: f32::from(track_top),
        thumb_len: f32::from(thumb_h),
        travel_px: f32::from(max_y),
        total_px: total_h,
        viewport_px: view_h,
        exact_total_rows: exact_visual_pos.map(|(_, total_v)| total_v),
        total_lines,
    };
    let active = dragging || pointer.is_some_and(|p| geo.grabs(ScrollbarAxis::Vertical, p));
    let opacity = if active {
        geo.thumb_bounds = thumb_at(6.0, 9.0);
        0.85
    } else {
        0.5
    };
    Some((
        geo,
        fill(geo.thumb_bounds, palette.text_dim.opacity(opacity)),
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_horizontal_scrollbar(
    rows: &[PaintedRow],
    viewport_bounds: Bounds<Pixels>,
    gutter_width: Pixels,
    text_viewport_w: Pixels,
    wrap: bool,
    scroll_x: Pixels,
    has_v_bar: bool,
    pointer: Option<Point<Pixels>>,
    dragging: bool,
    palette: &Palette,
) -> Option<(ScrollbarGeometry, PaintQuad)> {
    if wrap || text_viewport_w <= px(0.0) {
        return None;
    }
    let max_row_w = rows
        .iter()
        .map(|r| f32::from(r.shaped.width()))
        .fold(0.0_f32, f32::max);
    let view_w = f32::from(text_viewport_w);
    if max_row_w <= view_w && scroll_x <= px(0.0) {
        return None;
    }
    let total_w = if max_row_w > view_w {
        max_row_w + 16.0
    } else {
        max_row_w
    };
    let track_left = viewport_bounds.left() + gutter_width + px(4.0);
    let track_right = if has_v_bar {
        viewport_bounds.right() - px(16.0)
    } else {
        viewport_bounds.right() - px(4.0)
    };
    let track_w = (f32::from(track_right) - f32::from(track_left)).max(0.0);
    let frac_visible = if total_w > 0.0 {
        (view_w / total_w).clamp(0.03, 1.0)
    } else {
        1.0
    };
    let thumb_w = (px(track_w * frac_visible)).max(px(24.0)).min(px(track_w));
    let max_pos = (total_w - view_w).max(0.0);
    let ratio = if max_pos == 0.0 {
        0.0
    } else {
        (f32::from(scroll_x) / max_pos).clamp(0.0, 1.0)
    };
    let max_x = (px(track_w) - thumb_w).max(px(0.0));
    let x_off = px((f32::from(max_x) * ratio).clamp(0.0, f32::from(max_x)));
    let thumb_at = |height: f32, inset: f32| {
        Bounds::new(
            point(track_left + x_off, viewport_bounds.bottom() - px(inset)),
            gpui::size(thumb_w, px(height)),
        )
    };
    let hit_bounds = Bounds::new(
        point(track_left, viewport_bounds.bottom() - px(16.0)),
        gpui::size(px(track_w), px(16.0)),
    );
    let mut geo = ScrollbarGeometry {
        thumb_bounds: thumb_at(4.0, 8.0),
        hit_bounds,
        track_start: f32::from(track_left),
        thumb_len: f32::from(thumb_w),
        travel_px: f32::from(max_x),
        total_px: f64::from(total_w),
        viewport_px: view_w,
        exact_total_rows: None,
        total_lines: 0,
    };
    let active = dragging || pointer.is_some_and(|p| geo.grabs(ScrollbarAxis::Horizontal, p));
    let opacity = if active {
        geo.thumb_bounds = thumb_at(6.0, 9.0);
        0.85
    } else {
        0.5
    };
    Some((
        geo,
        fill(geo.thumb_bounds, palette.text_dim.opacity(opacity)),
    ))
}

/// Re-exported helpers for the root view's movement code.
pub fn layout_visual_rows(layout: &EditorLayout) -> Vec<crate::buffer::VisualRow> {
    layout
        .rows
        .iter()
        .map(|r| crate::buffer::VisualRow {
            logical_line: r.display_line,
            start: r.start_char,
            end: r.end_char,
            width_px: f32::from(r.shaped.width()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE_PX: f32 = 23.2;
    const VIEW_PX: f32 = 800.0;
    const VIEW_ROWS: f64 = VIEW_PX as f64 / LINE_PX as f64;

    /// The thumb's place along its travel, 0 to 1.
    fn thumb(total_lines: usize, line: usize, skip: usize, rows: usize) -> f32 {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(900.0), px(VIEW_PX)));
        let palette = Palette::for_kind(crate::theme::ThemeKind::Dark);
        let span = LineSpan {
            segments: rows,
            tail: tail_lines(total_lines, VIEW_ROWS, |_| rows),
        };
        let (bar, _) = build_vertical_scrollbar(
            bounds,
            px(VIEW_PX),
            LINE_PX,
            line,
            skip,
            0.0,
            total_lines,
            None,
            span,
            None,
            false,
            &palette,
        )
        .expect("a long document has a scrollbar");
        (f32::from(bar.thumb_bounds.top()) - bar.track_start) / bar.travel_px
    }

    #[test]
    fn the_thumb_is_placed_by_line_on_huge_documents() {
        for total in [12_500_000, 100_000_000] {
            assert_eq!(thumb(total, 0, 0, 1), 0.0);
            assert!((thumb(total, total / 2, 0, 1) - 0.5).abs() < 1e-4);
            let last_screen = total - VIEW_ROWS.floor() as usize;
            assert!((thumb(total, last_screen, 0, 1) - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn a_long_paragraph_does_not_pin_the_thumb_to_the_end() {
        // 201 paragraphs of 80 rows: less than one of them fills a screen.
        let near_end = thumb(201, 160, 79, 80);
        assert!(near_end < 0.81, "{near_end}");
        assert!(near_end > 0.79, "{near_end}");
        assert!((thumb(201, 200, 46, 80) - 1.0).abs() < 0.01);
        // Halfway down a paragraph is halfway to the next one.
        let halfway = thumb(201, 100, 40, 80);
        let between = (thumb(201, 100, 0, 80) + thumb(201, 101, 0, 80)) / 2.0;
        assert!((halfway - between).abs() < 0.001);
    }

    #[test]
    fn padded_thumb_grab_reaches_track_ends_without_overshoot() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(900.0), px(VIEW_PX)));
        let palette = Palette::for_kind(crate::theme::ThemeKind::Dark);
        let span = LineSpan {
            segments: 1,
            tail: VIEW_ROWS,
        };
        let (bar, _) = build_vertical_scrollbar(
            bounds,
            px(VIEW_PX),
            LINE_PX,
            500_000,
            0,
            0.0,
            1_000_000,
            None,
            span,
            None,
            false,
            &palette,
        )
        .expect("scrollbar");
        let x = bar.hit_bounds.right() - px(4.0);
        let thumb_top = f32::from(bar.thumb_bounds.top());
        let thumb_bottom = f32::from(bar.thumb_bounds.bottom());
        let track_end = bar.track_start + bar.travel_px + bar.thumb_len;

        // Upper grab padding: dragging to exact `track_start` reaches 0.0.
        let (hit, upper_grab) = bar
            .hit_test(ScrollbarAxis::Vertical, point(x, px(thumb_top - 5.0)))
            .expect("upper padding hit");
        assert!(hit && upper_grab < 0.0);
        assert_eq!(
            bar.ratio_for_drag(
                ScrollbarAxis::Vertical,
                point(x, px(bar.track_start)),
                upper_grab
            ),
            0.0
        );
        assert_eq!(
            bar.ratio_for_drag(ScrollbarAxis::Vertical, point(x, px(track_end)), upper_grab),
            1.0
        );

        // Lower grab padding: dragging to exact `track_end` reaches 1.0.
        let (hit, lower_grab) = bar
            .hit_test(ScrollbarAxis::Vertical, point(x, px(thumb_bottom + 5.0)))
            .expect("lower padding hit");
        assert!(hit && lower_grab > bar.thumb_len);
        assert_eq!(
            bar.ratio_for_drag(ScrollbarAxis::Vertical, point(x, px(track_end)), lower_grab),
            1.0
        );
        assert_eq!(
            bar.ratio_for_drag(
                ScrollbarAxis::Vertical,
                point(x, px(bar.track_start)),
                lower_grab
            ),
            0.0
        );
    }
}
