//! `EntityInputHandler` implementation (native Windows IME) on `RootView`.

use std::ops::Range;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point};

use super::super::root_view::RootView;

impl EntityInputHandler for RootView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let tab = self.active_tab_mut()?;
        let start = tab.buffer.utf16_to_char(range_utf16.start);
        let end = tab.buffer.utf16_to_char(range_utf16.end);
        let (s, e) = (start.min(end), start.max(end));
        *actual_range = Some(tab.buffer.char_to_utf16(s)..tab.buffer.char_to_utf16(e));
        Some(tab.buffer.slice_chars((s, e)))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let tab = self.active_tab()?;
        let (range, reversed) = {
            let sel = tab.buffer.selection();
            let reversed = tab.buffer.cursor() == sel.0 && tab.buffer.has_selection();
            (sel, reversed)
        };
        Some(UTF16Selection {
            range: tab.buffer.char_to_utf16(range.0)..tab.buffer.char_to_utf16(range.1),
            reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let start = tab.buffer.utf16_to_char(range_utf16.start);
        let end = tab.buffer.utf16_to_char(range_utf16.end);
        tab.buffer.set_selection(start, end);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let tab = self.active_tab()?;
        Some(tab.buffer.char_to_utf16(tab.buffer.len_chars()))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let tab = self.active_tab()?;
        tab.buffer
            .marked_range()
            .map(|(s, e)| tab.buffer.char_to_utf16(s)..tab.buffer.char_to_utf16(e))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            tab.buffer.clear_marked();
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_menu.is_some() || self.has_blocking_context_menu() {
            return;
        }
        if self.context_menu.as_ref().is_some_and(|m| m.spell_only) {
            self.context_menu = None;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let version_before = tab.buffer.version();
        let range = range_utf16.map(|r| {
            (
                tab.buffer.utf16_to_char(r.start),
                tab.buffer.utf16_to_char(r.end),
            )
        });
        tab.buffer.ime_commit(range, new_text);
        window.notify_text_input_changed(&self.focus_handle);
        if self
            .active_tab()
            .is_some_and(|t| t.buffer.version() != version_before)
        {
            self.after_edit(window, cx, new_text);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_menu.is_some() || self.has_blocking_context_menu() {
            return;
        }
        if self.context_menu.as_ref().is_some_and(|m| m.spell_only) {
            self.context_menu = None;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let version_before = tab.buffer.version();
        let range = range_utf16.map(|r| {
            (
                tab.buffer.utf16_to_char(r.start),
                tab.buffer.utf16_to_char(r.end),
            )
        });
        let insert_start_char = range
            .or(tab.buffer.marked_range())
            .map(|r| r.0)
            .unwrap_or_else(|| tab.buffer.selection().0);
        tab.buffer.ime_replace(range, new_text);
        if let Some(sel) = new_selected_range_utf16 {
            let base_utf16 = tab.buffer.char_to_utf16(insert_start_char);
            let ins_len = new_text.encode_utf16().count();
            let s = tab
                .buffer
                .utf16_to_char(base_utf16 + sel.start.min(ins_len));
            let e = tab.buffer.utf16_to_char(base_utf16 + sel.end.min(ins_len));
            tab.buffer.set_ime_selection(s, e);
        }
        window.notify_text_input_changed(&self.focus_handle);
        if self
            .active_tab()
            .is_some_and(|t| t.buffer.version() != version_before)
        {
            self.after_edit(window, cx, new_text);
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let tab = self.active_tab()?;
        if layout.tab_id != tab.id || layout.rev != tab.rev {
            return None;
        }
        let start = tab.buffer.utf16_to_char(range_utf16.start);
        let end = tab.buffer.utf16_to_char(range_utf16.end);
        let (x1, y1) = layout.point_for_char(start)?;
        let (x2, _) = layout.point_for_char(end)?;
        let (left, right) = (layout.bounds.left(), layout.bounds.right());
        let (top, bottom) = (layout.bounds.top(), layout.bounds.bottom());
        let clamp_x = |x: Pixels| x.max(left).min(right);
        let clamp_y = |y: Pixels| y.max(top).min(bottom);
        Some(Bounds::from_corners(
            point(
                clamp_x(layout.bounds.left() + x1),
                clamp_y(layout.bounds.top() + y1),
            ),
            point(
                clamp_x(layout.bounds.left() + x2),
                clamp_y(layout.bounds.top() + y1 + layout.line_height),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let tab = self.active_tab()?;
        if layout.tab_id != tab.id || layout.rev != tab.rev {
            return None;
        }
        let ch = layout.char_at_point(point)?;
        Some(tab.buffer.char_to_utf16(ch))
    }
}
