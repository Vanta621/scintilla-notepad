//! Smooth pixel-exact scrolling, caret-following convergence, and
//! keyboard navigation for `RootView`.

use gpui::{Context, Window, px};

use crate::buffer::VisualRow;

use super::super::editor::shaping::{RowPos, WrapKey, byte_index_of_char};
use super::super::editor::{ScrollbarAxis, ScrollbarGeometry, layout_visual_rows, tail_lines};
use super::{Nav, RootView, Tab};

/// Pure pixel-accurate vertical scroll stepper.
///
/// Advances `(line, skip, y_px)` by `delta_px` (positive = scroll down,
/// negative = scroll up) using per-line wrapped row counts from
/// `line_rows`, clamped cleanly between `(0, 0, 0.0)` and the exact
/// bottommost position where the last visual row ends at `viewport_h`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_pixel_scroll(
    total_lines: usize,
    line_height: f32,
    viewport_h: f32,
    line: usize,
    skip: usize,
    y_px: f32,
    delta_px: f32,
    mut line_rows: impl FnMut(usize) -> usize,
) -> (usize, usize, f32) {
    if total_lines == 0 || line_height <= 0.0 {
        return (0, 0, 0.0);
    }
    let vp = viewport_h.max(line_height);
    let max_sub_y = (line_height - 0.001).max(0.0);
    let mut cur_line = line.min(total_lines - 1);
    let cur_segs = line_rows(cur_line).max(1);
    let cur_skip = skip.min(cur_segs - 1);
    let cur_y = y_px.clamp(0.0, max_sub_y);
    let mut offset = cur_skip as f32 * line_height + cur_y + delta_px;

    if offset < 0.0 {
        while offset < 0.0 {
            if cur_line == 0 {
                return (0, 0, 0.0);
            }
            cur_line -= 1;
            let s = line_rows(cur_line).max(1);
            offset += s as f32 * line_height;
        }
    } else {
        loop {
            let s = line_rows(cur_line).max(1);
            let h = s as f32 * line_height;
            if offset < h || cur_line + 1 >= total_lines {
                break;
            }
            offset -= h;
            cur_line += 1;
        }
    }

    let s = line_rows(cur_line).max(1);
    let max_offset = (s as f32 * line_height - 0.001).max(0.0);
    let clamped_offset = offset.clamp(0.0, max_offset);
    let new_skip = ((clamped_offset / line_height).floor() as usize).min(s - 1);
    let new_y = (clamped_offset - new_skip as f32 * line_height).clamp(0.0, max_sub_y);

    // Check whether at least `vp` visual height remains from the new top
    // to EOF; only O(viewport) lines are ever inspected.
    let mut remaining_h = (s - new_skip) as f32 * line_height - new_y;
    let mut probe = cur_line + 1;
    while remaining_h + 0.001 < vp && probe < total_lines {
        remaining_h += line_rows(probe).max(1) as f32 * line_height;
        probe += 1;
    }
    if remaining_h + 0.001 >= vp {
        return (cur_line, new_skip, new_y);
    }

    // Overshot EOF: align the last visual row's bottom flush with `vp`.
    let mut acc = 0.0_f32;
    let mut bottom_line = total_lines;
    while bottom_line > 0 {
        bottom_line -= 1;
        let ls = line_rows(bottom_line).max(1);
        let lh = ls as f32 * line_height;
        if acc + lh + 0.001 >= vp {
            let excess = (acc + lh - vp).max(0.0);
            let off = excess.min((lh - 0.001).max(0.0));
            let b_skip = ((off / line_height).floor() as usize).min(ls - 1);
            let b_y = (off - b_skip as f32 * line_height).clamp(0.0, max_sub_y);
            return (bottom_line, b_skip, b_y);
        }
        acc += lh;
    }
    (0, 0, 0.0)
}

/// Map a vertical scrollbar ratio in `0.0..=1.0` to `(line, skip, y_px)`.
///
/// Uses O(1) arithmetic when unwrapped, exact visual stepping when
/// `exact_total_rows` is known (unwrapped or `<= 500` wrapped lines), and
/// proportional-plus-EOF-clamped stepping on large wrapped documents.
#[allow(clippy::too_many_arguments)]
pub(crate) fn vertical_scroll_for_ratio(
    ratio: f32,
    total_lines: usize,
    line_height: f32,
    viewport_h: f32,
    total_px: f64,
    exact_total_rows: Option<usize>,
    wrap: bool,
    mut line_rows: impl FnMut(usize) -> usize,
) -> (usize, usize, f32) {
    if total_lines == 0 || line_height <= 0.0 {
        return (0, 0, 0.0);
    }
    let vp = viewport_h.max(line_height);
    let max_scroll = (total_px - f64::from(vp)).max(0.0);
    let ratio = ratio.clamp(0.0, 1.0);
    if max_scroll <= 0.0 || ratio <= 0.0 {
        return (0, 0, 0.0);
    }
    let max_sub_y = (line_height - 0.001).max(0.0);
    if !wrap {
        // f64 from the line count: millions of rows in pixels exceed
        // what f32 holds exactly, and the thumb would miss the end.
        let lh = f64::from(line_height);
        let max_scroll = (total_lines as f64 * lh - f64::from(vp)).max(0.0);
        let target = f64::from(ratio) * max_scroll;
        let line = ((target / lh).floor() as usize).min(total_lines - 1);
        let y_px = ((target - line as f64 * lh) as f32).clamp(0.0, max_sub_y);
        return (line, 0, y_px);
    }
    if exact_total_rows.is_some() {
        return step_pixel_scroll(
            total_lines,
            line_height,
            vp,
            0,
            0,
            0.0,
            (f64::from(ratio) * max_scroll) as f32,
            line_rows,
        );
    }
    if ratio >= 1.0 {
        return step_pixel_scroll(
            total_lines,
            line_height,
            vp,
            total_lines - 1,
            0,
            0.0,
            1.0e9,
            line_rows,
        );
    }
    // In logical lines and `f64`, matching the thumb: ratio 1 is the
    // first line of the last screenful.
    let view_rows = f64::from(vp) / f64::from(line_height);
    let last_top = total_lines as f64 - tail_lines(total_lines, view_rows, &mut line_rows);
    let target_line_f = f64::from(ratio) * last_top.max(0.0);
    let target_line = (target_line_f.floor() as usize).min(total_lines - 1);
    let frac = (target_line_f - target_line as f64).clamp(0.0, 0.9999) as f32;
    let segs = line_rows(target_line).max(1);
    let offset_in_line = frac * (segs as f32 * line_height);
    let skip = ((offset_in_line / line_height).floor() as usize).min(segs - 1);
    let y_px = (offset_in_line - skip as f32 * line_height).clamp(0.0, max_sub_y);
    step_pixel_scroll(
        total_lines,
        line_height,
        vp,
        target_line,
        skip,
        y_px,
        0.0,
        line_rows,
    )
}

pub(crate) fn wrap_toggle_scroll_target(
    total_lines: usize,
    line_height: f32,
    viewport_h: f32,
    scroll_line: usize,
    scroll_row_skip: usize,
    scroll_y_px: f32,
    new_wrap: bool,
) -> (usize, usize, f32) {
    let (skip, y_px) = if scroll_row_skip > 0 {
        (0, 0.0)
    } else {
        (0, scroll_y_px)
    };
    if !new_wrap {
        step_pixel_scroll(
            total_lines,
            line_height,
            viewport_h,
            scroll_line,
            skip,
            y_px,
            0.0,
            |_| 1,
        )
    } else {
        (scroll_line.min(total_lines.saturating_sub(1)), skip, y_px)
    }
}
impl RootView {
    pub(super) fn visual_rows(&self) -> Option<Vec<VisualRow>> {
        let tab = self.active_tab()?;
        if let Some(layout) = &self.layout
            && layout.tab_id == tab.id
        {
            return Some(layout_visual_rows(layout));
        }
        None
    }

    fn wrap_key_for(&self, tab: &Tab) -> (WrapKey, gpui::Font) {
        let font = self.editor_font();
        let width = self
            .layout
            .as_ref()
            .map_or(px(800.0), |l| l.bounds.size.width);
        let font_size = px(self.font_size_px());
        let key = WrapKey::new(tab.id, tab.rev, self.word_wrap(), width, &font, font_size);
        (key, font)
    }

    /// Visual rows around the place a vertical move starts from. The
    /// painted rows are not enough: at the viewport's edge the next row
    /// can belong to the same paragraph, and a page always ends outside.
    fn rows_for_navigation(
        &self,
        nav: Nav,
        extend: bool,
        reach: usize,
        window: &mut Window,
    ) -> Option<Vec<VisualRow>> {
        let tab = self.active_tab()?;
        let (start, end) = tab.buffer.selection();
        let origin = match nav {
            Nav::Up | Nav::PageUp if !extend => start,
            Nav::Down | Nav::PageDown if !extend => end,
            _ => tab.buffer.cursor(),
        };
        let (key, font) = self.wrap_key_for(tab);
        let mut cache = self.editor_cache.borrow_mut();
        Some(cache.rows_around(&tab.buffer, origin, reach, &key, &font, window))
    }

    pub(super) fn page_rows(&self) -> usize {
        if let Some(layout) = &self.layout {
            let n = (layout.bounds.size.height / layout.line_height) as usize;
            return n.max(1);
        }
        10
    }

    pub(crate) fn navigate(
        &mut self,
        nav: Nav,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let page = self.page_rows();
        let rows = match nav {
            Nav::Up | Nav::Down | Nav::Home | Nav::End => {
                self.rows_for_navigation(nav, extend, 1, window)
            }
            Nav::PageUp | Nav::PageDown => self.rows_for_navigation(nav, extend, page, window),
            _ => self.visual_rows(),
        };
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        match nav {
            Nav::Left => tab.buffer.move_left(extend),
            Nav::Right => tab.buffer.move_right(extend),
            Nav::WordLeft => tab.buffer.move_word_left(extend),
            Nav::WordRight => tab.buffer.move_word_right(extend),
            Nav::Up => tab.buffer.move_up(extend, rows.as_deref()),
            Nav::Down => tab.buffer.move_down(extend, rows.as_deref()),
            Nav::Home => tab.buffer.move_home(extend, rows.as_deref()),
            Nav::End => tab.buffer.move_end(extend, rows.as_deref()),
            Nav::PageUp => tab.buffer.move_page(extend, rows.as_deref(), page, false),
            Nav::PageDown => tab.buffer.move_page(extend, rows.as_deref(), page, true),
            Nav::DocStart => tab.buffer.move_doc_start(extend),
            Nav::DocEnd => tab.buffer.move_doc_end(extend),
            Nav::ParagraphUp => tab.buffer.move_paragraph_up(extend),
            Nav::ParagraphDown => tab.buffer.move_paragraph_down(extend),
            Nav::ScreenTop => tab.buffer.move_screen_edge(extend, rows.as_deref(), true),
            Nav::ScreenBottom => tab.buffer.move_screen_edge(extend, rows.as_deref(), false),
        }
        self.reveal_caret(window, cx);
        self.mark_session_dirty();
        cx.notify();
    }

    pub(crate) fn is_caret_visible_in_layout(&self) -> bool {
        let Some(layout) = self.layout.as_ref() else {
            return false;
        };
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        if layout.tab_id != tab.id || layout.rev != tab.rev {
            return false;
        }
        let Some(row) = layout.row_containing(tab.buffer.cursor()) else {
            return false;
        };
        let line_height_f = f32::from(layout.line_height).max(1.0);
        let height_f = f32::from(layout.bounds.size.height);
        let top = f32::from(row.top);
        top + line_height_f > 0.0 && top < height_f
    }

    pub(crate) fn adjust_scroll_for_wrap_toggle(&mut self, new_wrap: bool) {
        let font_size_f = self.font_size_px();
        let line_height_f = (font_size_f * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0);
        let (lh, vp_h) = self
            .layout
            .as_ref()
            .map(|l| {
                (
                    f32::from(l.line_height).max(1.0),
                    f32::from(l.bounds.size.height).max(line_height_f),
                )
            })
            .unwrap_or((line_height_f, line_height_f * 10.0));
        for tab in &mut self.tabs {
            let (line, skip, y_px) = wrap_toggle_scroll_target(
                tab.buffer.display_line_count(),
                lh,
                vp_h,
                tab.scroll_line,
                tab.scroll_row_skip,
                tab.scroll_y_px,
                new_wrap,
            );
            tab.scroll_line = line;
            tab.scroll_row_skip = skip;
            tab.scroll_y_px = y_px;
            tab.scroll_x = 0.0;
        }
    }

    pub(crate) fn reset_scroll_row_skip(&mut self) {
        for tab in &mut self.tabs {
            tab.scroll_row_skip = 0;
            tab.scroll_y_px = 0.0;
            tab.scroll_x = 0.0;
        }
    }

    /// Scroll the view by `delta_px` vertical pixels (positive = down)
    /// without moving the caret or any other scroll state owner.
    pub(crate) fn scroll_by_pixels(&mut self, delta_px: f32, window: Option<&mut Window>) {
        let font_size_f = self.font_size_px();
        let line_height_f = (font_size_f * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0);
        let (lh, vp_h, wrap_w) = self
            .layout
            .as_ref()
            .map(|l| {
                (
                    f32::from(l.line_height).max(1.0),
                    f32::from(l.bounds.size.height).max(line_height_f),
                    l.bounds.size.width,
                )
            })
            .unwrap_or((line_height_f, line_height_f * 10.0, px(800.0)));
        let wrap = self.word_wrap();
        let font = self.editor_font();
        let font_size = px(font_size_f);
        let layout_counts: Option<(usize, Vec<usize>)> = self.layout.as_ref().and_then(|layout| {
            let tab = self.tabs.get(self.active)?;
            if layout.tab_id != tab.id {
                return None;
            }
            let base = layout.rows.first()?.display_line;
            let mut counts: Vec<usize> = Vec::new();
            let mut last_line: Option<usize> = None;
            for row in &layout.rows {
                if last_line == Some(row.display_line) {
                    *counts.last_mut()? += 1;
                } else {
                    counts.push(1);
                    last_line = Some(row.display_line);
                }
            }
            if let Some(first) = counts.first_mut() {
                *first = (*first).max(layout.first_line_segments);
            }
            Some((base, counts))
        });
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let total_lines = tab.buffer.display_line_count();
        let (line, skip, y_px) = if let Some(win) = window {
            let key = WrapKey::new(tab.id, tab.rev, wrap, wrap_w, &font, font_size);
            let mut cache = self.editor_cache.borrow_mut();
            step_pixel_scroll(
                total_lines,
                lh,
                vp_h,
                tab.scroll_line,
                tab.scroll_row_skip,
                tab.scroll_y_px,
                delta_px,
                |l| cache.line_row_count(&tab.buffer, l, &key, &font, win),
            )
        } else {
            step_pixel_scroll(
                total_lines,
                lh,
                vp_h,
                tab.scroll_line,
                tab.scroll_row_skip,
                tab.scroll_y_px,
                delta_px,
                |l| {
                    if !wrap {
                        return 1;
                    }
                    layout_counts
                        .as_ref()
                        .and_then(|(base, c)| l.checked_sub(*base).and_then(|i| c.get(i).copied()))
                        .unwrap_or(1)
                },
            )
        };
        tab.scroll_line = line;
        tab.scroll_row_skip = skip;
        tab.scroll_y_px = y_px;
    }

    pub(crate) fn scroll_to_scrollbar_ratio(
        &mut self,
        axis: ScrollbarAxis,
        ratio: f32,
        bar: ScrollbarGeometry,
        window: Option<&mut Window>,
    ) {
        let ratio = ratio.clamp(0.0, 1.0);
        if axis == ScrollbarAxis::Horizontal {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                let max_x = (bar.total_px as f32 - bar.viewport_px).max(0.0);
                tab.scroll_x = (ratio * max_x).clamp(0.0, max_x);
            }
            return;
        }
        let font_size_f = self.font_size_px();
        let line_height_f = (font_size_f * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0);
        let (lh, wrap_w) = self
            .layout
            .as_ref()
            .map(|l| (f32::from(l.line_height).max(1.0), l.bounds.size.width))
            .unwrap_or((line_height_f, px(800.0)));
        let wrap = self.word_wrap();
        let font = self.editor_font();
        let font_size = px(font_size_f);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let total_lines = tab.buffer.display_line_count();
        let (line, skip, y_px) = if let Some(win) = window {
            let key = WrapKey::new(tab.id, tab.rev, wrap, wrap_w, &font, font_size);
            let mut cache = self.editor_cache.borrow_mut();
            vertical_scroll_for_ratio(
                ratio,
                total_lines,
                lh,
                bar.viewport_px,
                bar.total_px,
                bar.exact_total_rows,
                wrap,
                |l| cache.line_row_count(&tab.buffer, l, &key, &font, win),
            )
        } else {
            vertical_scroll_for_ratio(
                ratio,
                total_lines,
                lh,
                bar.viewport_px,
                bar.total_px,
                bar.exact_total_rows,
                wrap,
                |_| 1,
            )
        };
        tab.scroll_line = line;
        tab.scroll_row_skip = skip;
        tab.scroll_y_px = y_px;
    }

    /// Re-establish the flush-bottom scroll invariant after content
    /// or geometry changes (deletions at EOF, reloads, zoom/font
    /// changes): delegates to `step_pixel_scroll` with zero delta,
    /// whose EOF clamp aligns the last row flush with the viewport
    /// instead of leaving trailing blank pages.
    pub(crate) fn clamp_scroll(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let _ = cx;
        self.scroll_by_pixels(0.0, window);
    }

    /// Command-time viewport reveal for a char range: scrolls the
    /// minimum amount so the range's visual rows sit inside the
    /// viewport (bottom-aligned when below, top-aligned when above).
    /// Runs inside action handlers with a live Window and the
    /// row-count cache — never during paint.
    pub(crate) fn reveal_range(
        &mut self,
        start: usize,
        end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = cx;
        let (target_state, caret_x) = {
            let Some(tab) = self.tabs.get(self.active) else {
                return;
            };
            let font_size = px(self.font_size_px());
            let (lh_f, height_f, width_f, wrap_w) = self
                .layout
                .as_ref()
                .map(|l| {
                    (
                        f32::from(l.line_height).max(1.0),
                        f32::from(l.bounds.size.height).max(1.0),
                        f32::from(l.bounds.size.width).max(1.0),
                        l.bounds.size.width,
                    )
                })
                .unwrap_or_else(|| {
                    let lh = (self.font_size_px() * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0);
                    (lh, lh * 10.0, 800.0, px(800.0))
                });
            let wrap = self.word_wrap();
            let (key, font) = self.wrap_key_for(tab);
            let visible = ((height_f / lh_f) as usize).max(1);
            let end_pos = end.saturating_sub(1).max(start);
            let target_state = {
                let buffer = &tab.buffer;
                let mut cache = self.editor_cache.borrow_mut();
                let top = cache.row_of_char(buffer, start, &key, &font, window);
                let bottom = cache.row_of_char(buffer, end_pos, &key, &font, window);
                let line = tab.scroll_line.min(buffer.display_line_count() - 1);
                let rows = cache
                    .line_row_count(buffer, line, &key, &font, window)
                    .max(1);
                let view_top = RowPos {
                    line,
                    row: tab.scroll_row_skip.min(rows - 1),
                };
                let above = bottom < view_top;
                let mut within = |from, to| {
                    cache
                        .rows_between(buffer, from, to, visible, &key, &font, window)
                        .is_some()
                };
                if !above && within(view_top, bottom) {
                    None
                } else if above || !within(top, bottom) {
                    Some(top)
                } else {
                    Some(cache.rows_above(buffer, bottom, visible - 1, &key, &font, window))
                }
            };
            let caret_x = if !wrap {
                let end_char = end.min(tab.buffer.len_chars());
                let line = tab.buffer.display_line_of_char(end_char);
                let shaped_x = tab
                    .buffer
                    .display_lines(line, 1)
                    .into_iter()
                    .next()
                    .and_then(|(_, line_text, line_start)| {
                        let mut cache = self.editor_cache.borrow_mut();
                        let segs = cache.shaped_for_line(
                            window,
                            line,
                            &line_text,
                            line_start,
                            &[],
                            &font,
                            font_size,
                            wrap_w,
                            false,
                            &self.palette,
                        );
                        segs.first().map(|(_, shaped)| {
                            let byte = byte_index_of_char(&shaped.text, end_char - line_start);
                            f32::from(shaped.x_for_index(byte))
                        })
                    });
                shaped_x.map(|x| (x, width_f))
            } else {
                None
            };
            (target_state, caret_x)
        };
        if let Some(RowPos { line, row }) = target_state
            && let Some(t) = self.tabs.get_mut(self.active)
        {
            t.scroll_line = line;
            t.scroll_row_skip = row;
            t.scroll_y_px = 0.0;
        }
        if let Some((x, width_f)) = caret_x
            && let Some(t) = self.tabs.get_mut(self.active)
        {
            let margin = 10.0;
            let sx = t.scroll_x;
            if x < sx {
                t.scroll_x = (x - margin).max(0.0);
            } else if x > sx + width_f - margin {
                t.scroll_x = x - (width_f - margin);
            }
        }
    }

    pub(crate) fn reveal_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cursor) = self.active_tab().map(|t| t.buffer.cursor()) else {
            return;
        };
        self.reveal_range(cursor, cursor, window, cx);
    }
}
